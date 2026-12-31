//! Dynamic libmpv wrapper for Windows.
//!
//! libmpv is loaded lazily from `libmpv-2.dll` / `mpv-2.dll` / `libmpv.dll`
//! (beside the exe, in a `runtime/` folder, or on PATH) and unloaded when the
//! last player is dropped. All low-RAM defaults and script options mirror the
//! Linux player, adapted to Windows (`wid`, D3D11 GPU context, WASAPI audio).

use std::ffi::{c_char, c_double, c_int, c_void, CStr, CString};
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use crate::models::{AppSettings, CaptionPrefs};

// --- libmpv constants --------------------------------------------------------

pub const MPV_FORMAT_NONE: c_int = 0;
pub const MPV_FORMAT_STRING: c_int = 1;
pub const MPV_FORMAT_FLAG: c_int = 3;
pub const MPV_FORMAT_INT64: c_int = 4;
pub const MPV_FORMAT_DOUBLE: c_int = 5;

pub const MPV_EVENT_NONE: c_int = 0;
pub const MPV_EVENT_SHUTDOWN: c_int = 1;
pub const MPV_EVENT_END_FILE: c_int = 7;
pub const MPV_EVENT_FILE_LOADED: c_int = 8;
pub const MPV_EVENT_CLIENT_MESSAGE: c_int = 16;
pub const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;

pub const MPV_END_FILE_REASON_EOF: c_int = 0;
pub const MPV_END_FILE_REASON_STOP: c_int = 2;
pub const MPV_END_FILE_REASON_QUIT: c_int = 3;
pub const MPV_END_FILE_REASON_ERROR: c_int = 4;

const LC_NUMERIC: c_int = 4; // MSVC / UCRT locale.h

extern "C" {
    fn setlocale(category: c_int, locale: *const c_char) -> *mut c_char;
}

/// libmpv refuses to start when LC_NUMERIC is not "C".
fn force_c_numeric_locale() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let c = b"C\0";
        unsafe {
            let _ = setlocale(LC_NUMERIC, c.as_ptr() as *const c_char);
        }
    });
}

// --- error --------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum MpvError {
    LibraryNotFound(String),
    NullHandle,
    Init(i32, String),
    Closed,
}

impl MpvError {
    pub fn code(&self) -> i32 {
        match self {
            MpvError::LibraryNotFound(_) => -1,
            MpvError::NullHandle => -2,
            MpvError::Init(code, _) => *code,
            MpvError::Closed => -3,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            MpvError::LibraryNotFound(m) => m,
            MpvError::NullHandle => "mpv_create returned NULL",
            MpvError::Init(_, m) => m,
            MpvError::Closed => "mpv handle is closed",
        }
    }
}

impl fmt::Display for MpvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for MpvError {}

// --- FFI types ----------------------------------------------------------------

type MpvHandle = *mut c_void;

type FnCreate = unsafe extern "C" fn() -> MpvHandle;
type FnSetOptionString = unsafe extern "C" fn(MpvHandle, *const c_char, *const c_char) -> c_int;
type FnInitialize = unsafe extern "C" fn(MpvHandle) -> c_int;
type FnCommand = unsafe extern "C" fn(MpvHandle, *const *const c_char) -> c_int;
type FnCommandAsync = unsafe extern "C" fn(MpvHandle, u64, *const *const c_char) -> c_int;
type FnGetProperty = unsafe extern "C" fn(MpvHandle, *const c_char, c_int, *mut c_void) -> c_int;
type FnGetPropertyString = unsafe extern "C" fn(MpvHandle, *const c_char) -> *mut c_char;
type FnSetProperty = unsafe extern "C" fn(MpvHandle, *const c_char, c_int, *mut c_void) -> c_int;
type FnSetPropertyString = unsafe extern "C" fn(MpvHandle, *const c_char, *const c_char) -> c_int;
type FnWaitEvent = unsafe extern "C" fn(MpvHandle, c_double) -> *mut MpvEventRaw;
type FnFree = unsafe extern "C" fn(*mut c_void);
type FnTerminateDestroy = unsafe extern "C" fn(MpvHandle);
type FnErrorString = unsafe extern "C" fn(c_int) -> *const c_char;

