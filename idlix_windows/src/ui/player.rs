#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use idlix_windows::api::{ApiError, GuestClient, WEB_ORIGIN};
use idlix_windows::feeder::Feeder;
use idlix_windows::models::{AppSettings, CaptionPrefs, ResolvedStream, SubtitleTrack};
use idlix_windows::mpv::{
    Mpv, MpvConfig, MpvEvent, MPV_END_FILE_REASON_EOF, MPV_END_FILE_REASON_ERROR,
    MPV_END_FILE_REASON_QUIT, MPV_END_FILE_REASON_STOP,
};
use idlix_windows::store::Store;
use serde_json::{json, Value};
use windows::core::w;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetStockObject, HBRUSH, BLACK_BRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{
    SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindow, LoadCursorW, MoveWindow,
    PostMessageW, RegisterClassW, ShowWindow, CS_DBLCLKS, GW_CHILD, GW_HWNDNEXT, IDC_ARROW,
    SW_HIDE, SW_SHOW, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_VISIBLE, WM_NCHITTEST,
};

pub const WM_APP_STREAM_RESOLVED: u32 = 0x8000 + 41;
const MPV_HOST_CLASS: windows::core::PCWSTR = w!("IdlixMpvHostWnd");
const MAX_LOCAL_SUBTITLES: usize = 8;
const MAX_SUBTITLE_BYTES: u64 = 2 * 1024 * 1024;
const CLAIM_REFRESH_INTERVAL: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, Default)]
pub struct PlaylistEntry {
    pub content_type: String,
    pub content_id: String,
    pub title: String,
    pub meta: Value,
}

impl PlaylistEntry {
    pub fn has_video(&self) -> bool {
        self.meta
            .get("hasVideo")
            .map(idlix_windows::models::truthy)
            .unwrap_or(true)
    }
}

#[derive(Debug, Clone, Default)]
pub struct PlayRequest {
    pub content_type: String,
    pub content_id: String,
    pub title: String,
    pub meta: Value,
    pub resume_pos: Option<f64>,
    pub playlist: Vec<PlaylistEntry>,
    pub playlist_index: usize,
}

impl PlayRequest {
    fn is_episode(&self) -> bool {
        self.content_type.eq_ignore_ascii_case("episode")
            || self.meta.get("seasonNumber").is_some_and(|v| !v.is_null())
            || self.meta.get("episodeNumber").is_some_and(|v| !v.is_null())
    }
}

#[derive(Debug, Clone, Default)]
pub struct PlayerOverlayState {
    pub status_text: String,
    pub status_detail: Option<String>,
    pub error_text: String,
    pub loading: bool,
    pub skip_intro_visible: bool,
    pub skip_outro_visible: bool,
    pub up_next_text: Option<String>,
    pub up_next_countdown: u32,
    pub active_quality: u32,
    pub available_qualities: Vec<u32>,
    pub is_fullscreen: bool,
    pub paused: bool,
    pub drawer_open: bool,
    pub episodes: Vec<(String, bool, bool)>,
    pub current_episode: usize,
    pub auto_next: bool,
}

