//! Ultra-low-RAM image pipeline for the native UI.
//!
//! TMDB image URLs are cached atomically on disk (100 MiB cap) and decoded
//! directly to premultiplied BGRA32 at the exact display size through WIC
//! (never holding full-resolution bitmaps in RAM). An [`ImageManager`] owns a
//! byte-budgeted LRU RAM staging cache fed by one 128 KiB-stack worker in
//! low-RAM mode (two 256 KiB workers otherwise) with a bounded request queue
//! and in-flight deduplication. Pixels are evicted from the CPU cache as soon
//! as they are uploaded to the UI bitmap cache.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, RPC_E_CHANGED_MODE, WPARAM};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapScaler, IWICImagingFactory,
    IWICPalette, WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand, WICRect,
};
use windows::Win32::Networking::WinHttp::{
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_ADDREQ_FLAG_ADD,
    WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

const DISK_LIMIT: u64 = 100 * 1024 * 1024;
const MEMORY_LIMIT_LOW: usize = 2 * 1024 * 1024;
const MEMORY_LIMIT_NORMAL: usize = 24 * 1024 * 1024;
const MAX_DOWNLOAD_BYTES: usize = 12 * 1024 * 1024;
const DOWNLOAD_TIMEOUT_MS: i32 = 15_000;
const IMAGE_USER_AGENT: &str = "Mozilla/5.0";
const IMAGE_WORKERS_NORMAL: usize = 2;
const WORKER_STACK_NORMAL: usize = 256 * 1024;
const WORKER_STACK_LOW: usize = 128 * 1024;
const MAX_PENDING_REQUESTS: usize = 20;

/// Resolves a TMDB image path to a URL. Absolute web URLs pass through intact.
pub fn image_url(path: &str, kind: ImageKind) -> Option<String> {
    image_url_for(path, kind, false)
}

/// Like [`image_url`], but selects right-sized TMDB tiers in low-RAM mode
/// (posters render at ~152-190px, stills/hubs at ~240-264px).
pub fn image_url_for(path: &str, kind: ImageKind, low_ram_mode: bool) -> Option<String> {
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    if path.starts_with("https://") || path.starts_with("http://") {
        return Some(path.to_string());
    }
    let size = if low_ram_mode {
        match kind {
            ImageKind::Poster => "w185",
            ImageKind::Still | ImageKind::Logo | ImageKind::Hub => "w300",
            ImageKind::Backdrop => "w780",
        }
    } else {
        match kind {
            ImageKind::Poster => "w342",
            ImageKind::Still | ImageKind::Logo | ImageKind::Hub => "w500",
            ImageKind::Backdrop => "w1280",
        }
    };
    Some(format!(
        "https://image.tmdb.org/t/p/{size}/{}",
        path.trim_start_matches('/')
    ))
}

/// Alias for [`image_url`].
pub fn resolve_image_url(path: &str, kind: ImageKind) -> Option<String> {
    image_url(path, kind)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageKind {
    Poster,
    Still,
    Logo,
    Hub,
    Backdrop,
}

fn cache_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("idlix-windows")
        .join("cache")
        .join("posters")
}

fn key_path(url: &str) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    url.hash(&mut hasher);
    cache_dir().join(format!("{:016x}.img", hasher.finish()))
}