#[repr(C)]
struct MpvEventRaw {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEventClientMessageRaw {
    num_args: c_int,
    args: *const *const c_char,
}

#[repr(C)]
struct MpvEventEndFileRaw {
    reason: c_int,
    error: c_int,
    playlist_entry_id: i64,
    playlist_insert_id: i64,
    playlist_insert_num_entries: c_int,
}

// --- library loader -----------------------------------------------------------

struct MpvLib {
    module: HMODULE,
    create: FnCreate,
    set_option_string: FnSetOptionString,
    initialize: FnInitialize,
    command: FnCommand,
    command_async: FnCommandAsync,
    get_property: FnGetProperty,
    get_property_string: FnGetPropertyString,
    set_property: FnSetProperty,
    set_property_string: FnSetPropertyString,
    wait_event: FnWaitEvent,
    free: FnFree,
    terminate_destroy: FnTerminateDestroy,
    error_string: FnErrorString,
}

unsafe impl Send for MpvLib {}
unsafe impl Sync for MpvLib {}

impl Drop for MpvLib {
    fn drop(&mut self) {
        if !self.module.0.is_null() {
            unsafe {
                let _ = FreeLibrary(self.module);
            }
        }
    }
}

const DLL_NAMES: [&str; 3] = ["libmpv-2.dll", "mpv-2.dll", "libmpv.dll"];

fn candidate_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            dirs.push(dir.to_path_buf());
            dirs.push(dir.join("runtime"));
            // target/debug/deps -> target/debug -> idlix_windows
            if let Some(p) = dir.parent().and_then(|p| p.parent()) {
                dirs.push(p.join("runtime"));
            }
        }
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    dirs.push(manifest.join("runtime"));
    dirs.push(manifest);
    dirs
}

fn candidate_paths() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for dir in candidate_dirs() {
        for name in DLL_NAMES {
            let p = dir.join(name);
            let key = p.to_string_lossy().to_lowercase();
            if !seen.contains(&key) {
                seen.push(key);
                out.push(p);
            }
        }
    }
    // Bare names let Windows search PATH too.
    for name in DLL_NAMES {
        out.push(PathBuf::from(name));
    }
    out
}

impl MpvLib {
    fn load_from(module: HMODULE) -> Result<Self, String> {
        unsafe {
            macro_rules! get {
                ($name:literal) => {{
                    let c = CString::new($name).unwrap();
                    let p = GetProcAddress(module, PCSTR(c.as_ptr() as *const u8))
                        .ok_or_else(|| format!("missing export {}", $name))?;
                    std::mem::transmute_copy::<_, _>(&p)
                }};
            }
            Ok(Self {
                module,
                create: get!("mpv_create"),
                set_option_string: get!("mpv_set_option_string"),
                initialize: get!("mpv_initialize"),
                command: get!("mpv_command"),
                command_async: get!("mpv_command_async"),
                get_property: get!("mpv_get_property"),
                get_property_string: get!("mpv_get_property_string"),
                set_property: get!("mpv_set_property"),
                set_property_string: get!("mpv_set_property_string"),
                wait_event: get!("mpv_wait_event"),
                free: get!("mpv_free"),
                terminate_destroy: get!("mpv_terminate_destroy"),
                error_string: get!("mpv_error_string"),
            })
        }
    }

    fn load() -> Result<Self, MpvError> {
        let mut last_err = String::new();
        for path in candidate_paths() {
            let wide: Vec<u16> = {
                use std::os::windows::ffi::OsStrExt;
                path.as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect()
            };
            let module = match unsafe { LoadLibraryW(PCWSTR(wide.as_ptr())) } {
                Ok(m) if !m.0.is_null() => m,
                Ok(_) => continue,
                Err(e) => {
                    last_err = format!("{}: {e}", path.display());
                    continue;
                }
            };
            match Self::load_from(module) {
                Ok(lib) => return Ok(lib),
                Err(e) => {
                    last_err = format!("{}: {e}", path.display());
                    unsafe {
                        let _ = FreeLibrary(module);
                    }
                }
            }
        }
        Err(MpvError::LibraryNotFound(format!(
            "libmpv was not found. Install libmpv (e.g. an mpv-dev / shinchiro Windows \
             build with libmpv-2.dll) and place libmpv-2.dll next to idlix_windows.exe or in \
             a runtime/ folder beside it, then restart IDLIX. ({last_err})"
        )))
    }

    fn error_string(&self, code: c_int) -> String {
        let raw = unsafe { (self.error_string)(code) };
        if raw.is_null() {
            format!("error {code}")
        } else {
            unsafe { CStr::from_ptr(raw) }.to_string_lossy().into_owned()
        }
    }
}

static LIB_CACHE: OnceLock<Mutex<Option<Weak<MpvLib>>>> = OnceLock::new();

fn load_lib() -> Result<Arc<MpvLib>, MpvError> {
    let cache = LIB_CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(weak) = guard.as_ref() {
        if let Some(arc) = weak.upgrade() {
            return Ok(arc);
        }
    }
    let lib = Arc::new(MpvLib::load()?);
    *guard = Some(Arc::downgrade(&lib));
    Ok(lib)
}

// --- configuration ------------------------------------------------------------

fn default_assets_dir() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("assets"));
            if let Some(p) = dir.parent().and_then(|p| p.parent()) {
                candidates.push(p.join("assets"));
            }
        }
    }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets"));
    candidates.into_iter().find(|p| p.is_dir())
}