fn ensure_mpv_host_class() {
    static INIT: Once = Once::new();
    INIT.call_once(|| unsafe {
        let instance = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(mpv_host_wnd_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: MPV_HOST_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    });
}

unsafe extern "system" fn mpv_host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCHITTEST {
        LRESULT(1) // HTCLIENT
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

/// libmpv creates its embedded `wid` child HWND with `WS_DISABLED`, causing
/// Windows to route all mouse input to `IdlixMpvHostWnd` (which discards it)
/// instead of mpv. Enabling the child HWND restores native hover/click/wheel
/// delivery to `idlix_osc.lua`.
fn enable_mpv_child_input(host: HWND) {
    unsafe {
        let mut child = GetWindow(host, GW_CHILD).unwrap_or_default();
        while !child.0.is_null() {
            if !IsWindowEnabled(child).as_bool() {
                let _ = EnableWindow(child, true);
            }
            child = GetWindow(child, GW_HWNDNEXT).unwrap_or_default();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayerAction {
    None,
    LeavePlayer,
    ToggleFullscreen,
    StatusChanged,
    TitleChanged(String),
}

// --- pure helpers -------------------------------------------------------------

fn resolve_subtitle_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if trimmed.starts_with("//") {
        format!("https:{trimmed}")
    } else if trimmed.starts_with('/') {
        format!("{}{trimmed}", WEB_ORIGIN.trim_end_matches('/'))
    } else {
        format!("{}/{trimmed}", WEB_ORIGIN.trim_end_matches('/'))
    }
}

fn is_indonesian_lang(lang: &str) -> bool {
    matches!(
        lang.trim().to_ascii_lowercase().as_str(),
        "id" | "in" | "ind" | "indonesian" | "bahasa"
    )
}

fn is_english_lang(lang: &str) -> bool {
    matches!(
        lang.trim().to_ascii_lowercase().as_str(),
        "en" | "eng" | "english"
    )
}

fn matches_lang_pref(track: &SubtitleTrack, pref: &str) -> bool {
    let p = pref.trim().to_ascii_lowercase();
    if p.is_empty() {
        return false;
    }
    let code = track.lang_code().trim().to_ascii_lowercase();
    let label = track.display_label().to_ascii_lowercase();
    if p == "id" || p == "in" || p == "ind" {
        return is_indonesian_lang(&code) || label.contains("indonesian") || label.contains("bahasa");
    }
    if p == "en" || p == "eng" {
        return is_english_lang(&code) || label.contains("english");
    }
    code == p || label.contains(&p)
}

/// Choose the index of the remote subtitle track to auto-select:
/// preferred `sub_lang` -> Indonesian aliases -> English aliases -> first.
/// Returns `None` when subtitles are disabled or `"off"`.
pub fn select_subtitle_index(
    tracks: &[SubtitleTrack],
    sub_enabled: bool,
    sub_lang: &str,
) -> Option<usize> {
    if tracks.is_empty() || !sub_enabled || sub_lang.trim().eq_ignore_ascii_case("off") {
        return None;
    }
    let usable = |i: usize| tracks[i].src().is_some();
    if let Some(i) = (0..tracks.len()).find(|&i| usable(i) && matches_lang_pref(&tracks[i], sub_lang)) {
        return Some(i);
    }
    if let Some(i) = (0..tracks.len()).find(|&i| {
        usable(i)
            && (is_indonesian_lang(tracks[i].lang_code())
                || tracks[i].display_label().to_ascii_lowercase().contains("indonesian")
                || tracks[i].display_label().to_ascii_lowercase().contains("bahasa"))
    }) {
        return Some(i);
    }
    if let Some(i) = (0..tracks.len()).find(|&i| {
        usable(i)
            && (is_english_lang(tracks[i].lang_code())
                || tracks[i].display_label().to_ascii_lowercase().contains("english"))
    }) {
        return Some(i);
    }
    (0..tracks.len()).find(|&i| usable(i))
}

pub fn format_qualities_csv(qualities: &[u32]) -> String {
    qualities
        .iter()
        .filter(|&&q| q > 0)
        .map(|q| q.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

pub fn should_show_skip_intro(
    is_episode: bool,
    skip_intro_secs: i64,
    skip_intro_done: bool,
    pos: f64,
) -> bool {
    is_episode && skip_intro_secs > 0 && !skip_intro_done && (5.0..=240.0).contains(&pos)
}

pub fn should_show_up_next(
    autoplay_next: bool,
    dismissed: bool,
    has_next: bool,
    pos: f64,
    dur: f64,
) -> Option<u32> {
    if !autoplay_next || dismissed || !has_next || dur <= 60.0 {
        return None;
    }
    let remaining = dur - pos;
    if remaining > 0.0 && remaining <= 30.0 {
        Some(remaining.ceil() as u32)
    } else {
        None
    }
}

/// Validate a user-imported local subtitle file: non-empty, `<= 2 MiB`,
/// and no NUL bytes in the first 512 bytes.
pub fn validate_subtitle_file(path: &Path) -> Result<(), String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("Cannot read subtitle: {e}"))?;
    if !meta.is_file() {
        return Err("Selected path is not a file.".into());
    }
    if meta.len() == 0 {
        return Err("Subtitle file is empty.".into());
    }
    if meta.len() > MAX_SUBTITLE_BYTES {
        return Err("Subtitle file exceeds the 2 MiB limit.".into());
    }
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|e| format!("Cannot open subtitle: {e}"))?;
    let mut head = [0u8; 512];
    let n = file
        .read(&mut head)
        .map_err(|e| format!("Cannot read subtitle header: {e}"))?;
    if head[..n].contains(&0) {
        return Err("Subtitle file appears to be binary (contains NUL bytes).".into());
    }
    Ok(())
}

fn format_timestamp(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn apply_captions_to_mpv(mpv: &Mpv, c: &CaptionPrefs) {
    let font_name = match c.font.trim().to_ascii_lowercase().as_str() {
        "serif" => "Serif",
        "monospace" => "Monospace",
        _ => "Plus Jakarta Sans",
    };
    mpv.set_string("sub-font", font_name);
    if !c.text.trim().is_empty() {
        mpv.set_string("sub-color", c.text.trim());
    }
    mpv.set_double("sub-scale", (c.scale.clamp(50, 200) as f64) / 100.0);
    let opacity = c.opacity.clamp(0, 100);
    if opacity > 0 {
        let a = ((opacity as f64 * 255.0) / 100.0).round() as u32;
        let hex = c.color.trim().trim_start_matches('#').to_ascii_uppercase();
        let bg_hex = if hex.len() == 6 { hex } else { "000000".into() };
        mpv.set_string("sub-border-style", "background-box");
        mpv.set_string("sub-back-color", &format!("#{a:02X}{bg_hex}"));
    } else {
        mpv.set_string("sub-border-style", "outline-and-shadow");
        mpv.set_double("sub-border-size", 2.5);
    }
    let p = c.position;
    if (1..=9).contains(&p) {
        let col = (p - 1) % 3;
        let row = (p - 1) / 3;
        mpv.set_string("sub-align-x", ["left", "center", "right"][col as usize]);
        mpv.set_string("sub-align-y", ["top", "center", "bottom"][row as usize]);
        mpv.set_int64("sub-pos", [12, 50, 95][row as usize]);
    } else {
        mpv.set_string("sub-align-x", "center");
        mpv.set_string("sub-align-y", "bottom");
        mpv.set_int64("sub-pos", 95);
    }
    mpv.set_double("sub-delay", (c.latency as f64) / 1000.0);
}

fn action_priority(a: &PlayerAction) -> u8 {
    match a {
        PlayerAction::None => 0,
        PlayerAction::StatusChanged => 1,
        PlayerAction::TitleChanged(_) => 2,
        PlayerAction::ToggleFullscreen => 3,
        PlayerAction::LeavePlayer => 4,
    }
}

fn merge_action(cur: &mut PlayerAction, next: PlayerAction) {
    if action_priority(&next) >= action_priority(cur) && next != PlayerAction::None {
        *cur = next;
    }
}

// --- PlayerController ---------------------------------------------------------

pub struct PlayerController<'a> {
    pub overlay: PlayerOverlayState,
    parent: Option<HWND>,
    child: Option<HWND>,
    request: Option<PlayRequest>,
    store: Option<&'a Store>,
    settings: AppSettings,
    captions: CaptionPrefs,
    cancel: Option<Arc<AtomicBool>>,
    resolver: Option<JoinHandle<()>>,
    feeder: Option<Feeder>,
    mpv: Option<Mpv>,
    pending_resume: Option<f64>,
    renewal_token: Option<String>,
    last_claim_refresh: Instant,
    refreshed_token: Arc<Mutex<Option<Option<String>>>>,
    claim_refresh_in_flight: Arc<AtomicBool>,
    remote_subtitles: Vec<SubtitleTrack>,
    local_subtitles: Vec<PathBuf>,
    auto_recovered: bool,
    recovery_count: u8,
    force_sw_decode: bool,
    skip_intro_done: bool,
    up_next_dismissed: bool,
    reloading_quality: bool,
    is_loaded: bool,
    loading_status: Arc<Mutex<String>>,
    loading_started: Instant,
    phase_started: Instant,
    status_phase: String,
    last_pos: f64,
    last_dur: f64,
}

impl<'a> Default for PlayerController<'a> {
    fn default() -> Self {
        Self {
            overlay: PlayerOverlayState::default(),
            parent: None,
            child: None,
            request: None,
            store: None,
            settings: AppSettings::default(),
            captions: CaptionPrefs::default(),
            cancel: None,
            resolver: None,
            feeder: None,
            mpv: None,
            pending_resume: None,
            renewal_token: None,
            last_claim_refresh: Instant::now(),
            refreshed_token: Arc::new(Mutex::new(None)),
            claim_refresh_in_flight: Arc::new(AtomicBool::new(false)),
            remote_subtitles: Vec::new(),
            local_subtitles: Vec::new(),
            auto_recovered: false,
            recovery_count: 0,
            force_sw_decode: false,
            skip_intro_done: false,
            up_next_dismissed: false,
            reloading_quality: false,
            is_loaded: false,
            loading_status: Arc::new(Mutex::new(String::new())),
            loading_started: Instant::now(),
            phase_started: Instant::now(),
            status_phase: String::new(),
            last_pos: 0.0,
            last_dur: 0.0,
        }
    }
}

impl<'a> PlayerController<'a> {
    pub fn refresh_settings(&mut self, settings: &AppSettings) {
        self.settings = settings.clone();
        self.overlay.auto_next = settings.autoplay_next;
    }
    fn find_next_playable_index(&self) -> Option<usize> {
        let req = self.request.as_ref()?;
        ((req.playlist_index + 1)..req.playlist.len()).find(|&i| req.playlist[i].has_video())
    }

    fn find_prev_playable_index(&self) -> Option<usize> {
        let req = self.request.as_ref()?;
        (0..req.playlist_index)
            .rev()
            .find(|&i| req.playlist[i].has_video())
    }

    fn spawn_resolver(&mut self, parent_hwnd: HWND, api: &GuestClient, content_type: String, content_id: String) -> Result<(), String> {
        if let Some(c) = self.cancel.take() {
            c.store(true, Ordering::SeqCst);
        }
        if let Some(h) = self.resolver.take() {
            let _ = h.join();
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        let client =
            GuestClient::with_base_and_ua(api.base().to_string(), api.user_agent().to_string());
        let parent = parent_hwnd.0 as isize;
        let loading_status = Arc::clone(&self.loading_status);
        self.loading_started = Instant::now();
        self.phase_started = self.loading_started;
        self.status_phase.clear();
        *self.loading_status.lock().unwrap_or_else(|e| e.into_inner()) = "Menyiapkan info video…".into();
        self.resolver = Some(
            std::thread::Builder::new()
                .name("idlix-stream-resolver".into())
                .stack_size(256 * 1024)
                .spawn(move || {
                    // HOOK_AFTER_MERGE: replace with resolve_stream_with_site_key(... mint_token_cancel_with_site_key ...).
                    let result = client.resolve_stream(
                        &content_type,
                        &content_id,
                        Some(&cancel),
                        &|action| idlix_windows::turnstile::mint_token(action, Some(&cancel)).ok(),
                        Some(&|phase| {
                            let message = if phase.starts_with("Waiting for") {
                                let countdown = phase
                                    .rsplit_once('(')
                                    .and_then(|(_, tail)| tail.split_once(')'))
                                    .map(|(seconds, _)| seconds)
                                    .unwrap_or("1s");
                                format!("Menunggu server siap ({countdown})…")
                            } else if phase.starts_with("Completing verification") {
                                "Memverifikasi sesi…".to_string()
                            } else if phase.starts_with("Claiming playback") {
                                "Mengklaim sesi pemutaran…".to_string()
                            } else if phase.starts_with("Redeeming stream") {
                                "Mengambil URL stream…".to_string()
                            } else {
                                "Menyiapkan info video…".to_string()
                            };
                            *loading_status.lock().unwrap_or_else(|e| e.into_inner()) = message;
                        }),
                    );
                    let boxed = Box::new(result);
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(parent as *mut _)),
                            WM_APP_STREAM_RESOLVED,
                            Default::default(),
                            LPARAM(Box::into_raw(boxed) as isize),
                        );
                    }
                })
                .map_err(|e| e.to_string())?,
        );
        Ok(())
    }

    fn teardown_playback(&mut self) {
        if let Some(c) = self.cancel.take() {
            c.store(true, Ordering::SeqCst);
        }
        if let Some(h) = self.resolver.take() {
            let _ = h.join();
        }
        unsafe {
            let _ = SetThreadExecutionState(ES_CONTINUOUS);
        }
        idlix_windows::store::flush_progress();
        // Always stop the local HTTP feeder before terminating mpv.
        if let Some(f) = self.feeder.take() {
            f.stop();
        }
        if let Some(m) = self.mpv.take() {
            m.terminate();
        }
        self.is_loaded = false;
        self.reloading_quality = false;
    }

    pub fn start(
        &mut self,
        parent_hwnd: HWND,
        rect: RECT,
        req: PlayRequest,
        api: &GuestClient,
        store: &'a Store,
        settings: &AppSettings,
        captions: &CaptionPrefs,
    ) -> Result<(), String> {
        self.stop();
        ensure_mpv_host_class();
        let child = unsafe {
            CreateWindowExW(
                Default::default(),
                MPV_HOST_CLASS,
                w!(""),
                WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS | WS_VISIBLE,
                rect.left,
                rect.top,
                (rect.right - rect.left).max(1),
                (rect.bottom - rect.top).max(1),
                Some(parent_hwnd),
                None,
                None,
                None,
            )
            .map_err(|e| e.to_string())?
        };
        self.parent = Some(parent_hwnd);
        self.child = Some(child);
        unsafe { let _ = ShowWindow(child, SW_HIDE); }
        self.request = Some(req.clone());
        self.store = Some(store);
        self.settings = settings.clone();
        self.captions = captions.clone();
        self.pending_resume = req.resume_pos;
        self.remote_subtitles.clear();
        self.local_subtitles.clear();
        self.auto_recovered = false;
        self.recovery_count = 0;
        self.force_sw_decode = false;
        self.skip_intro_done = false;
        self.up_next_dismissed = false;
        self.reloading_quality = false;
        self.is_loaded = false;
        self.last_pos = 0.0;
        self.last_dur = 0.0;
        self.renewal_token = None;
        self.last_claim_refresh = Instant::now();
        self.overlay = PlayerOverlayState {
            loading: true,
            status_text: "Resolving stream…".into(),
            status_detail: Some("Berjalan 0s · estimasi ~5–10 dtk".into()),
            ..Default::default()
        };
        self.spawn_resolver(parent_hwnd, api, req.content_type, req.content_id)
    }

    fn switch_to_playlist_index(
        &mut self,
        parent_hwnd: HWND,
        api: &GuestClient,
        index: usize,
    ) -> Option<String> {
        let current_req = self.request.as_ref()?;
        let entry = current_req.playlist.get(index)?.clone();
        if !entry.has_video() {
            return None;
        }
        let new_req = PlayRequest {
            content_type: entry.content_type.clone(),
            content_id: entry.content_id.clone(),
            title: entry.title.clone(),
            meta: entry.meta.clone(),
            resume_pos: None,
            playlist: current_req.playlist.clone(),
            playlist_index: index,
        };
        self.teardown_playback();
        self.request = Some(new_req);
        self.pending_resume = None;
        self.remote_subtitles.clear();
        self.local_subtitles.clear();
        self.auto_recovered = false;
        self.skip_intro_done = false;
        self.up_next_dismissed = false;
        self.last_pos = 0.0;
        self.last_dur = 0.0;
        self.renewal_token = None;
        self.last_claim_refresh = Instant::now();
        self.overlay.loading = true;
        self.overlay.error_text.clear();
        self.overlay.status_text = format!("Loading {}…", entry.title);
        self.overlay.skip_intro_visible = false;
        self.overlay.up_next_text = None;
        self.overlay.up_next_countdown = 0;
        if let Err(e) = self.spawn_resolver(parent_hwnd, api, entry.content_type, entry.content_id) {
            self.overlay.loading = false;
            self.overlay.error_text = e;
            return None;
        }
        Some(entry.title)
    }

    pub fn play_next(&mut self, parent_hwnd: HWND, api: &GuestClient) -> Option<String> {
        let next_idx = self.find_next_playable_index()?;
        self.switch_to_playlist_index(parent_hwnd, api, next_idx)
    }

    pub fn play_previous(&mut self, parent_hwnd: HWND, api: &GuestClient) -> Option<String> {
        let prev_idx = self.find_prev_playable_index()?;
        self.switch_to_playlist_index(parent_hwnd, api, prev_idx)
    }

    pub fn retry(&mut self, parent_hwnd: HWND, api: &GuestClient) -> Result<(), String> {
        let (ct, id) = match self.request.as_ref() {
            Some(r) => (r.content_type.clone(), r.content_id.clone()),
            None => return Err("No active playback request".into()),
        };
        if self.last_pos > 1.0 && self.pending_resume.is_none() {
            self.pending_resume = Some(self.last_pos);
        }
        self.teardown_playback();
        self.overlay.loading = true;
        self.overlay.error_text.clear();
        self.overlay.status_text = "Reconnecting stream…".into();
        self.spawn_resolver(parent_hwnd, api, ct, id)
    }

    pub unsafe fn take_stream_result(lparam: LPARAM) -> Result<ResolvedStream, ApiError> {
        *Box::from_raw(lparam.0 as *mut Result<ResolvedStream, ApiError>)
    }

    pub fn on_stream_resolved(
        &mut self,
        result: Result<ResolvedStream, ApiError>,
    ) -> Result<(), String> {
        let resolved = match result {
            Ok(v) => v,
            Err(e) => {
                self.overlay.loading = false;
                self.overlay.error_text = e.to_string();
                self.overlay.status_text.clear();
                self.overlay.status_detail = None;
                return Err(self.overlay.error_text.clone());
            }
        };
        // HOOK_AFTER_MERGE: feeder.set_on_auth_expired(...) should call on_feeder_auth_expired(gen, status_code).
        let feeder = Feeder::new(resolved.url, None, self.settings.max_quality.max(0) as u32);
        feeder.start().map_err(|e| e.to_string())?;
        let child = self.child.ok_or("player surface is closed")?;
        unsafe { let _ = ShowWindow(child, SW_HIDE); }
        let mut cfg = MpvConfig::from_settings(&self.settings);
        cfg.wid = Some(child.0 as isize);
        cfg.title = self
            .request
            .as_ref()
            .map(|r| r.title.clone())
            .unwrap_or_default();
        cfg.captions = self.captions.clone();
        if self.force_sw_decode { cfg.hwdec = "no".into(); }
        cfg.has_next = self.find_next_playable_index().is_some();
        cfg.has_previous = self.find_prev_playable_index().is_some();
        cfg.active_quality = feeder.active_quality();
        let mpv = Mpv::new().map_err(|e| e.to_string())?;
        mpv.configure_and_initialize(&cfg)
            .map_err(|e| e.to_string())?;
        mpv.loadfile(&feeder.url(), Some("replace"));
        enable_mpv_child_input(child);
        self.remote_subtitles = resolved.subtitles;
        self.overlay.active_quality = feeder.active_quality();
        self.overlay.available_qualities = feeder.available_qualities();
        self.overlay.loading = true;
        self.overlay.status_text = "Buffering video…".into();
        self.overlay.status_detail = Some("Berjalan 0s · hampir siap".into());
        self.loading_started = Instant::now();
        self.phase_started = self.loading_started;
        self.status_phase = "Buffering video…".into();
        *self.loading_status.lock().unwrap_or_else(|e| e.into_inner()) = "Buffering video…".into();
        self.renewal_token = resolved.renewal_token;
        self.last_claim_refresh = Instant::now();
        self.feeder = Some(feeder);
        self.mpv = Some(mpv);
        unsafe {
            let _ =
                SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
        }
        Ok(())
    }

    pub fn skip_intro(&mut self) -> bool {
        let secs = self.settings.skip_intro_secs;
        if secs <= 0 {
            return false;
        }
        let Some(mpv) = &self.mpv else {
            return false;
        };
        mpv.seek_relative(secs as f64);
        self.skip_intro_done = true;
        self.overlay.skip_intro_visible = false;
        self.overlay.status_text = format!("Skipped +{secs}s");
        true
    }

    pub fn skip_outro(&mut self) -> bool {
        if self.settings.skip_outro_secs <= 0 || self.last_dur <= 0.0 { return false; }
        let Some(mpv) = &self.mpv else { return false; };
        mpv.seek_absolute((self.last_dur - self.settings.skip_outro_secs as f64).max(0.0));
        self.overlay.skip_outro_visible = false;
        self.overlay.status_text = "Skipping outro".into();
        true
    }

    // UI-thread recovery entry point for the feeder's HTTP auth-expired callback.
    pub fn on_feeder_auth_expired(&mut self, _gen: u64, status_code: u16, parent: HWND, api: &GuestClient) -> PlayerAction {
        if self.recovery_count >= 4 { return PlayerAction::None; }
        self.recovery_count += 1;
        self.pending_resume = Some(self.last_pos.max(0.0));
        self.overlay.status_text = format!("Refreshing stream session (HTTP {status_code})…");
        let _ = self.retry(parent, api);
        PlayerAction::StatusChanged
    }

    pub fn toggle_auto_next(&mut self, store: &Store) {
        self.settings.autoplay_next = !self.settings.autoplay_next;
        store.update_setting("autoplay_next", &json!(self.settings.autoplay_next));
        self.up_next_dismissed = false;
        if let Some(mpv) = &self.mpv {
            mpv.command_async(&["script-message", "idlix-osc-autonext", if self.settings.autoplay_next { "yes" } else { "no" }]);
        }
    }

    pub fn toggle_episodes_drawer(&mut self) {
        self.overlay.drawer_open = !self.overlay.drawer_open;
    }

    pub fn play_episode_at(&mut self, index: usize, parent: HWND, api: &GuestClient) -> Option<String> {
        self.switch_to_playlist_index(parent, api, index)
    }

    pub fn dismiss_up_next(&mut self) {
        self.up_next_dismissed = true;
        self.overlay.up_next_text = None;
        self.overlay.up_next_countdown = 0;
    }

    pub fn bookmark_current_scene(&mut self, store: &Store, label: &str) -> bool {
        let Some(req) = self.request.as_ref() else {
            return false;
        };
        let pos = self
            .mpv
            .as_ref()
            .map(|m| m.time_pos())
            .filter(|&p| p >= 1.0)
            .unwrap_or(self.last_pos);
        if pos < 1.0 {
            return false;
        }
        if store.add_scene_bookmark(&req.meta, pos, label).is_some() {
            self.overlay.status_text = format!("Bookmarked at {}", format_timestamp(pos));
            true
        } else {
            false
        }
    }

    fn attach_subtitles_on_load(&self, mpv: &Mpv, feeder: &Feeder) {
        let selected_idx = select_subtitle_index(
            &self.remote_subtitles,
            self.settings.sub_enabled,
            &self.settings.sub_lang,
        );
        for (i, sub) in self.remote_subtitles.iter().enumerate() {
            let Some(raw_src) = sub.src() else {
                continue;
            };
            let abs = resolve_subtitle_url(raw_src);
            let proxied = feeder.proxy_url(&abs, false);
            let flag = if Some(i) == selected_idx {
                "select"
            } else {
                "auto"
            };
            let label = sub.display_label();
            let lang = sub.lang_code();
            mpv.command(&["sub-add", &proxied, flag, &label, lang]);
        }
        if !self.local_subtitles.is_empty() {
            let last_local = self.local_subtitles.len() - 1;
            for (i, path) in self.local_subtitles.iter().enumerate() {
                let p = path.to_string_lossy();
                let flag = if i == last_local { "select" } else { "auto" };
                mpv.command(&["sub-add", &p, flag]);
            }
        } else if selected_idx.is_none()
            && (!self.settings.sub_enabled || self.settings.sub_lang.eq_ignore_ascii_case("off"))
        {
            mpv.set_string("sid", "no");
        }
    }

    fn handle_caption_message(&mut self, store: &Store, args: &[String]) {
        let field = args.get(1).map(String::as_str).unwrap_or("");
        let raw_val = args.get(2).map(String::as_str).unwrap_or("");
        if field.is_empty() {
            return;
        }
        let val: Value = match field {
            "scale" | "opacity" | "position" | "latency" => raw_val
                .trim()
                .parse::<i64>()
                .map(|n| json!(n))
                .unwrap_or_else(|_| json!(raw_val)),
            _ => json!(raw_val),
        };
        let updated = store.update_caption_pref(field, &val);
        self.captions = updated;
        if let Some(mpv) = &self.mpv {
            apply_captions_to_mpv(mpv, &self.captions);
            if field == "enabled" && !self.captions.enabled {
                mpv.set_string("sid", "no");
            }
            if field == "reset" {
                let c = &self.captions;
                mpv.command_async(&[
                    "script-message",
                    "idlix-remote-captions",
                    &c.scale.to_string(),
                    &c.color,
                    &c.opacity.to_string(),
                    &c.position.to_string(),
                    &c.latency.to_string(),
                    &c.font,
                    &c.text,
                ]);
            }
        }
        if field == "enabled" {
            self.settings.sub_enabled = self.captions.enabled;
            store.update_setting("sub_enabled", &json!(self.captions.enabled));
        } else if field == "language" && !raw_val.trim().is_empty() {
            self.settings.sub_lang = raw_val.trim().to_string();
            store.update_setting("sub_lang", &json!(self.settings.sub_lang));
        }
    }

    fn handle_import_subtitle(&mut self, parent_hwnd: HWND) {
        if self.local_subtitles.len() >= MAX_LOCAL_SUBTITLES {
            self.overlay.status_text = format!("Limit reached ({MAX_LOCAL_SUBTITLES} local subtitles).");
            return;
        }
        let Some(path) = super::dialogs::pick_subtitle_file(parent_hwnd) else {
            return;
        };
        if let Err(err) = validate_subtitle_file(&path) {
            self.overlay.status_text = err;
            return;
        }
        if !self.local_subtitles.contains(&path) {
            self.local_subtitles.push(path.clone());
        }
        if let Some(mpv) = &self.mpv {
            let p = path.to_string_lossy();
            mpv.command(&["sub-add", &p, "select"]);
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("subtitle");
        self.overlay.status_text = format!("Loaded subtitle: {name}");
    }

    pub fn tick_events(
        &mut self,
        store: &Store,
        api: &GuestClient,
        parent_hwnd: HWND,
    ) -> PlayerAction {
        let old_status_text = self.overlay.status_text.clone();
        let old_status_detail = self.overlay.status_detail.clone();
        if self.overlay.loading {
            let phase = self
                .loading_status
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if !phase.is_empty() {
                if self.status_phase != phase {
                    self.status_phase.clone_from(&phase);
                    self.phase_started = Instant::now();
                }
                self.overlay.status_text = phase.clone();
                let elapsed = self.loading_started.elapsed().as_secs();
                let detail = if phase == "Buffering video…" {
                    format!("Berjalan {elapsed}s · hampir siap")
                } else if phase == "Memverifikasi sesi…" && self.phase_started.elapsed() >= Duration::from_secs(6) {
                    format!("Berjalan {elapsed}s · Selesaikan verifikasi di jendela yang muncul…")
                } else if phase == "Memverifikasi sesi…" {
                    format!("Berjalan {elapsed}s · verifikasi otomatis (~2–5 dtk)")
                } else if phase.starts_with("Menunggu server siap") {
                    format!("Berjalan {elapsed}s · {phase}")
                } else {
                    format!("Berjalan {elapsed}s · estimasi ~5–10 dtk")
                };
                self.overlay.status_detail = Some(detail);
            }
        }
        let events = match self.mpv.as_ref() {
            Some(mpv) => mpv.poll_events(32),
            None => return if self.overlay.loading { PlayerAction::StatusChanged } else { PlayerAction::None },
        };
        let mut action = PlayerAction::None;
        let mut trigger_retry = false;
        let mut trigger_next = false;
        let mut trigger_prev = false;

        for ev in events {
            match ev {
                MpvEvent::FileLoaded => {
                    self.is_loaded = true;
                    self.recovery_count = 0;
                    self.reloading_quality = false;
                    self.overlay.loading = false;
                    self.overlay.error_text.clear();
                    self.overlay.status_text.clear();
                    self.overlay.status_detail = None;
                    if let Some(child) = self.child {
                        unsafe { let _ = ShowWindow(child, SW_SHOW); }
                        enable_mpv_child_input(child);
                    }
                    if let Some(req) = &self.request {
                        store.record_watched(&req.meta);
                    }
                    if let (Some(mpv), Some(feeder)) = (self.mpv.as_ref(), self.feeder.as_ref()) {
                        let sub_ass = if self.settings.sub_ass_override.trim().is_empty() {
                            "strip"
                        } else {
                            self.settings.sub_ass_override.trim()
                        };
                        mpv.set_string("sub-ass-override", sub_ass);
                        let active = feeder.active_quality();
                        let quals = feeder.available_qualities();
                        let csv = format_qualities_csv(&quals);
                        self.overlay.active_quality = active;
                        self.overlay.available_qualities = quals;
                        mpv.command_async(&[
                            "script-message",
                            "idlix-osc-quality",
                            &active.to_string(),
                            &csv,
                        ]);
                        self.attach_subtitles_on_load(mpv, feeder);
                        apply_captions_to_mpv(mpv, &self.captions);
                        if let Some(pos) = self.pending_resume.take() {
                            if pos > 1.0 {
                                mpv.seek_absolute(pos);
                                self.last_pos = pos;
                            }
                        }
                    }
                    merge_action(&mut action, PlayerAction::StatusChanged);
                }
                MpvEvent::EndFile {
                    reason,
                    error,
                    error_string,
                } => {
                    if reason == MPV_END_FILE_REASON_STOP && self.reloading_quality {
                        continue;
                    }
                    if reason == MPV_END_FILE_REASON_STOP || reason == MPV_END_FILE_REASON_QUIT {
                        continue;
                    }
                    if reason == MPV_END_FILE_REASON_ERROR || error < 0 {
                        if let Some(child) = self.child { unsafe { let _ = ShowWindow(child, SW_HIDE); } }
                        if self.recovery_count < 4 {
                            self.recovery_count += 1;
                            self.force_sw_decode = true;
                            if self.last_pos > 1.0 { self.pending_resume = Some(self.last_pos); }
                            trigger_retry = true;
                            continue;
                        }
                        if self.last_pos > 1.0 {
                            self.pending_resume = Some(self.last_pos);
                        }
                        self.is_loaded = false;
                        self.overlay.loading = false;
                        self.overlay.status_detail = None;
                        self.overlay.error_text = if !error_string.trim().is_empty() {
                            error_string
                        } else {
                            format!("Playback error ({error})")
                        };
                        merge_action(&mut action, PlayerAction::StatusChanged);
                        continue;
                    }
                    if reason == MPV_END_FILE_REASON_EOF {
                        if self.last_dur > 120.0
                            && self.last_pos < self.last_dur - 35.0
                            && !self.auto_recovered
                        {
                            self.auto_recovered = true;
                            self.pending_resume = Some(self.last_pos);
                            trigger_retry = true;
                        } else {
                            if let Some(req) = &self.request {
                                let finish_pos = self.last_dur.max(self.last_pos);
                                if self.last_dur > 0.0 {
                                    store.save_progress(&req.meta, finish_pos, self.last_dur);
                                }
                                let series_slug = req.meta.get("seriesSlug").and_then(|v| v.as_str());
                                let season_num = req.meta.get("seasonNumber").and_then(|v| v.as_i64());
                                let ep_num = req.meta.get("episodeNumber").and_then(|v| v.as_i64());
                                store.mark_watched(
                                    &req.content_type,
                                    &req.content_id,
                                    series_slug,
                                    season_num,
                                    ep_num,
                                );
                            }
                            if self.settings.autoplay_next && self.find_next_playable_index().is_some()
                            {
                                trigger_next = true;
                            } else {
                                merge_action(&mut action, PlayerAction::LeavePlayer);
                            }
                        }
                    }
                }
                MpvEvent::ClientMessage(args) => {
                    match args.first().map(String::as_str) {
                        Some("idlix-back") => {
                            merge_action(&mut action, PlayerAction::LeavePlayer);
                        }
                        Some("idlix-fullscreen") => {
                            self.overlay.is_fullscreen = !self.overlay.is_fullscreen;
                            merge_action(&mut action, PlayerAction::ToggleFullscreen);
                        }
                        Some("idlix-escape") => {
                            if self.overlay.is_fullscreen {
                                self.overlay.is_fullscreen = false;
                                merge_action(&mut action, PlayerAction::ToggleFullscreen);
                            } else {
                                merge_action(&mut action, PlayerAction::LeavePlayer);
                            }
                        }
                        Some("idlix-next") => {
                            trigger_next = true;
                        }
                        Some("idlix-previous") => {
                            trigger_prev = true;
                        }
                        Some("idlix-quality") => {
                            if let Some(h) = args.get(1).and_then(|s| s.trim().parse::<u32>().ok()) {
                                if h > 0 {
                                    if let (Some(mpv), Some(feeder)) =
                                        (self.mpv.as_ref(), self.feeder.as_ref())
                                    {
                                        let cur = mpv.time_pos();
                                        if cur > 1.0 {
                                            self.pending_resume = Some(cur);
                                            self.last_pos = cur;
                                        }
                                        feeder.set_quality(h);
                                        self.reloading_quality = true;
                                        self.is_loaded = false;
                                        self.overlay.active_quality = h;
                                        self.overlay.loading = true;
                                        self.overlay.status_text = format!("Switching to {h}p…");
                                        mpv.loadfile(&feeder.url(), Some("replace"));
                                        if let Some(child) = self.child {
                                            enable_mpv_child_input(child);
                                        }
                                        merge_action(&mut action, PlayerAction::StatusChanged);
                                    }
                                }
                            }
                        }
                        Some("idlix-import-subtitle") => {
                            self.handle_import_subtitle(parent_hwnd);
                            merge_action(&mut action, PlayerAction::StatusChanged);
                        }
                        Some("idlix-caption") => {
                            self.handle_caption_message(store, &args);
                            merge_action(&mut action, PlayerAction::StatusChanged);
                        }
                        Some("idlix-skip-intro") => {
                            if self.skip_intro() {
                                merge_action(&mut action, PlayerAction::StatusChanged);
                            }
                        }
                        Some("idlix-skip-outro") => { if self.skip_outro() { merge_action(&mut action, PlayerAction::StatusChanged); } }
                        Some("idlix-autonext-toggle") => { self.toggle_auto_next(store); merge_action(&mut action, PlayerAction::StatusChanged); }
                        Some("idlix-episodes") => { self.toggle_episodes_drawer(); merge_action(&mut action, PlayerAction::StatusChanged); }
                        Some("idlix-dismiss-up-next") => {
                            self.dismiss_up_next();
                            merge_action(&mut action, PlayerAction::StatusChanged);
                        }
                        _ => {}
                    }
                }
                MpvEvent::PlaybackRestart => {
                    if let Some(child) = self.child {
                        enable_mpv_child_input(child);
                    }
                }
                MpvEvent::Shutdown => {
                    merge_action(&mut action, PlayerAction::LeavePlayer);
                }
                _ => {}
            }
        }

        if trigger_retry {
            let _ = self.retry(parent_hwnd, api);
            return PlayerAction::StatusChanged;
        }
        if trigger_next {
            if let Some(title) = self.play_next(parent_hwnd, api) {
                return PlayerAction::TitleChanged(title);
            }
        }
        if trigger_prev {
            if let Some(title) = self.play_previous(parent_hwnd, api) {
                return PlayerAction::TitleChanged(title);
            }
        }

        if self.overlay.status_text != old_status_text
            || self.overlay.status_detail != old_status_detail
        {
            merge_action(&mut action, PlayerAction::StatusChanged);
        }

        if let Some(mpv) = &self.mpv {
            self.overlay.paused = mpv.is_paused();
            if self.is_loaded {
                let pos = mpv.time_pos();
                let dur = mpv.duration();
                if pos.is_finite() && pos >= 0.0 {
                    self.last_pos = pos;
                }
                if dur.is_finite() && dur > 0.0 {
                    self.last_dur = dur;
                }
                let is_ep = self.request.as_ref().is_some_and(PlayRequest::is_episode);
                self.overlay.auto_next = self.settings.autoplay_next;
                if let Some(req) = &self.request {
                    self.overlay.episodes = req.playlist.iter().map(|e| (e.title.clone(), e.has_video(), true)).collect();
                    self.overlay.current_episode = req.playlist_index;
                    if let Some(mpv) = &self.mpv {
                        mpv.command_async(&["script-message", "idlix-osc-episodes", if is_ep { "yes" } else { "no" }, if self.find_prev_playable_index().is_some() { "yes" } else { "no" }, if self.find_next_playable_index().is_some() { "yes" } else { "no" }, if self.overlay.drawer_open { "yes" } else { "no" }]);
                    }
                }
                self.overlay.skip_intro_visible = should_show_skip_intro(
                    is_ep,
                    self.settings.skip_intro_secs,
                    self.skip_intro_done,
                    self.last_pos,
                );
                self.overlay.skip_outro_visible = is_ep && self.settings.skip_outro_secs > 0
                    && self.last_dur > 120.0 && self.last_dur - self.last_pos <= self.settings.skip_outro_secs as f64
                    && self.last_dur - self.last_pos > 0.0;
                let next_idx = self.find_next_playable_index();
                if let Some(secs_left) = should_show_up_next(
                    self.settings.autoplay_next,
                    self.up_next_dismissed,
                    next_idx.is_some(),
                    self.last_pos,
                    self.last_dur,
                ) {
                    let next_title = next_idx
                        .and_then(|i| self.request.as_ref()?.playlist.get(i))
                        .map(|e| e.title.clone());
                    self.overlay.up_next_text = next_title;
                    self.overlay.up_next_countdown = secs_left;
                } else {
                    self.overlay.up_next_text = None;
                    self.overlay.up_next_countdown = 0;
                }
            }
        }
        action
    }

    pub fn tick_progress(&mut self) {
        if let (Some(mpv), Some(store), Some(req)) = (&self.mpv, self.store, &self.request) {
            if self.is_loaded {
                store.save_progress_async(&req.meta, mpv.time_pos(), mpv.duration());
            }
        }
    }

    pub fn tick_claim_refresh(&mut self, api: &GuestClient) {
        if let Ok(mut slot) = self.refreshed_token.try_lock() {
            if let Some(maybe_tok) = slot.take() {
                if let Some(new_tok) = maybe_tok.filter(|s| !s.trim().is_empty()) {
                    self.renewal_token = Some(new_tok);
                }
            }
        }
        let Some(token) = self.renewal_token.clone().filter(|s| !s.trim().is_empty()) else {
            return;
        };
        if self.last_claim_refresh.elapsed() < CLAIM_REFRESH_INTERVAL {
            return;
        }
        if self
            .claim_refresh_in_flight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        self.last_claim_refresh = Instant::now();
        let client =
            GuestClient::with_base_and_ua(api.base().to_string(), api.user_agent().to_string());
        let cancel = self.cancel.clone();
        let in_flight = Arc::clone(&self.claim_refresh_in_flight);
        let out_slot = Arc::clone(&self.refreshed_token);
        let spawned = std::thread::Builder::new()
            .name("idlix-claim-refresh".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let res = client.refresh_claim(&token, cancel.as_deref());
                let new_tok = res.ok().and_then(|v| {
                    v.get("renewalToken")
                        .or_else(|| v.get("renewal_token"))
                        .and_then(|x| x.as_str())
                        .map(|s| s.to_string())
                });
                if let Ok(mut slot) = out_slot.lock() {
                    *slot = Some(new_tok);
                }
                in_flight.store(false, Ordering::SeqCst);
            });
        if spawned.is_err() {
            self.claim_refresh_in_flight.store(false, Ordering::SeqCst);
        }
    }

    pub fn handle_key(&mut self, vk: u32) -> PlayerAction {
        if self.mpv.is_none() {
            return match vk {
                0x1b | 0x08 => PlayerAction::LeavePlayer,
                0x46 | 0x7a => {
                    self.overlay.is_fullscreen = !self.overlay.is_fullscreen;
                    PlayerAction::ToggleFullscreen
                }
                _ => PlayerAction::None,
            };
        }
        match vk {
            0x20 => {
                if let Some(mpv) = &self.mpv {
                    let p = !mpv.is_paused();
                    mpv.set_pause(p);
                    self.overlay.paused = p;
                }
            }
            0x25 => {
                if let Some(mpv) = &self.mpv {
                    mpv.seek_relative(-10.0);
                }
            }
            0x27 => {
                if let Some(mpv) = &self.mpv {
                    mpv.seek_relative(10.0);
                }
            }
            0x26 => {
                if let Some(mpv) = &self.mpv {
                    let v = (mpv.get_int64("volume", 100) + 5).clamp(0, 100);
                    mpv.set_int64("volume", v);
                }
            }
            0x28 => {
                if let Some(mpv) = &self.mpv {
                    let v = (mpv.get_int64("volume", 100) - 5).clamp(0, 100);
                    mpv.set_int64("volume", v);
                }
            }
            0x4d => {
                if let Some(mpv) = &self.mpv {
                    mpv.set_flag("mute", !mpv.get_flag("mute", false));
                }
            }
            0x46 | 0x7a => {
                self.overlay.is_fullscreen = !self.overlay.is_fullscreen;
                return PlayerAction::ToggleFullscreen;
            }
            0x53 => {
                if !self.skip_intro() {
                    return PlayerAction::None;
                }
            }
            0x4e => { if !self.skip_outro() { return PlayerAction::None; } }
            0x41 => { if let Some(store) = self.store { self.toggle_auto_next(store); } }
            0x45 => { self.toggle_episodes_drawer(); if let Some(mpv) = &self.mpv { mpv.command_async(&["script-message", "idlix-osc-episodes", "yes", "yes", "yes", if self.overlay.drawer_open { "yes" } else { "no" }]); } }
            0x42 => {
                if let Some(store) = self.store {
                    if !self.bookmark_current_scene(store, "") {
                        return PlayerAction::None;
                    }
                } else {
                    return PlayerAction::None;
                }
            }
            0x1b | 0x08 => {
                if self.overlay.drawer_open { self.overlay.drawer_open = false; return PlayerAction::StatusChanged; }
                if self.overlay.is_fullscreen {
                    self.overlay.is_fullscreen = false;
                    return PlayerAction::ToggleFullscreen;
                }
                return PlayerAction::LeavePlayer;
            }
            _ => return PlayerAction::None,
        }
        PlayerAction::StatusChanged
    }

    pub fn resize(&mut self, rect: RECT) {
        if let Some(hwnd) = self.child {
            unsafe {
                let _ = MoveWindow(
                    hwnd,
                    rect.left,
                    rect.top,
                    (rect.right - rect.left).max(1),
                    (rect.bottom - rect.top).max(1),
                    true,
                );
            }
            enable_mpv_child_input(hwnd);
        }
    }

    pub fn stop(&mut self) {
        // Strict teardown order:
        // 1. Cancel resolver & join
        // 2. Reset execution state
        // 3. Flush progress writes
        // 4. Stop feeder FIRST
        // 5. Terminate/drop mpv
        // 6. Hide & destroy child HWND
        self.teardown_playback();
        if let Some(hwnd) = self.child.take() {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
                let _ = DestroyWindow(hwnd);
            }
        }
        self.request = None;
        self.parent = None;
        self.store = None;
        self.renewal_token = None;
        self.remote_subtitles.clear();
        self.local_subtitles.clear();
        self.pending_resume = None;
        self.auto_recovered = false;
        self.skip_intro_done = false;
        self.up_next_dismissed = false;
        self.last_pos = 0.0;
        self.last_dur = 0.0;
        self.overlay = PlayerOverlayState::default();
    }
}