/// Reads a cached image and touches its mtime so pruning approximates LRU.
pub fn read_disk(url: &str) -> io::Result<Option<Vec<u8>>> {
    let path = key_path(url);
    match fs::read(&path) {
        Ok(bytes) => {
            let _ = fs::File::open(path).and_then(|f| f.set_modified(std::time::SystemTime::now()));
            Ok(Some(bytes))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Atomically stores bytes then prunes oldest cache entries above 100 MiB.
pub fn write_disk(url: &str, bytes: &[u8]) -> io::Result<()> {
    let dir = cache_dir();
    fs::create_dir_all(&dir)?;
    let path = key_path(url);
    let temp = path.with_extension("part");
    fs::write(&temp, bytes)?;
    fs::rename(&temp, &path)?;
    prune_disk_cache(DISK_LIMIT)
}

fn prune_disk_cache(limit: u64) -> io::Result<()> {
    let dir = cache_dir();
    let mut entries = Vec::new();
    let mut total = 0u64;
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        if !meta.is_file() || entry.path().extension().is_none_or(|x| x != "img") {
            continue;
        }
        total = total.saturating_add(meta.len());
        entries.push((
            meta.modified().unwrap_or(std::time::UNIX_EPOCH),
            meta.len(),
            entry.path(),
        ));
    }
    entries.sort_by_key(|e| e.0);
    for (_, size, path) in entries {
        if total <= limit {
            break;
        }
        if fs::remove_file(path).is_ok() {
            total = total.saturating_sub(size);
        }
    }
    Ok(())
}

/// Returns `(file_count, byte_count)` for Settings.
pub fn disk_cache_stats() -> io::Result<(usize, u64)> {
    let dir = cache_dir();
    if !dir.exists() {
        return Ok((0, 0));
    }
    let mut count = 0usize;
    let mut bytes = 0u64;
    for entry in fs::read_dir(dir)? {
        let meta = entry?.metadata()?;
        if meta.is_file() {
            count += 1;
            bytes = bytes.saturating_add(meta.len());
        }
    }
    Ok((count, bytes))
}

/// Returns `(file_count, byte_count)` for Settings; zero on IO failure.
pub fn cache_stats() -> (usize, u64) {
    disk_cache_stats().unwrap_or((0, 0))
}

pub fn clear_disk_cache() -> io::Result<()> {
    let dir = cache_dir();
    if dir.exists() {
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// WinHTTP image downloader
// ---------------------------------------------------------------------------

struct HttpHandles {
    session: *mut c_void,
    connect: *mut c_void,
    request: *mut c_void,
}

impl Drop for HttpHandles {
    fn drop(&mut self) {
        unsafe {
            if !self.session.is_null() {
                let _ = WinHttpCloseHandle(self.session);
            }
            if !self.connect.is_null() {
                let _ = WinHttpCloseHandle(self.connect);
            }
            if !self.request.is_null() {
                let _ = WinHttpCloseHandle(self.request);
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn parse_http_url(url: &str) -> Result<(bool, String, u16, String), String> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| format!("Invalid image URL: {}", &url[..url.len().min(80)]))?;
    let secure = match scheme.to_ascii_lowercase().as_str() {
        "https" => true,
        "http" => false,
        other => return Err(format!("Unsupported image URL scheme: {other}")),
    };
    let end_authority = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end_authority];
    let mut tail = &rest[end_authority..];
    if let Some(hash) = tail.find('#') {
        tail = &tail[..hash];
    }
    let path = if tail.is_empty() {
        "/".to_string()
    } else if tail.starts_with('?') {
        format!("/{tail}")
    } else {
        tail.to_string()
    };
    let hostport = authority.rsplit('@').next().unwrap_or(authority);
    let default_port = if secure { 443 } else { 80 };
    let (host, port) = if let Some(rest) = hostport.strip_prefix('[') {
        let close = rest.find(']').ok_or("Invalid IPv6 host")?;
        let host = rest[..close].to_string();
        let after = &rest[close + 1..];
        let port = match after.strip_prefix(':') {
            Some(p) => p.parse().map_err(|_| "Invalid port".to_string())?,
            None => default_port,
        };
        (host, port)
    } else if let Some((h, p)) = hostport.rsplit_once(':') {
        if !h.is_empty() && !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) {
            (h.to_string(), p.parse().map_err(|_| "Invalid port".to_string())?)
        } else {
            (hostport.to_string(), default_port)
        }
    } else {
        (hostport.to_string(), default_port)
    };
    if host.is_empty() {
        return Err("Invalid image URL (empty host)".into());
    }
    Ok((secure, host, port, path))
}

/// Downloads image bytes over WinHTTP (15 s timeout, 12 MiB cap).
pub fn download_image(url: &str) -> Result<Vec<u8>, String> {
    let (secure, host, port, path) = parse_http_url(url)?;
    let user_agent = wide(IMAGE_USER_AGENT);
    let open = |kind| unsafe {
        WinHttpOpen(
            PCWSTR(user_agent.as_ptr()),
            kind,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    };
    let loopback = host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1";
    let mut session = if loopback {
        open(WINHTTP_ACCESS_TYPE_NO_PROXY)
    } else {
        let h = open(WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY);
        if h.is_null() {
            open(WINHTTP_ACCESS_TYPE_DEFAULT_PROXY)
        } else {
            h
        }
    };
    if session.is_null() {
        session = open(WINHTTP_ACCESS_TYPE_DEFAULT_PROXY);
    }
    if session.is_null() {
        return Err("WinHttpOpen failed".into());
    }
    let mut handles = HttpHandles {
        session,
        connect: std::ptr::null_mut(),
        request: std::ptr::null_mut(),
    };
    unsafe {
        let _ = WinHttpSetTimeouts(
            handles.session,
            DOWNLOAD_TIMEOUT_MS,
            DOWNLOAD_TIMEOUT_MS,
            DOWNLOAD_TIMEOUT_MS,
            DOWNLOAD_TIMEOUT_MS,
        );
    }
    let host_w = wide(&host);
    handles.connect = unsafe { WinHttpConnect(handles.session, PCWSTR(host_w.as_ptr()), port, 0) };
    if handles.connect.is_null() {
        return Err("WinHttpConnect failed".into());
    }
    let flags = if secure {
        WINHTTP_FLAG_SECURE
    } else {
        WINHTTP_OPEN_REQUEST_FLAGS(0)
    };
    let path_w = wide(&path);
    handles.request = unsafe {
        WinHttpOpenRequest(
            handles.connect,
            w!("GET"),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        )
    };
    if handles.request.is_null() {
        return Err("WinHttpOpenRequest failed".into());
    }
    let headers = "User-Agent: Mozilla/5.0\r\nAccept: image/avif,image/webp,image/png,image/*,*/*;q=0.8\r\n";
    let headers_w: Vec<u16> = headers.encode_utf16().collect();
    unsafe {
        WinHttpAddRequestHeaders(
            handles.request,
            &headers_w,
            WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
        )
        .map_err(|e| format!("WinHttpAddRequestHeaders failed: {e}"))?;
        WinHttpSendRequest(handles.request, None, None, 0, 0, 0)
            .map_err(|e| format!("WinHttpSendRequest failed: {e}"))?;
        WinHttpReceiveResponse(handles.request, std::ptr::null_mut())
            .map_err(|e| format!("WinHttpReceiveResponse failed: {e}"))?;
    }
    let mut status: u32 = 0;
    let mut status_len = std::mem::size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            handles.request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .map_err(|e| format!("WinHttpQueryHeaders failed: {e}"))?;
    }
    if !(200..300).contains(&status) {
        return Err(format!("Image download returned HTTP {status}"));
    }
    let mut out = Vec::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        let mut available: u32 = 0;
        unsafe {
            WinHttpQueryDataAvailable(handles.request, &mut available)
                .map_err(|e| format!("WinHttpQueryDataAvailable failed: {e}"))?;
        }
        if available == 0 {
            break;
        }
        let want = (available as usize).min(buf.len());
        let mut got: u32 = 0;
        unsafe {
            WinHttpReadData(
                handles.request,
                buf.as_mut_ptr() as *mut c_void,
                want as u32,
                &mut got,
            )
            .map_err(|e| format!("WinHttpReadData failed: {e}"))?;
        }
        if got == 0 {
            break;
        }
        if out.len() + got as usize > MAX_DOWNLOAD_BYTES {
            return Err(format!("Image exceeds {MAX_DOWNLOAD_BYTES} byte limit"));
        }
        out.extend_from_slice(&buf[..got as usize]);
    }
    if out.is_empty() {
        return Err("Image download returned no bytes".into());
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// WIC scaled decoder
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    /// Premultiplied BGRA32 (`width * height * 4` bytes).
    pub pixels: Vec<u8>,
}

struct ComGuard(bool);

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

/// Decodes and scales image bytes directly to premultiplied BGRA32.
///
/// The output is always exactly `target_w x target_h`. With `cover_crop=true`
/// the image aspect-fills and is center-cropped; with `cover_crop=false` it
/// aspect-fits and is centered on a transparent canvas.
pub fn decode_scaled_bgra(
    bytes: &[u8],
    target_w: u32,
    target_h: u32,
    cover_crop: bool,
) -> Result<DecodedImage, String> {
    if target_w == 0 || target_h == 0 {
        return Err("Target image dimensions must be non-zero".into());
    }
    if bytes.is_empty() {
        return Err("Empty image data".into());
    }
    let out_len = (target_w as usize)
        .checked_mul(target_h as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "Target image dimensions overflow".to_string())?;

    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if hr.is_err() && hr != RPC_E_CHANGED_MODE {
        return Err(format!("COM initialization failed: {hr:?}"));
    }
    let _com = ComGuard(hr.is_ok());

    let result = (|| -> Result<DecodedImage, String> {
        let factory: IWICImagingFactory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                .map_err(|e| format!("WIC factory unavailable: {e}"))?;
        let stream = unsafe { factory.CreateStream() }.map_err(wic_err)?;
        unsafe { stream.InitializeFromMemory(bytes) }.map_err(wic_err)?;
        let decoder = unsafe {
            factory.CreateDecoderFromStream(
                &stream,
                std::ptr::null(),
                WICDecodeMetadataCacheOnDemand,
            )
        }
        .map_err(wic_err)?;
        let frame = unsafe { decoder.GetFrame(0) }.map_err(wic_err)?;
        let (mut orig_w, mut orig_h) = (0u32, 0u32);
        unsafe { frame.GetSize(&mut orig_w, &mut orig_h) }.map_err(wic_err)?;
        if orig_w == 0 || orig_h == 0 {
            return Err("Decoded image has zero dimensions".into());
        }

        // Integer aspect math; scaled dimensions are always >= 1.
        let (sw, sh, tw, th) = (
            orig_w as u64,
            orig_h as u64,
            target_w as u64,
            target_h as u64,
        );
        let (scaled_w, scaled_h) = if cover_crop {
            if sw * th >= tw * sh {
                let w = ((sw * th + sh / 2) / sh).max(tw);
                (w as u32, target_h)
            } else {
                let h = ((sh * tw + sw / 2) / sw).max(th);
                (target_w, h as u32)
            }
        } else if sw * th > tw * sh {
            let h = ((sh * tw + sw / 2) / sw).clamp(1, th) as u32;
            (target_w, h)
        } else {
            let w = ((sw * th + sh / 2) / sh).clamp(1, tw) as u32;
            (w, target_h)
        };

        let scaler: IWICBitmapScaler = unsafe { factory.CreateBitmapScaler() }.map_err(wic_err)?;
        unsafe {
            scaler.Initialize(
                &frame,
                scaled_w,
                scaled_h,
                WICBitmapInterpolationModeFant,
            )
        }
        .map_err(wic_err)?;
        let converter = unsafe { factory.CreateFormatConverter() }.map_err(wic_err)?;
        unsafe {
            converter.Initialize(
                &scaler,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None::<&IWICPalette>,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
        }
        .map_err(wic_err)?;

        if cover_crop {
            let x = ((scaled_w - target_w) / 2) as i32;
            let y = ((scaled_h - target_h) / 2) as i32;
            let rect = WICRect {
                X: x,
                Y: y,
                Width: target_w as i32,
                Height: target_h as i32,
            };
            let mut pixels = vec![0u8; out_len];
            unsafe { converter.CopyPixels(&rect, target_w * 4, &mut pixels) }
                .map_err(wic_err)?;
            Ok(DecodedImage {
                width: target_w,
                height: target_h,
                pixels,
            })
        } else {
            let tmp_len = (scaled_w as usize)
                .checked_mul(scaled_h as usize)
                .and_then(|n| n.checked_mul(4))
                .ok_or_else(|| "Scaled image dimensions overflow".to_string())?;
            let mut tmp = vec![0u8; tmp_len];
            let rect = WICRect {
                X: 0,
                Y: 0,
                Width: scaled_w as i32,
                Height: scaled_h as i32,
            };
            unsafe { converter.CopyPixels(&rect, scaled_w * 4, &mut tmp) }.map_err(wic_err)?;
            let mut pixels = vec![0u8; out_len];
            let x0 = ((target_w - scaled_w) / 2) as usize;
            let y0 = ((target_h - scaled_h) / 2) as usize;
            let src_stride = scaled_w as usize * 4;
            let dst_stride = target_w as usize * 4;
            for row in 0..scaled_h as usize {
                let src = row * src_stride;
                let dst = (y0 + row) * dst_stride + x0 * 4;
                pixels[dst..dst + src_stride].copy_from_slice(&tmp[src..src + src_stride]);
            }
            Ok(DecodedImage {
                width: target_w,
                height: target_h,
                pixels,
            })
        }
    })();
    result
}

fn wic_err(e: windows::core::Error) -> String {
    format!("WIC error: {e}")
}

// ---------------------------------------------------------------------------
// ImageManager: RAM LRU cache + bounded worker pool
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RequestKey {
    url: String,
    target_w: u32,
    target_h: u32,
    cover_crop: bool,
}

#[derive(Debug, Clone, Copy)]
struct Notifier {
    hwnd: isize,
    msg: u32,
}

struct Job {
    key: RequestKey,
    generation: u64,
}

struct CacheEntry {
    image: Arc<DecodedImage>,
    bytes: usize,
    last_used: u64,
}

struct State {
    cache: HashMap<RequestKey, CacheEntry>,
    bytes: usize,
    budget: usize,
    clock: u64,
    pending: VecDeque<Job>,
    inflight: HashMap<RequestKey, Vec<Notifier>>,
    generation: u64,
}

impl State {
    fn touch(&mut self, key: &RequestKey) -> Option<Arc<DecodedImage>> {
        self.clock = self.clock.wrapping_add(1);
        let clock = self.clock;
        let entry = self.cache.get_mut(key)?;
        entry.last_used = clock;
        Some(entry.image.clone())
    }

    fn evict_oldest(&mut self) -> bool {
        let Some(oldest) = self
            .cache
            .iter()
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(key, _)| key.clone())
        else {
            return false;
        };
        if let Some(entry) = self.cache.remove(&oldest) {
            self.bytes = self.bytes.saturating_sub(entry.bytes);
        }
        true
    }

    fn evict_to_budget(&mut self) {
        while self.bytes > self.budget {
            if !self.evict_oldest() {
                break;
            }
        }
    }

    fn insert(&mut self, key: RequestKey, image: Arc<DecodedImage>) {
        let bytes = image.pixels.len();
        if bytes > self.budget {
            return;
        }
        if let Some(old) = self.cache.remove(&key) {
            self.bytes = self.bytes.saturating_sub(old.bytes);
        }
        while self.bytes + bytes > self.budget {
            if !self.evict_oldest() {
                break;
            }
        }
        if self.bytes + bytes > self.budget {
            return;
        }
        self.clock = self.clock.wrapping_add(1);
        self.cache.insert(
            key,
            CacheEntry {
                image,
                bytes,
                last_used: self.clock,
            },
        );
        self.bytes += bytes;
    }
}

struct Inner {
    state: Mutex<State>,
    cv: Condvar,
    shutdown: AtomicBool,
    workers: Mutex<Vec<JoinHandle<()>>>,
    handles: AtomicUsize,
}

fn post_notifiers(notifiers: &[Notifier]) {
    for n in notifiers {
        if n.hwnd != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(n.hwnd as *mut c_void)),
                    n.msg,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
}

fn load_and_decode(job: &Job) -> Result<DecodedImage, String> {
    let key = &job.key;
    let bytes = match read_disk(&key.url) {
        Ok(Some(bytes)) if !bytes.is_empty() => bytes,
        _ => {
            let downloaded = download_image(&key.url)?;
            let _ = write_disk(&key.url, &downloaded);
            downloaded
        }
    };
    decode_scaled_bgra(&bytes, key.target_w, key.target_h, key.cover_crop)
}

fn worker_loop(inner: Arc<Inner>) {
    loop {
        let job = {
            let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if inner.shutdown.load(Ordering::SeqCst) {
                    return;
                }
                if let Some(job) = st.pending.pop_front() {
                    break job;
                }
                st = inner.cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        };
        let result = load_and_decode(&job);
        let waiters = {
            let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let waiters = st.inflight.remove(&job.key).unwrap_or_default();
            if let Ok(image) = result {
                if st.generation == job.generation {
                    st.insert(job.key, Arc::new(image));
                }
            }
            waiters
        };
        post_notifiers(&waiters);
    }
}

/// Cloneable, thread-safe image cache with background WinHTTP/WIC workers.
pub struct ImageManager {
    inner: Arc<Inner>,
}

impl Clone for ImageManager {
    fn clone(&self) -> Self {
        self.inner.handles.fetch_add(1, Ordering::SeqCst);
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl Drop for ImageManager {
    fn drop(&mut self) {
        if self.inner.handles.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.shutdown();
        }
    }
}

impl ImageManager {
    /// Creates a manager with a 12 MiB budget in low-RAM mode, else 24 MiB.
    pub fn new(low_ram_mode: bool) -> Self {
        let budget = if low_ram_mode {
            MEMORY_LIMIT_LOW
        } else {
            MEMORY_LIMIT_NORMAL
        };
        let inner = Arc::new(Inner {
            state: Mutex::new(State {
                cache: HashMap::new(),
                bytes: 0,
                budget,
                clock: 0,
                pending: VecDeque::new(),
                inflight: HashMap::new(),
                generation: 0,
            }),
            cv: Condvar::new(),
            shutdown: AtomicBool::new(false),
            workers: Mutex::new(Vec::new()),
            handles: AtomicUsize::new(1),
        });
        let (worker_count, stack_bytes) = if low_ram_mode {
            (1, WORKER_STACK_LOW)
        } else {
            (IMAGE_WORKERS_NORMAL, WORKER_STACK_NORMAL)
        };
        let mut workers = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let worker_inner = inner.clone();
            if let Ok(handle) = std::thread::Builder::new()
                .name("idlix-img".into())
                .stack_size(stack_bytes)
                .spawn(move || worker_loop(worker_inner))
            {
                workers.push(handle);
            }
        }
        *inner.workers.lock().unwrap_or_else(|e| e.into_inner()) = workers;
        Self { inner }
    }

    pub fn set_budget_bytes(&self, bytes: usize) {
        let mut st = self.lock();
        st.budget = bytes;
        st.evict_to_budget();
    }

    pub fn memory_cache_bytes(&self) -> usize {
        self.lock().bytes
    }

    pub fn memory_cache_count(&self) -> usize {
        self.lock().cache.len()
    }

    /// Evicts one cached CPU copy (called right after the pixels are uploaded
    /// to the UI bitmap cache; the compressed file stays on disk).
    pub fn remove_cached(&self, url: &str, target_w: u32, target_h: u32, cover_crop: bool) {
        let key = RequestKey {
            url: url.to_string(),
            target_w,
            target_h,
            cover_crop,
        };
        let mut st = self.lock();
        if let Some(entry) = st.cache.remove(&key) {
            st.bytes = st.bytes.saturating_sub(entry.bytes);
        }
    }

    /// Clears the RAM cache and drops all pending requests.
    pub fn clear_memory_cache(&self) {
        let waiters = {
            let mut st = self.lock();
            st.generation = st.generation.wrapping_add(1);
            st.cache.clear();
            st.bytes = 0;
            let mut waiters = Vec::new();
            while let Some(job) = st.pending.pop_front() {
                if let Some(mut list) = st.inflight.remove(&job.key) {
                    waiters.append(&mut list);
                }
            }
            waiters
        };
        post_notifiers(&waiters);
    }

    /// Returns the cached image immediately, or queues a background load.
    ///
    /// On a cache miss the worker posts `notify_msg` to `notify_hwnd` when the
    /// request completes (or is dropped from the queue).
    pub fn get_or_request(
        &self,
        url: &str,
        target_w: u32,
        target_h: u32,
        cover_crop: bool,
        notify_hwnd: isize,
        notify_msg: u32,
    ) -> Option<Arc<DecodedImage>> {
        if target_w == 0 || target_h == 0 || url.trim().is_empty() {
            return None;
        }
        let key = RequestKey {
            url: url.to_string(),
            target_w,
            target_h,
            cover_crop,
        };
        let notifier = Notifier {
            hwnd: notify_hwnd,
            msg: notify_msg,
        };
        let mut dropped_waiters: Vec<Notifier> = Vec::new();
        let hit = {
            let mut st = self.lock();
            if self.inner.shutdown.load(Ordering::SeqCst) {
                return None;
            }
            if let Some(image) = st.touch(&key) {
                return Some(image);
            }
            if let Some(waiters) = st.inflight.get_mut(&key) {
                waiters.push(notifier);
                return None;
            }
            while st.pending.len() >= MAX_PENDING_REQUESTS {
                if let Some(dropped) = st.pending.pop_front() {
                    if let Some(mut waiters) = st.inflight.remove(&dropped.key) {
                        dropped_waiters.append(&mut waiters);
                    }
                } else {
                    break;
                }
            }
            let generation = st.generation;
            st.pending.push_back(Job {
                key: key.clone(),
                generation,
            });
            st.inflight.insert(key, vec![notifier]);
            self.inner.cv.notify_one();
            None
        };
        post_notifiers(&dropped_waiters);
        hit
    }

    /// Stops worker threads and drops pending work. Idempotent.
    pub fn shutdown(&self) {
        if self.inner.shutdown.swap(true, Ordering::SeqCst) {
            return;
        }
        {
            let mut st = self.lock();
            st.generation = st.generation.wrapping_add(1);
            st.pending.clear();
            st.inflight.clear();
        }
        self.inner.cv.notify_all();
        let workers = {
            let mut guard = self.inner.workers.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };
        for worker in workers {
            let _ = worker.join();
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

// ---------------------------------------------------------------------------
// Legacy renderer memory accounting (kept for existing callers)
// ---------------------------------------------------------------------------

static MEMORY_BYTES: OnceLock<Mutex<usize>> = OnceLock::new();
static LOW_RAM: OnceLock<Mutex<bool>> = OnceLock::new();

/// Tracks decoded memory owned by the renderer; returns false when over budget.
pub fn reserve_memory(bytes: usize) -> bool {
    let used = MEMORY_BYTES.get_or_init(|| Mutex::new(0));
    let low = LOW_RAM
        .get_or_init(|| Mutex::new(true))
        .lock()
        .map(|v| *v)
        .unwrap_or(true);
    let limit = if low { MEMORY_LIMIT_LOW } else { MEMORY_LIMIT_NORMAL };
    if let Ok(mut current) = used.lock() {
        if bytes > limit {
            return false;
        }
        if *current + bytes > limit {
            return false;
        }
        *current = current.saturating_add(bytes);
        true
    } else {
        false
    }
}

pub fn release_memory(bytes: usize) {
    if let Some(used) = MEMORY_BYTES.get() {
        if let Ok(mut current) = used.lock() {
            *current = current.saturating_sub(bytes);
        }
    }
}

pub fn set_low_ram_mode(enabled: bool) {
    *LOW_RAM
        .get_or_init(|| Mutex::new(true))
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = enabled;
}

pub fn memory_cache_bytes() -> usize {
    MEMORY_BYTES
        .get()
        .and_then(|v| v.lock().ok().map(|n| *n))
        .unwrap_or(0)
}

/// Legacy renderer cache reset hook.
pub fn clear_memory_cache() {
    if let Some(used) = MEMORY_BYTES.get() {
        if let Ok(mut current) = used.lock() {
            *current = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_key(url: &str) -> RequestKey {
        RequestKey {
            url: url.to_string(),
            target_w: 10,
            target_h: 10,
            cover_crop: true,
        }
    }

    fn tiny_image() -> Arc<DecodedImage> {
        Arc::new(DecodedImage {
            width: 10,
            height: 10,
            pixels: vec![0u8; 10 * 10 * 4],
        })
    }

    #[test]
    fn resolves_tmdb_sizes_and_preserves_absolute_url() {
        assert_eq!(
            image_url("/poster.jpg", ImageKind::Poster).unwrap(),
            "https://image.tmdb.org/t/p/w342/poster.jpg"
        );
        assert_eq!(
            resolve_image_url("still.jpg", ImageKind::Still).unwrap(),
            "https://image.tmdb.org/t/p/w500/still.jpg"
        );
        assert_eq!(
            image_url("/logo.png", ImageKind::Logo).unwrap(),
            "https://image.tmdb.org/t/p/w500/logo.png"
        );
        assert_eq!(
            image_url("/back.jpg", ImageKind::Backdrop).unwrap(),
            "https://image.tmdb.org/t/p/w1280/back.jpg"
        );
        assert_eq!(
            image_url("https://example.test/a", ImageKind::Poster).unwrap(),
            "https://example.test/a"
        );
        assert!(image_url("   ", ImageKind::Poster).is_none());
    }

    #[test]
    fn low_ram_tiers_are_right_sized() {
        assert_eq!(
            image_url_for("/poster.jpg", ImageKind::Poster, true).unwrap(),
            "https://image.tmdb.org/t/p/w185/poster.jpg"
        );
        assert_eq!(
            image_url_for("/still.jpg", ImageKind::Still, true).unwrap(),
            "https://image.tmdb.org/t/p/w300/still.jpg"
        );
        assert_eq!(
            image_url_for("/hub.jpg", ImageKind::Hub, true).unwrap(),
            "https://image.tmdb.org/t/p/w300/hub.jpg"
        );
        assert_eq!(
            image_url_for("/logo.png", ImageKind::Logo, true).unwrap(),
            "https://image.tmdb.org/t/p/w300/logo.png"
        );
        assert_eq!(
            image_url_for("/back.jpg", ImageKind::Backdrop, true).unwrap(),
            "https://image.tmdb.org/t/p/w780/back.jpg"
        );
    }

    #[test]
    fn lru_cache_respects_byte_budget_and_eviction_order() {
        let manager = ImageManager::new(true);
        assert_eq!(manager.inner.lock_budget_for_test(), MEMORY_LIMIT_LOW);
        let normal = ImageManager::new(false);
        assert_eq!(normal.inner.lock_budget_for_test(), MEMORY_LIMIT_NORMAL);
        normal.shutdown();

        let img = tiny_image(); // 400 bytes
        manager.set_budget_bytes(800);
        manager.lock().insert(test_key("a"), img.clone());
        manager.lock().insert(test_key("b"), img.clone());
        assert_eq!(manager.memory_cache_bytes(), 800);
        assert_eq!(manager.memory_cache_count(), 2);

        // Touch "a" so "b" becomes the oldest entry.
        assert!(manager.lock().touch(&test_key("a")).is_some());
        manager.lock().insert(test_key("c"), img.clone());
        assert_eq!(manager.memory_cache_bytes(), 800);
        assert_eq!(manager.memory_cache_count(), 2);
        assert!(manager.lock().cache.contains_key(&test_key("a")));
        assert!(!manager.lock().cache.contains_key(&test_key("b")));
        assert!(manager.lock().cache.contains_key(&test_key("c")));

        manager.set_budget_bytes(400);
        assert_eq!(manager.memory_cache_bytes(), 400);
        assert_eq!(manager.memory_cache_count(), 1);
        assert!(manager.memory_cache_bytes() <= 400);

        manager.clear_memory_cache();
        assert_eq!(manager.memory_cache_bytes(), 0);
        assert_eq!(manager.memory_cache_count(), 0);

        // Evicting a CPU copy after GPU upload frees its bytes immediately.
        manager.lock().insert(test_key("x"), img.clone());
        assert_eq!(manager.memory_cache_bytes(), 400);
        manager.remove_cached("x", 10, 10, true);
        assert_eq!(manager.memory_cache_bytes(), 0);
        assert_eq!(manager.memory_cache_count(), 0);
        manager.shutdown();
    }

    #[test]
    fn wic_decodes_and_scales_png_to_exact_size_bgra() {
        let png = include_bytes!("../assets/idlix.png");
        let cover = decode_scaled_bgra(png, 64, 48, true).expect("cover decode");
        assert_eq!((cover.width, cover.height), (64, 48));
        assert_eq!(cover.pixels.len(), 64 * 48 * 4);
        assert!(cover.pixels.iter().any(|&b| b != 0));

        let fit = decode_scaled_bgra(png, 80, 80, false).expect("fit decode");
        assert_eq!((fit.width, fit.height), (80, 80));
        assert_eq!(fit.pixels.len(), 80 * 80 * 4);
        assert!(fit.pixels.iter().any(|&b| b != 0));

        assert!(decode_scaled_bgra(png, 0, 48, true).is_err());
        assert!(decode_scaled_bgra(b"not an image", 16, 16, true).is_err());
    }
}

#[cfg(test)]
impl Inner {
    fn lock_budget_for_test(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .budget
    }
}