/// Resolve an `AppSettings.hwdec` value to an mpv `hwdec` option.
/// `auto` (and Linux legacy values) → `d3d11va,auto-safe`.
pub fn resolve_hwdec_setting(val: &str) -> String {
    match val.trim().to_ascii_lowercase().as_str() {
        "" | "auto" | "vaapi" | "vaapi-copy" | "d3d11va,auto-safe" => "d3d11va,auto-safe".into(),
        "off" | "no" | "none" | "disabled" => "no".into(),
        "d3d11va" => "d3d11va".into(),
        "d3d11va-copy" => "d3d11va-copy".into(),
        "auto-safe" => "auto-safe".into(),
        _ => val.trim().to_string(),
    }
}

#[derive(Debug, Clone)]
pub struct MpvConfig {
    /// HWND of the video surface (as isize). `None` lets mpv open its own window.
    pub wid: Option<isize>,
    pub title: String,
    pub log_file: Option<PathBuf>,
    /// Folder containing `idlix_osc.lua` and `fonts/` (usually `<exe>/assets`).
    pub assets_dir: Option<PathBuf>,
    /// mpv `hwdec` value (already resolved; default `d3d11va,auto-safe`).
    pub hwdec: String,
    pub audio_lang: String,
    pub sub_ass_override: String,
    pub volume_boost: bool,
    pub low_ram_mode: bool,
    pub active_quality: u32,
    pub has_next: bool,
    pub has_previous: bool,
    pub captions: CaptionPrefs,
    /// `d3d11` by default; the initializer retries with `auto` on failure.
    pub gpu_context: String,
}

impl Default for MpvConfig {
    fn default() -> Self {
        Self {
            wid: None,
            title: String::new(),
            log_file: None,
            assets_dir: default_assets_dir(),
            hwdec: "d3d11va,auto-safe".into(),
            audio_lang: "en".into(),
            sub_ass_override: "strip".into(),
            volume_boost: false,
            low_ram_mode: true,
            active_quality: 0,
            has_next: false,
            has_previous: false,
            captions: CaptionPrefs::default(),
            gpu_context: "d3d11".into(),
        }
    }
}

impl MpvConfig {
    pub fn from_settings(settings: &AppSettings) -> Self {
        Self {
            hwdec: resolve_hwdec_setting(&settings.hwdec),
            audio_lang: if settings.audio_lang.trim().is_empty() {
                "en".into()
            } else {
                settings.audio_lang.trim().to_string()
            },
            sub_ass_override: if settings.sub_ass_override.trim().is_empty() {
                "strip".into()
            } else {
                settings.sub_ass_override.trim().to_string()
            },
            volume_boost: settings.volume_boost,
            low_ram_mode: settings.low_ram_mode,
            ..Self::default()
        }
    }

    pub fn script_path(&self) -> Option<PathBuf> {
        let p = self.assets_dir.as_ref()?.join("idlix_osc.lua");
        p.is_file().then_some(p)
    }

    pub fn fonts_dir(&self) -> Option<PathBuf> {
        let p = self.assets_dir.as_ref()?.join("fonts");
        p.is_dir().then_some(p)
    }

    /// All mpv options (name, value) in application order.
    pub fn build_options(&self) -> Vec<(String, String)> {
        let mut opts: Vec<(String, String)> = Vec::new();
        let mut push = |k: &str, v: &str| opts.push((k.to_string(), v.to_string()));
        if let Some(wid) = self.wid {
            push("wid", &wid.to_string());
        }
        push("osc", "no");
        push("vo", "gpu");
        push("gpu-api", "d3d11");
        let gpu_context = if self.gpu_context.trim().is_empty() {
            "auto"
        } else {
            self.gpu_context.trim()
        };
        push("gpu-context", gpu_context);
        push("ao", "wasapi");
        let hwdec = if self.hwdec.trim().is_empty() {
            "d3d11va,auto-safe"
        } else {
            self.hwdec.trim()
        };
        push("hwdec", hwdec);
        push("alang", self.audio_lang.trim());
        push("demuxer-lavf-o", "extension_picky=0");
        push("msg-level", "all=warn");
        if let Some(log) = &self.log_file {
            push("log-file", &log.to_string_lossy());
        }
        push("keep-open", "no");
        push("stop-screensaver", "yes");
        push("keepaspect-window", "yes");
        push("hidpi-window-scale", "yes");
        push("cursor-autohide", "1500");
        push("input-vo-keyboard", "yes");
        push("input-cursor", "yes");
        push("input-default-bindings", "yes");
        if !self.title.trim().is_empty() {
            push("force-media-title", self.title.trim());
        }
        push("osd-font", "Plus Jakarta Sans");
        push("sub-font", "Plus Jakarta Sans");
        push("sub-font-size", "46");
        push("sub-border-size", "2.5");
        let sub_ass = if self.sub_ass_override.trim().is_empty() {
            "strip"
        } else {
            self.sub_ass_override.trim()
        };
        push("sub-ass-override", sub_ass);
        push("volume-max", "100");
        if self.volume_boost {
            push("volume-gain", "6.0206");
        }
        push("hls-bitrate", "max");
        push("network-timeout", "30");
        push("cache", "yes");
        push("cache-secs", "8");
        push("demuxer-donate-buffer", "no");
        push("stream-buffer-size", "128KiB");
        if self.low_ram_mode {
            push("demuxer-max-bytes", "10MiB");
            push("demuxer-max-back-bytes", "3MiB");
            push("demuxer-readahead-secs", "8");
            push("vd-lavc-threads", "2");
            push("gpu-shader-cache", "no");
        } else {
            push("demuxer-max-bytes", "64MiB");
            push("demuxer-max-back-bytes", "16MiB");
            push("demuxer-readahead-secs", "30");
        }
        opts
    }