impl<'a> Drop for PlayerController<'a> {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub(lang: &str, label: &str, url: &str) -> SubtitleTrack {
        SubtitleTrack {
            path: None,
            url: Some(url.into()),
            lang: Some(lang.into()),
            language: None,
            label: Some(label.into()),
        }
    }

    #[test]
    fn subtitle_selection_priority() {
        let tracks = vec![
            sub("fr", "French", "https://cdn/fr.vtt"),
            sub("en", "English", "https://cdn/en.vtt"),
            sub("ind", "Bahasa Indonesia", "https://cdn/id.vtt"),
        ];
        assert_eq!(select_subtitle_index(&tracks, true, "fr"), Some(0));
        assert_eq!(select_subtitle_index(&tracks, true, "id"), Some(2));
        assert_eq!(select_subtitle_index(&tracks, true, "en"), Some(1));
        assert_eq!(select_subtitle_index(&tracks, true, "ja"), Some(2)); // falls back to ID
        assert_eq!(select_subtitle_index(&tracks, true, "off"), None);
        assert_eq!(select_subtitle_index(&tracks, false, "id"), None);

        let en_only = vec![
            sub("ja", "Japanese", "https://cdn/ja.vtt"),
            sub("eng", "English CC", "https://cdn/en.vtt"),
        ];
        assert_eq!(select_subtitle_index(&en_only, true, "id"), Some(1));

        let other_only = vec![sub("es", "Spanish", "https://cdn/es.vtt")];
        assert_eq!(select_subtitle_index(&other_only, true, "id"), Some(0));
    }

    #[test]
    fn subtitle_url_resolution() {
        assert_eq!(
            resolve_subtitle_url("https://cdn.example/a.vtt"),
            "https://cdn.example/a.vtt"
        );
        assert_eq!(
            resolve_subtitle_url("//cdn.example/a.vtt"),
            "https://cdn.example/a.vtt"
        );
        assert_eq!(
            resolve_subtitle_url("/subs/id.vtt"),
            format!("{WEB_ORIGIN}/subs/id.vtt")
        );
    }

    #[test]
    fn skip_intro_and_up_next_windows() {
        assert!(!should_show_skip_intro(false, 85, false, 30.0));
        assert!(!should_show_skip_intro(true, 0, false, 30.0));
        assert!(!should_show_skip_intro(true, 85, true, 30.0));
        assert!(!should_show_skip_intro(true, 85, false, 4.9));
        assert!(should_show_skip_intro(true, 85, false, 5.0));
        assert!(should_show_skip_intro(true, 85, false, 240.0));
        assert!(!should_show_skip_intro(true, 85, false, 241.0));

        assert_eq!(should_show_up_next(false, false, true, 90.0, 100.0), None);
        assert_eq!(should_show_up_next(true, true, true, 90.0, 100.0), None);
        assert_eq!(should_show_up_next(true, false, false, 90.0, 100.0), None);
        assert_eq!(should_show_up_next(true, false, true, 40.0, 60.0), None);
        assert_eq!(should_show_up_next(true, false, true, 65.0, 100.0), None);
        assert_eq!(should_show_up_next(true, false, true, 70.1, 100.0), Some(30));
        assert_eq!(should_show_up_next(true, false, true, 99.2, 100.0), Some(1));
        assert_eq!(should_show_up_next(true, false, true, 100.0, 100.0), None);
    }