    /// `--script-opts` value for `assets/idlix_osc.lua`.
    pub fn build_script_opts(&self) -> String {
        let c = &self.captions;
        let yn = |b: bool| if b { "yes" } else { "no" };
        [
            "idlix_osc-mode=title".to_string(),
            "idlix_osc-cast_allowed=no".to_string(),
            "idlix_osc-pip_allowed=no".to_string(),
            "idlix_osc-follower=no".to_string(),
            "idlix_osc-subscriber_speeds=yes".to_string(),
            format!("idlix_osc-quality={}", self.active_quality),
            format!("idlix_osc-has_next={}", yn(self.has_next)),
            format!("idlix_osc-has_previous={}", yn(self.has_previous)),
            format!("idlix_osc-caption_font={}", c.font),
            format!("idlix_osc-caption_text={}", c.text),
            format!("idlix_osc-caption_scale={}", c.scale),
            format!("idlix_osc-caption_color={}", c.color),
            format!("idlix_osc-caption_opacity={}", c.opacity),
            format!("idlix_osc-caption_position={}", c.position),
            format!("idlix_osc-caption_latency={}", c.latency),
        ]
        .join(",")
    }
}

// --- events -------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum MpvEvent {
    Shutdown,
    FileLoaded,
    PlaybackRestart,
    EndFile {
        reason: i32,
        error: i32,
        error_string: String,
    },
    ClientMessage(Vec<String>),
    Other(i32),
}

impl MpvEvent {
    pub fn event_id(&self) -> i32 {
        match self {
            MpvEvent::Shutdown => MPV_EVENT_SHUTDOWN,
            MpvEvent::FileLoaded => MPV_EVENT_FILE_LOADED,
            MpvEvent::PlaybackRestart => MPV_EVENT_PLAYBACK_RESTART,
            MpvEvent::EndFile { .. } => MPV_EVENT_END_FILE,
            MpvEvent::ClientMessage(_) => MPV_EVENT_CLIENT_MESSAGE,
            MpvEvent::Other(id) => *id,
        }
    }
}

// --- player -------------------------------------------------------------------