    #[test]
    fn validate_subtitle_file_checks() {
        let dir = std::env::temp_dir().join(format!("idlix_sub_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);

        let valid = dir.join("ok.srt");
        std::fs::write(&valid, "1\n00:00:01,000 --> 00:00:02,000\nHello\n").unwrap();
        assert!(validate_subtitle_file(&valid).is_ok());

        let empty = dir.join("empty.srt");
        std::fs::write(&empty, b"").unwrap();
        assert!(validate_subtitle_file(&empty).is_err());

        let nul_head = dir.join("bin.srt");
        std::fs::write(&nul_head, b"abc\x00def").unwrap();
        assert!(validate_subtitle_file(&nul_head).is_err());

        let nul_late = dir.join("late.srt");
        let mut buf = vec![b'a'; 600];
        buf[550] = 0;
        std::fs::write(&nul_late, &buf).unwrap();
        assert!(validate_subtitle_file(&nul_late).is_ok());

        let big = dir.join("big.srt");
        let f = std::fs::File::create(&big).unwrap();
        f.set_len(MAX_SUBTITLE_BYTES + 1).unwrap();
        drop(f);
        assert!(validate_subtitle_file(&big).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn formats_qualities_and_timestamps() {
        assert_eq!(format_qualities_csv(&[360, 0, 720, 1080]), "360,720,1080");
        assert_eq!(format_timestamp(65.0), "01:05");
        assert_eq!(format_timestamp(3661.0), "1:01:01");
    }

    #[test]
    #[ignore = "live Win32/libmpv HLS RAM & mouse-to-OSC verification (requires %TEMP%\\idlix_hls_test)"]
    fn live_hls_ram_and_mouse_osc() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use windows::core::BOOL;
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::ClientToScreen;
        use windows::Win32::System::ProcessStatus::{
            K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
        };
        use windows::Win32::System::Threading::GetCurrentProcess;
        use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, EnumChildWindows, GetClassNameW, GetWindowLongPtrW, GetWindowRect,
            IsWindowVisible, PeekMessageW, SetCursorPos, SetForegroundWindow, ShowWindow,
            TranslateMessage, GWL_EXSTYLE, GWL_STYLE, MSG, PM_REMOVE, SW_SHOW, WM_LBUTTONDOWN,
            WM_LBUTTONUP, WS_OVERLAPPEDWINDOW,
        };

        unsafe extern "system" fn test_parent_wnd_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        fn sample_mem_mb() -> (f64, f64) {
            unsafe {
                let mut pmc = PROCESS_MEMORY_COUNTERS_EX::default();
                pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
                let ok = K32GetProcessMemoryInfo(
                    GetCurrentProcess(),
                    &mut pmc as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
                    pmc.cb,
                );
                if ok.as_bool() {
                    (
                        pmc.WorkingSetSize as f64 / (1024.0 * 1024.0),
                        pmc.PrivateUsage as f64 / (1024.0 * 1024.0),
                    )
                } else {
                    (0.0, 0.0)
                }
            }
        }

        fn pump_messages() {
            unsafe {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }

        fn hwnd_class(hwnd: HWND) -> String {
            let mut buf = [0u16; 128];
            let len = unsafe { GetClassNameW(hwnd, &mut buf) };
            String::from_utf16_lossy(&buf[..len.max(0) as usize])
        }

        unsafe extern "system" fn collect_child(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let list = &mut *(lparam.0 as *mut Vec<HWND>);
            list.push(hwnd);
            BOOL(1)
        }

        fn list_children(root: HWND) -> Vec<HWND> {
            let mut list: Vec<HWND> = Vec::new();
            unsafe {
                let _ = EnumChildWindows(
                    Some(root),
                    Some(collect_child),
                    LPARAM(&mut list as *mut _ as isize),
                );
            }
            list
        }

        let hls_dir = std::env::temp_dir().join("idlix_hls_test");
        assert!(
            hls_dir.join("index.m3u8").is_file(),
            "missing {}",
            hls_dir.join("index.m3u8").display()
        );
        let log_path = hls_dir.join("mpv.log");
        let _ = std::fs::remove_file(&log_path);

        // Local static HTTP server for %TEMP%\idlix_hls_test
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind hls server");
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop_srv = Arc::new(AtomicBool::new(false));
        let stop_srv_t = Arc::clone(&stop_srv);
        let hls_dir_t = hls_dir.clone();
        let srv_thread = std::thread::spawn(move || {
            while !stop_srv_t.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let dir = hls_dir_t.clone();
                        std::thread::spawn(move || {
                            let Ok(clone) = stream.try_clone() else { return };
                            let mut reader = BufReader::new(clone);
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                return;
                            }
                            let target = line.split_whitespace().nth(1).unwrap_or("/");
                            let name = target
                                .split('?')
                                .next()
                                .unwrap_or("/")
                                .trim_start_matches('/')
                                .to_string();
                            loop {
                                line.clear();
                                if reader.read_line(&mut line).unwrap_or(0) == 0
                                    || line.trim().is_empty()
                                {
                                    break;
                                }
                            }
                            let file_path = dir.join(&name);
                            if let Ok(bytes) = std::fs::read(&file_path) {
                                let ctype = if name.ends_with(".m3u8") {
                                    "application/vnd.apple.mpegurl"
                                } else {
                                    "video/mp2t"
                                };
                                let head = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    bytes.len()
                                );
                                let _ = stream.write_all(head.as_bytes());
                                let _ = stream.write_all(&bytes);
                            } else {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found",
                                );
                            }
                            let _ = stream.flush();
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let (ws0, priv0) = sample_mem_mb();
        println!("MEM baseline: WS={ws0:.1} MiB, Private={priv0:.1} MiB");

        let upstream = format!("http://127.0.0.1:{port}/index.m3u8");
        let feeder = Feeder::new(upstream, None, 0);
        feeder.start().expect("feeder start");

        ensure_mpv_host_class();
        let instance = HINSTANCE(unsafe { GetModuleHandleW(None).unwrap_or_default().0 });
        let parent_class = w!("IdlixLiveTestParent");
        unsafe {
            let wc = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(test_parent_wnd_proc),
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                lpszClassName: parent_class,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }

        let parent = unsafe {
            CreateWindowExW(
                Default::default(),
                parent_class,
                w!("IDLIX Live Test"),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_CLIPSIBLINGS | WS_VISIBLE,
                100,
                100,
                1024,
                620,
                None,
                None,
                Some(instance),
                None,
            )
            .expect("create parent")
        };
        let child = unsafe {
            CreateWindowExW(
                Default::default(),
                MPV_HOST_CLASS,
                w!(""),
                WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS | WS_VISIBLE,
                0,
                48,
                1008,
                533,
                Some(parent),
                None,
                Some(instance),
                None,
            )
            .expect("create child")
        };
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{
                SetWindowPos, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
            };
            let _ = ShowWindow(parent, SW_SHOW);
            let _ = SetWindowPos(parent, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
            let _ = SetForegroundWindow(parent);
        }
        pump_messages();

        let mut cfg = MpvConfig::from_settings(&AppSettings::default());
        cfg.wid = Some(child.0 as isize);
        cfg.title = "Live HLS Test".into();
        cfg.log_file = Some(log_path.clone());
        cfg.assets_dir = Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets"));

        let mpv = Mpv::new().expect("mpv new");
        mpv.configure_and_initialize(&cfg).expect("mpv init");
        mpv.set_option("msg-level", "all=v");
        let load_rc = mpv.loadfile(&feeder.url(), Some("replace"));
        println!("loadfile({}): rc={load_rc}", feeder.url());

        let start = Instant::now();
        let mut loaded = false;
        let mut max_ws = ws0;
        let mut max_priv = priv0;
        let mut next_sample = Duration::from_millis(500);
        while start.elapsed() < Duration::from_secs(5) {
            pump_messages();
            for ev in mpv.poll_events(32) {
                match ev {
                    MpvEvent::FileLoaded => {
                        loaded = true;
                        let (ws, pr) = sample_mem_mb();
                        println!("EVENT FileLoaded at {:?} (WS={ws:.1} MiB, Priv={pr:.1} MiB)", start.elapsed());
                    }
                    MpvEvent::PlaybackRestart => {
                        println!("EVENT PlaybackRestart at {:?}", start.elapsed());
                    }
                    MpvEvent::EndFile { reason, error, error_string } => {
                        println!("EVENT EndFile reason={reason} error={error} ({error_string})");
                    }
                    _ => {}
                }
            }
            if start.elapsed() >= next_sample {
                let (ws, pr) = sample_mem_mb();
                if ws > max_ws { max_ws = ws; }
                if pr > max_priv { max_priv = pr; }
                let pos = mpv.time_pos();
                let dur = mpv.duration();
                println!(
                    "t={:4.1}s pos={pos:5.2}/{dur:5.2} paused={} WS={ws:6.1} MiB Priv={pr:6.1} MiB",
                    start.elapsed().as_secs_f32(),
                    mpv.is_paused()
                );
                next_sample += Duration::from_millis(500);
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        println!(
            "VIDEO: loaded={loaded} vo={} gpu_api={} hwdec={} {}x{} osc={} input_cursor={} bindings={}",
            mpv.get_string("current-vo", "?"),
            mpv.get_string("gpu-api", "?"),
            mpv.get_string("hwdec-current", "?"),
            mpv.get_int64("width", 0),
            mpv.get_int64("height", 0),
            mpv.get_string("osc", "?"),
            mpv.get_string("input-cursor", "?"),
            mpv.get_string("input-default-bindings", "?"),
        );

        // Apply the exact production fix used in PlayerController (FileLoaded/PlaybackRestart/resize)
        enable_mpv_child_input(child);

        let children = list_children(parent);
        println!("HWND hierarchy under parent (0x{:X}): {} windows", parent.0 as usize, children.len());
        let mut deepest_child = child;
        for h in &children {
            let mut rc = RECT::default();
            unsafe { let _ = GetWindowRect(*h, &mut rc); }
            let style = unsafe { GetWindowLongPtrW(*h, GWL_STYLE) };
            let ex = unsafe { GetWindowLongPtrW(*h, GWL_EXSTYLE) };
            let vis = unsafe { IsWindowVisible(*h).as_bool() };
            let ena = unsafe { IsWindowEnabled(*h).as_bool() };
            let cls = hwnd_class(*h);
            println!(
                "  hwnd=0x{:X} class={cls:?} vis={vis} ena={ena} style=0x{style:X} ex=0x{ex:X} rect=({},{},{},{})",
                h.0 as usize, rc.left, rc.top, rc.right, rc.bottom
            );
            if *h != child {
                deepest_child = *h;
            }
        }

        // Mouse-to-OSC check 1: real OS cursor moves via SetCursorPos hit mpv child and set hover:true
        use windows::Win32::UI::WindowsAndMessaging::WindowFromPoint;
        let pos_before = mpv.get_string("mouse-pos", "");
        let mut pt1 = POINT { x: 250, y: 200 };
        unsafe {
            let _ = ClientToScreen(child, &mut pt1);
            let _ = SetCursorPos(pt1.x, pt1.y);
        }
        let hit1 = unsafe { WindowFromPoint(pt1) };
        let t1 = Instant::now();
        while t1.elapsed() < Duration::from_millis(350) {
            pump_messages();
            let _ = mpv.poll_events(16);
            std::thread::sleep(Duration::from_millis(16));
        }
        let pos_after_cursor1 = mpv.get_string("mouse-pos", "");

        let mut pt2 = POINT { x: 520, y: 310 };
        unsafe {
            let _ = ClientToScreen(child, &mut pt2);
            let _ = SetCursorPos(pt2.x, pt2.y);
        }
        let hit2 = unsafe { WindowFromPoint(pt2) };
        let t2 = Instant::now();
        while t2.elapsed() < Duration::from_millis(350) {
            pump_messages();
            let _ = mpv.poll_events(16);
            std::thread::sleep(Duration::from_millis(16));
        }
        let pos_after_cursor2 = mpv.get_string("mouse-pos", "");

        // Mouse-to-OSC check 2: left click at cursor position toggles pause via idlix_osc.lua MBTN_LEFT
        let paused_before = mpv.is_paused();
        let lp_click = LPARAM(((310isize) << 16) | 520isize);
        unsafe {
            let _ = PostMessageW(Some(deepest_child), WM_LBUTTONDOWN, WPARAM(1), lp_click);
            let _ = PostMessageW(Some(deepest_child), WM_LBUTTONUP, WPARAM(0), lp_click);
        }
        let t3 = Instant::now();
        while t3.elapsed() < Duration::from_millis(500) {
            pump_messages();
            let _ = mpv.poll_events(16);
            std::thread::sleep(Duration::from_millis(16));
        }
        let paused_after_click = mpv.is_paused();

        let hit1_class = hwnd_class(hit1);
        let hit2_class = hwnd_class(hit2);
        println!(
            "MOUSE WindowFromPoint1=0x{:X} ({hit1_class:?}) WindowFromPoint2=0x{:X} ({hit2_class:?})",
            hit1.0 as usize,
            hit2.0 as usize,
        );
        println!("MOUSE mouse-pos before         : {pos_before}");
        println!("MOUSE mouse-pos SetCursorPos1  : {pos_after_cursor1}");
        println!("MOUSE mouse-pos SetCursorPos2  : {pos_after_cursor2}");
        println!("MOUSE pause before={paused_before} after_click={paused_after_click}");

        // Teardown
        feeder.stop();
        mpv.terminate();
        drop(mpv);
        drop(feeder);
        unsafe {
            let _ = DestroyWindow(child);
            let _ = DestroyWindow(parent);
        }
        stop_srv.store(true, Ordering::SeqCst);
        let _ = srv_thread.join();
        std::thread::sleep(Duration::from_millis(500));
        let (ws_after, priv_after) = sample_mem_mb();
        println!(
            "MEM summary: base=({ws0:.1}/{priv0:.1}) peak=({max_ws:.1}/{max_priv:.1}) after_teardown=({ws_after:.1}/{priv_after:.1}) MiB (WS/Priv)"
        );

        assert!(loaded, "HLS stream did not fire FileLoaded");
        assert!(max_priv < 1024.0, "Abnormal RAM spike: peak private={max_priv:.1} MiB");
        assert_eq!(hit1_class, "mpv", "Cursor did not hit enabled mpv child HWND");
        assert_ne!(
            pos_after_cursor1, pos_after_cursor2,
            "mpv mouse-pos did not change when moving cursor across video surface"
        );
        assert!(
            pos_after_cursor1.contains("\"hover\":true") && pos_after_cursor2.contains("\"hover\":true"),
            "mpv mouse-pos did not report hover:true ({pos_after_cursor1} -> {pos_after_cursor2})"
        );
        assert_ne!(paused_before, paused_after_click, "Left click did not toggle pause via idlix_osc.lua");
    }
}