fn cstring(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

fn command_args(args: &[&str]) -> (Vec<CString>, Vec<*const c_char>) {
    let owned: Vec<CString> = args.iter().map(|a| cstring(a)).collect();
    let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
    ptrs.push(std::ptr::null());
    (owned, ptrs)
}

/// A libmpv player instance. Methods are safe to call from multiple threads.
pub struct Mpv {
    lib: Arc<MpvLib>,
    handle: Mutex<MpvHandle>,
}

unsafe impl Send for Mpv {}
unsafe impl Sync for Mpv {}

impl Mpv {
    /// Load libmpv (if needed) and create an uninitialized player handle.
    pub fn new() -> Result<Mpv, MpvError> {
        force_c_numeric_locale();
        let lib = load_lib()?;
        let handle = unsafe { (lib.create)() };
        if handle.is_null() {
            return Err(MpvError::NullHandle);
        }
        Ok(Mpv {
            lib,
            handle: Mutex::new(handle),
        })
    }

    pub fn error_string(&self, code: i32) -> String {
        self.lib.error_string(code)
    }

    /// Apply `cfg`, then initialize; if initialization fails, recreate the
    /// handle and retry once with `gpu-context=auto`.
    pub fn configure_and_initialize(&self, cfg: &MpvConfig) -> Result<(), MpvError> {
        let mut guard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_null() {
            *guard = unsafe { (self.lib.create)() };
            if guard.is_null() {
                return Err(MpvError::NullHandle);
            }
        }
        self.apply_config(&mut guard, cfg);
        let rc = unsafe { (self.lib.initialize)(*guard) };
        if rc >= 0 {
            return Ok(());
        }
        let first_msg = self.lib.error_string(rc);

        // Retry once with an automatic GPU context on a fresh handle.
        if !guard.is_null() {
            unsafe { (self.lib.terminate_destroy)(*guard) };
            *guard = std::ptr::null_mut();
        }
        let new_handle = unsafe { (self.lib.create)() };
        if new_handle.is_null() {
            return Err(MpvError::Init(rc, format!("mpv_initialize failed: {first_msg}")));
        }
        *guard = new_handle;
        let mut fallback = cfg.clone();
        fallback.gpu_context = "auto".into();
        self.apply_config(&mut guard, &fallback);
        let rc2 = unsafe { (self.lib.initialize)(*guard) };
        if rc2 >= 0 {
            return Ok(());
        }
        let second_msg = self.lib.error_string(rc2);
        unsafe { (self.lib.terminate_destroy)(*guard) };
        *guard = std::ptr::null_mut();
        Err(MpvError::Init(
            rc2,
            format!("mpv_initialize failed: {second_msg}"),
        ))
    }

    fn apply_config(&self, handle: &mut MpvHandle, cfg: &MpvConfig) {
        for (name, value) in cfg.build_options() {
            self.set_option_raw(*handle, &name, &value);
        }
        if let Some(fonts) = cfg.fonts_dir() {
            let f = fonts.to_string_lossy().to_string();
            self.set_option_raw(*handle, "osd-fonts-dir", &f);
            self.set_option_raw(*handle, "sub-fonts-dir", &f);
        }
        if let Some(script) = cfg.script_path() {
            self.set_option_raw(*handle, "scripts", &script.to_string_lossy());
            self.set_option_raw(*handle, "script-opts", &cfg.build_script_opts());
        }
    }

    fn set_option_raw(&self, handle: MpvHandle, name: &str, value: &str) -> i32 {
        let n = cstring(name);
        let v = cstring(value);
        unsafe { (self.lib.set_option_string)(handle, n.as_ptr(), v.as_ptr()) }
    }

    /// Set an option (primarily before `configure_and_initialize`).
    pub fn set_option(&self, name: &str, value: &str) -> i32 {
        let guard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_null() {
            return -1;
        }
        self.set_option_raw(*guard, name, value)
    }

    pub fn command(&self, args: &[&str]) -> i32 {
        let guard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_null() {
            return -1;
        }
        let (_owned, ptrs) = command_args(args);
        unsafe { (self.lib.command)(*guard, ptrs.as_ptr()) }
    }

    pub fn command_async(&self, args: &[&str]) -> i32 {
        let guard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_null() {
            return -1;
        }
        let (_owned, ptrs) = command_args(args);
        unsafe { (self.lib.command_async)(*guard, 0, ptrs.as_ptr()) }
    }

    pub fn get_double(&self, name: &str, default: f64) -> f64 {
        let guard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_null() {
            return default;
        }
        let n = cstring(name);
        let mut buf: c_double = 0.0;
        let rc = unsafe {
            (self.lib.get_property)(
                *guard,
                n.as_ptr(),
                MPV_FORMAT_DOUBLE,
                &mut buf as *mut c_double as *mut c_void,
            )
        };
        if rc == 0 {
            buf
        } else {
            default
        }
    }

    pub fn set_double(&self, name: &str, value: f64) -> i32 {
        let guard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_null() {
            return -1;
        }
        let n = cstring(name);
        let mut buf = value as c_double;
        unsafe {
            (self.lib.set_property)(
                *guard,
                n.as_ptr(),
                MPV_FORMAT_DOUBLE,
                &mut buf as *mut c_double as *mut c_void,
            )
        }
    }

    pub fn get_int64(&self, name: &str, default: i64) -> i64 {
        let guard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_null() {
            return default;
        }
        let n = cstring(name);
        let mut buf: i64 = 0;
        let rc = unsafe {
            (self.lib.get_property)(
                *guard,
                n.as_ptr(),
                MPV_FORMAT_INT64,
                &mut buf as *mut i64 as *mut c_void,
            )
        };
        if rc == 0 {
            buf
        } else {
            default
        }
    }

    pub fn set_int64(&self, name: &str, value: i64) -> i32 {
        let guard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_null() {
            return -1;
        }
        let n = cstring(name);
        let mut buf = value;
        unsafe {
            (self.lib.set_property)(
                *guard,
                n.as_ptr(),
                MPV_FORMAT_INT64,
                &mut buf as *mut i64 as *mut c_void,
            )
        }
    }

    pub fn get_flag(&self, name: &str, default: bool) -> bool {
        let guard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_null() {
            return default;
        }
        let n = cstring(name);
        let mut buf: c_int = 0;
        let rc = unsafe {
            (self.lib.get_property)(
                *guard,
                n.as_ptr(),
                MPV_FORMAT_FLAG,
                &mut buf as *mut c_int as *mut c_void,
            )
        };
        if rc == 0 {
            buf != 0
        } else {
            default
        }
    }

    pub fn set_flag(&self, name: &str, value: bool) -> i32 {
        let guard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_null() {
            return -1;
        }
        let n = cstring(name);
        let mut buf: c_int = if value { 1 } else { 0 };
        unsafe {
            (self.lib.set_property)(
                *guard,
                n.as_ptr(),
                MPV_FORMAT_FLAG,
                &mut buf as *mut c_int as *mut c_void,
            )
        }
    }

    pub fn get_string(&self, name: &str, default: &str) -> String {
        let guard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_null() {
            return default.to_string();
        }
        let n = cstring(name);
        let ptr = unsafe { (self.lib.get_property_string)(*guard, n.as_ptr()) };
        if ptr.is_null() {
            return default.to_string();
        }
        let value = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned();
        unsafe { (self.lib.free)(ptr as *mut c_void) };
        value
    }

    pub fn set_string(&self, name: &str, value: &str) -> i32 {
        let guard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_null() {
            return -1;
        }
        let n = cstring(name);
        let v = cstring(value);
        unsafe { (self.lib.set_property_string)(*guard, n.as_ptr(), v.as_ptr()) }
    }

    /// Drain up to `max_events` pending events without blocking.
    pub fn poll_events(&self, max_events: usize) -> Vec<MpvEvent> {
        let mut events = Vec::new();
        let guard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_null() {
            return events;
        }
        let handle = *guard;
        for _ in 0..max_events {
            let ev_ptr = unsafe { (self.lib.wait_event)(handle, 0.0) };
            if ev_ptr.is_null() {
                break;
            }
            let ev = unsafe { &*ev_ptr };
            let eid = ev.event_id;
            let error = ev.error;
            let data = ev.data;
            if eid == MPV_EVENT_NONE {
                break;
            }
            let mapped = if eid == MPV_EVENT_CLIENT_MESSAGE && !data.is_null() {
                let msg = unsafe { &*(data as *const MpvEventClientMessageRaw) };
                let count = msg.num_args.max(0) as usize;
                let mut args = Vec::with_capacity(count);
                for i in 0..count {
                    let raw = unsafe { *msg.args.add(i) };
                    args.push(if raw.is_null() {
                        String::new()
                    } else {
                        unsafe { CStr::from_ptr(raw) }.to_string_lossy().into_owned()
                    });
                }
                MpvEvent::ClientMessage(args)
            } else if eid == MPV_EVENT_END_FILE && !data.is_null() {
                let ef = unsafe { &*(data as *const MpvEventEndFileRaw) };
                let reason = ef.reason;
                let err = ef.error;
                let error_string = if err < 0 {
                    self.lib.error_string(err)
                } else {
                    String::new()
                };
                MpvEvent::EndFile {
                    reason,
                    error: err,
                    error_string,
                }
            } else {
                match eid {
                    MPV_EVENT_SHUTDOWN => MpvEvent::Shutdown,
                    MPV_EVENT_FILE_LOADED => MpvEvent::FileLoaded,
                    MPV_EVENT_PLAYBACK_RESTART => MpvEvent::PlaybackRestart,
                    other => MpvEvent::Other(other),
                }
            };
            let _ = error;
            events.push(mapped);
            if eid == MPV_EVENT_SHUTDOWN {
                break;
            }
        }
        events
    }

    /// Terminate and destroy the player handle (idempotent).
    pub fn terminate(&self) {
        let mut guard = self.handle.lock().unwrap_or_else(|e| e.into_inner());
        let handle = std::mem::replace(&mut *guard, std::ptr::null_mut());
        if !handle.is_null() {
            unsafe { (self.lib.terminate_destroy)(handle) };
        }
    }

    pub fn is_open(&self) -> bool {
        !self.handle.lock().unwrap_or_else(|e| e.into_inner()).is_null()
    }

    // --- convenience wrappers -------------------------------------------------

    pub fn loadfile(&self, url: &str, mode: Option<&str>) -> i32 {
        match mode {
            Some(m) => self.command_async(&["loadfile", url, m]),
            None => self.command_async(&["loadfile", url]),
        }
    }

    pub fn stop(&self) -> i32 {
        self.command_async(&["stop"])
    }

    pub fn set_pause(&self, paused: bool) -> i32 {
        self.set_flag("pause", paused)
    }

    pub fn is_paused(&self) -> bool {
        self.get_flag("pause", false)
    }

    pub fn seek_absolute(&self, seconds: f64) -> i32 {
        self.command(&["seek", &format!("{seconds:.3}"), "absolute"])
    }

    pub fn seek_relative(&self, seconds: f64) -> i32 {
        self.command(&["seek", &format!("{seconds:.3}"), "relative"])
    }

    pub fn time_pos(&self) -> f64 {
        self.get_double("time-pos", 0.0)
    }

    pub fn duration(&self) -> f64 {
        self.get_double("duration", 0.0)
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        self.terminate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opt<'a>(opts: &'a [(String, String)], key: &str) -> Option<&'a str> {
        opts.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    #[test]
    fn default_options_are_low_ram_windows() {
        let cfg = MpvConfig::default();
        assert!(cfg.low_ram_mode);
        let opts = cfg.build_options();
        assert_eq!(opt(&opts, "wid"), None);
        assert_eq!(opt(&opts, "osc"), Some("no"));
        assert_eq!(opt(&opts, "vo"), Some("gpu"));
        assert_eq!(opt(&opts, "gpu-api"), Some("d3d11"));
        assert_eq!(opt(&opts, "gpu-context"), Some("d3d11"));
        assert_eq!(opt(&opts, "ao"), Some("wasapi"));
        assert_eq!(opt(&opts, "hwdec"), Some("d3d11va,auto-safe"));
        assert_eq!(opt(&opts, "demuxer-max-bytes"), Some("10MiB"));
        assert_eq!(opt(&opts, "demuxer-max-back-bytes"), Some("3MiB"));
        assert_eq!(opt(&opts, "demuxer-readahead-secs"), Some("8"));
        assert_eq!(opt(&opts, "vd-lavc-threads"), Some("2"));
        assert_eq!(opt(&opts, "gpu-shader-cache"), Some("no"));
        assert_eq!(opt(&opts, "network-timeout"), Some("30"));
        assert_eq!(opt(&opts, "hls-bitrate"), Some("max"));
        assert_eq!(opt(&opts, "osd-font"), Some("Plus Jakarta Sans"));
        assert_eq!(opt(&opts, "sub-font"), Some("Plus Jakarta Sans"));
        assert_eq!(opt(&opts, "log-file"), None);
        assert_eq!(opt(&opts, "force-media-title"), None);
        assert_eq!(opt(&opts, "volume-gain"), None);
    }

    #[test]
    fn options_reflect_wid_title_log_boost_and_high_ram() {
        let mut cfg = MpvConfig::default();
        cfg.wid = Some(12345);
        cfg.title = "  Episode 1  ".into();
        cfg.log_file = Some(PathBuf::from("C:/tmp/mpv.log"));
        cfg.volume_boost = true;
        cfg.low_ram_mode = false;
        cfg.gpu_context = "  ".into();
        let opts = cfg.build_options();
        assert_eq!(opt(&opts, "wid"), Some("12345"));
        assert_eq!(opt(&opts, "force-media-title"), Some("Episode 1"));
        assert_eq!(opt(&opts, "log-file"), Some("C:/tmp/mpv.log"));
        assert_eq!(opt(&opts, "volume-gain"), Some("6.0206"));
        assert_eq!(opt(&opts, "gpu-context"), Some("auto"));
        assert_eq!(opt(&opts, "demuxer-max-bytes"), Some("64MiB"));
        assert_eq!(opt(&opts, "demuxer-max-back-bytes"), Some("16MiB"));
        assert_eq!(opt(&opts, "demuxer-readahead-secs"), Some("30"));
        assert_eq!(opt(&opts, "vd-lavc-threads"), None);
        assert_eq!(opt(&opts, "gpu-shader-cache"), None);
    }

    #[test]
    fn hwdec_setting_mapping() {
        for v in ["auto", "", "  AUTO ", "vaapi", "vaapi-copy", "d3d11va,auto-safe"] {
            assert_eq!(resolve_hwdec_setting(v), "d3d11va,auto-safe", "input {v:?}");
        }
        for v in ["no", "off", "none", "disabled", " NO "] {
            assert_eq!(resolve_hwdec_setting(v), "no", "input {v:?}");
        }
        assert_eq!(resolve_hwdec_setting("d3d11va"), "d3d11va");
        assert_eq!(resolve_hwdec_setting("d3d11va-copy"), "d3d11va-copy");
        assert_eq!(resolve_hwdec_setting("auto-safe"), "auto-safe");
        assert_eq!(resolve_hwdec_setting("custom"), "custom");
    }

    #[test]
    fn config_from_settings_uses_resolved_values() {
        let mut s = AppSettings::default();
        assert_eq!(s.hwdec, "auto");
        let cfg = MpvConfig::from_settings(&s);
        assert_eq!(cfg.hwdec, "d3d11va,auto-safe");
        assert!(cfg.low_ram_mode);
        assert!(!cfg.volume_boost);
        assert_eq!(cfg.audio_lang, "en");

        s.hwdec = "vaapi".into();
        s.audio_lang = "  jp ".into();
        s.sub_ass_override = "".into();
        s.volume_boost = true;
        s.low_ram_mode = false;
        let cfg = MpvConfig::from_settings(&s);
        assert_eq!(cfg.hwdec, "d3d11va,auto-safe");
        assert_eq!(cfg.audio_lang, "jp");
        assert_eq!(cfg.sub_ass_override, "strip");
        assert!(cfg.volume_boost);
        assert!(!cfg.low_ram_mode);

        s.hwdec = "no".into();
        assert_eq!(MpvConfig::from_settings(&s).hwdec, "no");
    }

    #[test]
    fn script_opts_exact_order_and_values() {
        let mut cfg = MpvConfig::default();
        cfg.active_quality = 1080;
        cfg.has_next = true;
        cfg.has_previous = false;
        cfg.captions = CaptionPrefs {
            font: "Plus Jakarta Sans".into(),
            text: "#FFEEAA".into(),
            scale: 120,
            color: "#112233".into(),
            opacity: 70,
            position: 2,
            latency: -150,
            language: "en".into(),
            enabled: true,
        };
        let expected = "idlix_osc-mode=title,idlix_osc-cast_allowed=no,idlix_osc-pip_allowed=no,\
idlix_osc-follower=no,idlix_osc-subscriber_speeds=yes,idlix_osc-quality=1080,\
idlix_osc-has_next=yes,idlix_osc-has_previous=no,idlix_osc-caption_font=Plus Jakarta Sans,\
idlix_osc-caption_text=#FFEEAA,idlix_osc-caption_scale=120,idlix_osc-caption_color=#112233,\
idlix_osc-caption_opacity=70,idlix_osc-caption_position=2,idlix_osc-caption_latency=-150";
        assert_eq!(cfg.build_script_opts(), expected);

        let defaults = MpvConfig::default();
        let s = defaults.build_script_opts();
        assert!(s.contains("idlix_osc-has_next=no"));
        assert!(s.contains("idlix_osc-caption_font=sans-serif"));
        assert!(s.contains("idlix_osc-caption_scale=100"));
        assert!(s.contains("idlix_osc-caption_opacity=55"));
        assert!(s.contains("idlix_osc-caption_position=0"));
        assert!(s.contains("idlix_osc-caption_latency=0"));
    }

    #[test]
    fn assets_resolve_in_manifest_only_when_present() {
        let cfg = MpvConfig::default();
        let script = cfg.script_path().expect("manifest assets/idlix_osc.lua");
        assert!(script.ends_with("idlix_osc.lua"));
        assert!(script.is_file());
        let fonts = cfg.fonts_dir().expect("manifest assets/fonts");
        assert!(fonts.ends_with("fonts"));
        assert!(fonts.is_dir());

        let mut missing = MpvConfig::default();
        missing.assets_dir = Some(PathBuf::from("Z:/does/not/exist"));
        assert_eq!(missing.script_path(), None);
        assert_eq!(missing.fonts_dir(), None);
        missing.assets_dir = None;
        assert_eq!(missing.script_path(), None);
        assert_eq!(missing.fonts_dir(), None);
    }

    #[test]
    fn event_ids_match_mpv_constants() {
        assert_eq!(MpvEvent::Shutdown.event_id(), 1);
        assert_eq!(MpvEvent::EndFile { reason: 0, error: 0, error_string: String::new() }.event_id(), 7);
        assert_eq!(MpvEvent::FileLoaded.event_id(), 8);
        assert_eq!(MpvEvent::ClientMessage(vec![]).event_id(), 16);
        assert_eq!(MpvEvent::PlaybackRestart.event_id(), 21);
        assert_eq!(MpvEvent::Other(42).event_id(), 42);
    }

    #[test]
    fn error_code_and_display() {
        let e = MpvError::LibraryNotFound("missing".into());
        assert_eq!(e.code(), -1);
        assert_eq!(e.to_string(), "missing");
        assert_eq!(MpvError::Init(-5, "bad".into()).code(), -5);
        assert_eq!(MpvError::NullHandle.to_string(), "mpv_create returned NULL");
        assert_eq!(MpvError::Closed.to_string(), "mpv handle is closed");
    }

    #[test]
    fn loads_bundled_libmpv_and_creates_handle() {
        match Mpv::new() {
            Ok(player) => {
                assert!(player.is_open());
                // Setting an option on an uninitialized handle is valid.
                let _ = player.set_option("vo", "null");
                // Property getters on a dead/uninitialized handle fall back safely.
                assert_eq!(player.get_double("no-such-prop", 1.5), 1.5);
                assert_eq!(player.get_int64("no-such-prop", 7), 7);
                assert_eq!(player.get_flag("no-such-prop", true), true);
                assert_eq!(player.get_string("no-such-prop", "d"), "d");
                assert!(!player.error_string(-1).is_empty());
                player.terminate();
                assert!(!player.is_open());
                player.terminate(); // idempotent
            }
            Err(MpvError::LibraryNotFound(msg)) => {
                // Acceptable on machines without the bundled runtime DLL.
                assert!(msg.contains("libmpv"), "unexpected message: {msg}");
            }
            Err(other) => panic!("unexpected mpv error: {other}"),
        }
    }

    #[test]
    fn bundled_libmpv_accepts_low_ram_and_input_options() {
        let Ok(player) = Mpv::new() else {
            return;
        };
        for (name, value) in [
            ("demuxer-max-bytes", "10MiB"),
            ("demuxer-max-back-bytes", "3MiB"),
            ("cache-secs", "8"),
            ("demuxer-donate-buffer", "no"),
            ("stream-buffer-size", "128KiB"),
            ("input-cursor", "yes"),
            ("input-default-bindings", "yes"),
        ] {
            let rc = player.set_option(name, value);
            assert!(rc >= 0, "libmpv rejected {name}={value}: {}", player.error_string(rc));
        }
    }
}
