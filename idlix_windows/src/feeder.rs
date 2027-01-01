//! Local HLS feeder: loopback HTTP server that rewrites upstream playlists and
//! streams segments to libmpv, injecting the redeem token only for stream
//! origins, preserving Range headers and selecting a single rendition.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::api::http::{
    parse_url, percent_decode, send, WinHttpResponse, WinHttpSession, CHUNK_SIZE,
};

/// Windows Chrome UA for CDN requests.
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const REFERER: &str = "https://z4.idlixku.com/";
const MAX_REDIRECTS: usize = 5;
const MAX_PLAYLIST_BYTES: usize = 8 * 1024 * 1024;
const MAX_BUFFERED_SEGMENT_BYTES: usize = 6 * 1024 * 1024;
const MAX_CAMOUFLAGE_SCAN: usize = 4096;
const MAX_UPSTREAM_ATTEMPTS: usize = 4;
const MAX_ACTIVE_CLIENTS: usize = 16;
const QUALITY_RUNGS: [u32; 7] = [240, 360, 480, 720, 1080, 1440, 2160];
const REDIRECT_CODES: [u16; 5] = [301, 302, 303, 307, 308];
const RETRYABLE_HTTP_CODES: [u16; 7] = [408, 425, 429, 500, 502, 503, 504];
const AUTH_EXPIRED_CODES: [u16; 2] = [401, 403];
const MP4_BOXES: [&[u8; 4]; 5] = [b"ftyp", b"styp", b"moof", b"moov", b"sidx"];
const DECOY_CT_PREFIXES: [&str; 6] = [
    "image/",
    "text/",
    "application/javascript",
    "application/x-javascript",
    "application/json",
    "application/octet-stream",
];

// ---------------------------------------------------------------------------
// pure helpers
// ---------------------------------------------------------------------------

/// Map widescreen/cinemascope resolutions (e.g. 1280x544, 640x272) to standard
/// quality tiers (720, 360). Falls back to bandwidth when no resolution.
pub fn normalize_quality_height(width: u32, height: u32, bandwidth: u64) -> u32 {
    if width > 0 || height > 0 {
        let eff = height.max((width as f64 * 9.0 / 16.0).round_ties_even() as u32);
        let mut nearest = QUALITY_RUNGS[0];
        let mut best_diff = u32::MAX;
        for r in QUALITY_RUNGS {
            let diff = r.abs_diff(eff);
            if diff < best_diff {
                best_diff = diff;
                nearest = r;
            }
        }
        let tolerance = 40u32.max((nearest as f64 * 0.16) as u32);
        if best_diff <= tolerance {
            return nearest;
        }
        return eff;
    }
    if bandwidth >= 5_000_000 {
        1080
    } else if bandwidth >= 1_800_000 {
        720
    } else if bandwidth >= 900_000 {
        480
    } else if bandwidth > 0 {
        360
    } else {
        0
    }
}

/// Raw value of query parameter `name` (no percent-decoding, `+` kept).
pub fn extract_raw_param(query: &str, name: &str) -> String {
    for part in query.split('&') {
        if part.is_empty() {
            continue;
        }
        if let Some((k, v)) = part.split_once('=') {
            if k == name {
                return v.to_string();
            }
        }
    }
    String::new()
}

/// Append `t=<raw>&pm=browser` unless the URL already carries a `t` param.
pub fn append_token_params(url: &str, raw_token: &str) -> String {
    if raw_token.is_empty() {
        return url.to_string();
    }
    let (before_frag, fragment) = match url.find('#') {
        Some(i) => (&url[..i], &url[i..]),
        None => (url, ""),
    };
    let (base, query) = match before_frag.find('?') {
        Some(i) => (&before_frag[..i], &before_frag[i + 1..]),
        None => (before_frag, ""),
    };
    let has_t = query
        .split('&')
        .filter(|p| !p.is_empty())
        .any(|p| p.split('=').next() == Some("t"));
    if has_t {
        return url.to_string();
    }
    let extra = format!("t={raw_token}&pm=browser");
    let new_query = if query.is_empty() {
        extra
    } else {
        format!("{query}&{extra}")
    };
    format!("{base}?{new_query}{fragment}")
}

fn scheme_of(url: &str) -> Option<&str> {
    let idx = url.find("://")?;
    let scheme = &url[..idx];
    if scheme.is_empty()
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return None;
    }
    Some(scheme)
}

fn strip_fragment(url: &str) -> &str {
    match url.find('#') {
        Some(i) => &url[..i],
        None => url,
    }
}

/// Split an absolute http(s) URL into (origin, path+query).
fn split_origin(url: &str) -> Option<(&str, &str)> {
    let scheme_end = url.find("://")?;
    let after = scheme_end + 3;
    let rest = &url[after..];
    let auth_end = rest
        .find(|c| matches!(c, '/' | '?' | '#'))
        .unwrap_or(rest.len());
    let origin_end = after + auth_end;
    let origin = &url[..origin_end];
    let tail = &url[origin_end..];
    Some((origin, tail))
}

fn remove_dot_segments(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let trailing_slash = path.ends_with('/');
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    let mut result = format!("/{}", out.join("/"));
    if trailing_slash && !result.ends_with('/') {
        result.push('/');
    }
    result
}

/// RFC 3986-ish resolve of `reference` against an absolute `base` URL.
pub fn urljoin(base: &str, reference: &str) -> String {
    let reference = reference.trim();
    if reference.is_empty() {
        return strip_fragment(base).to_string();
    }
    if scheme_of(reference).is_some() {
        return strip_fragment(reference).to_string();
    }
    let Some((origin, base_tail)) = split_origin(base) else {
        return reference.to_string();
    };
    let scheme = origin.split("://").next().unwrap_or("https");
    if let Some(rest) = reference.strip_prefix("//") {
        return format!("{scheme}://{}", strip_fragment(rest));
    }
    let base_no_frag = strip_fragment(base_tail);
    if reference.starts_with('#') {
        return format!("{origin}{base_no_frag}{reference}");
    }
    if reference.starts_with('?') {
        let base_path = base_tail
            .split('#')
            .next()
            .unwrap_or("")
            .split('?')
            .next()
            .unwrap_or("/");
        let base_path = if base_path.is_empty() { "/" } else { base_path };
        return format!("{origin}{base_path}{reference}");
    }
    let (ref_path, ref_query) = match reference.find('?') {
        Some(i) => (&reference[..i], &reference[i..]),
        None => (reference, ""),
    };
    let ref_frag = match ref_query.find('#') {
        Some(i) => &ref_query[i..],
        None => "",
    };
    let ref_query = &ref_query[..ref_query.len() - ref_frag.len()];
    let base_path = base_tail
        .split('#')
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("/");
    let joined_path = if ref_path.starts_with('/') {
        remove_dot_segments(ref_path)
    } else {
        let base_dir = match base_path.rfind('/') {
            Some(i) => &base_path[..=i],
            None => "/",
        };
        remove_dot_segments(&format!("{base_dir}{ref_path}"))
    };
    format!("{origin}{joined_path}{ref_query}{ref_frag}")
}

fn strip_bom(raw: &[u8]) -> &[u8] {
    raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw)
}

fn is_extm3u(raw: &[u8]) -> bool {
    trim_start_ws(strip_bom(raw)).starts_with(b"#EXTM3U")
}

/// Byte offset of verified 188-byte MPEG-TS packet alignment, if any.
/// Preserves valid ID3-prefixed TS segments (offset 0) and requires at least
/// 3 consecutive 0x47 sync bytes at 188-byte intervals so random/encrypted
/// payloads never false-match.
fn find_mpegts_sync_offset(data: &[u8]) -> Option<usize> {
    let n = data.len();
    if n >= 10 && data.starts_with(b"ID3") {
        return Some(0);
    }
    if n < 377 {
        return if n >= 189 && data[0] == 0x47 && data[188] == 0x47 {
            Some(0)
        } else {
            None
        };
    }
    if data[0] == 0x47 && data[188] == 0x47 && data[376] == 0x47 {
        return Some(0);
    }
    let limit = MAX_CAMOUFLAGE_SCAN.min(n - 377);
    let mut pos = 1usize;
    while pos <= limit {
        let Some(rel) = data[pos..=limit].iter().position(|&b| b == 0x47) else {
            break;
        };
        let idx = pos + rel;
        if data[idx + 188] == 0x47 && data[idx + 376] == 0x47 {
            if idx + 564 >= n || data[idx + 564] == 0x47 {
                return Some(idx);
            }
        }
        pos = idx + 1;
    }
    None
}

fn be_u32(b: &[u8]) -> usize {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize
}

/// Byte offset of a verified fMP4 box (ftyp/styp/moof/moov/sidx), if any.
fn find_fmp4_box_offset(data: &[u8]) -> Option<usize> {
    let n = data.len();
    if n < 12 {
        return None;
    }
    if data.len() >= 8 && MP4_BOXES.iter().any(|b| &data[4..8] == b.as_slice()) {
        let size = be_u32(&data[..4]);
        if (8..=n).contains(&size) || size == 0 || size == 1 {
            return Some(0);
        }
    }
    let limit = MAX_CAMOUFLAGE_SCAN.min(n - 8);
    for box_tag in [&b"ftyp"[..], &b"styp"[..], &b"moof"[..]] {
        let mut pos = 4usize;
        while pos <= limit {
            let end = (limit + 4).min(n);
            let Some(rel) = data[pos..end].windows(4).position(|w| w == box_tag) else {
                break;
            };
            let idx = pos + rel;
            if idx < 4 {
                pos = idx + 4;
                continue;
            }
            let off = idx - 4;
            let size = be_u32(&data[off..off + 4]);
            let cap = (n - off).max(65536);
            if (8..=cap).contains(&size) {
                return Some(off);
            }
            pos = idx + 4;
        }
    }
    None
}

/// Normalize content type and determine camouflage prefix byte offset for a
/// media segment chunk (`kind`: `"s"` segment, `"m"` EXT-X-MAP init segment).
fn inspect_segment_chunk(
    first: &[u8],
    upstream_ct: &str,
    allow_strip: bool,
    kind: &str,
) -> (String, usize) {
    let ct_low = upstream_ct
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if kind == "m" {
        if allow_strip && !first.is_empty() {
            if let Some(mp4_off) = find_fmp4_box_offset(first) {
                return ("video/mp4".to_string(), mp4_off);
            }
        }
        return ("video/mp4".to_string(), 0);
    }
    if !first.is_empty() {
        if let Some(mp4_off) = find_fmp4_box_offset(first) {
            if mp4_off == 0 || allow_strip {
                return (
                    "video/mp4".to_string(),
                    if allow_strip { mp4_off } else { 0 },
                );
            }
        }
    }
    if allow_strip && !first.is_empty() {
        if let Some(ts_off) = find_mpegts_sync_offset(first) {
            return ("video/mp2t".to_string(), ts_off);
        }
    }
    if ct_low.is_empty() || DECOY_CT_PREFIXES.iter().any(|p| ct_low.starts_with(p)) {
        return ("video/mp2t".to_string(), 0);
    }
    (upstream_ct.to_string(), 0)
}

fn is_playlist_hint(url: &str, content_type: &str) -> bool {
    let ct = content_type.to_ascii_lowercase();
    if ct.contains("mpegurl") {
        return true;
    }
    match parse_url(url) {
        Ok(p) => {
            let path_only = p.path.split('?').next().unwrap_or("").to_ascii_lowercase();
            path_only.ends_with(".m3u8") || path_only.ends_with(".m3u")
        }
        Err(_) => {
            let path = strip_fragment(url)
                .split('?')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            path.ends_with(".m3u8") || path.ends_with(".m3u")
        }
    }
}

fn find_resolution(line: &str) -> (u32, u32) {
    let Some(idx) = line.find("RESOLUTION=") else {
        return (0, 0);
    };
    let rest = &line[idx + "RESOLUTION=".len()..];
    let digits = |s: &str| -> (u32, usize) {
        let n = s.bytes().take_while(|b| b.is_ascii_digit()).count();
        (s[..n].parse::<u32>().unwrap_or(0), n)
    };
    let (w, n) = digits(rest);
    let after = &rest[n..];
    let Some(after_x) = after.strip_prefix(['x', 'X']) else {
        return (0, 0);
    };
    let (h, _) = digits(after_x);
    (w, h)
}

fn find_bandwidth(line: &str) -> u64 {
    let Some(idx) = line.find("BANDWIDTH=") else {
        return 0;
    };
    let rest = &line[idx + "BANDWIDTH=".len()..];
    let n = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    rest[..n].parse::<u64>().unwrap_or(0)
}

fn gen_session_token() -> String {
    static COUNT: AtomicU16 = AtomicU16::new(0);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let c = COUNT.fetch_add(1, Ordering::Relaxed) as u64;
    let mut x = t ^ c.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ ((std::process::id() as u64) << 24);
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    format!("{:016x}", x)
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host.to_ascii_lowercase().as_str(), "127.0.0.1" | "localhost" | "::1")
}

fn is_supported_url(url: &str) -> bool {
    matches!(scheme_of(url).map(|s| s.to_ascii_lowercase()).as_deref(), Some("http" | "https"))
}

fn trim_start_ws(bytes: &[u8]) -> &[u8] {
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    &bytes[i..]
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "OK",
    }
}

// ---------------------------------------------------------------------------
// shared state / HTTP handler
// ---------------------------------------------------------------------------

struct FeedState {
    preferred: u32,
    qualities: Vec<u32>,
    quality: u32,
    reported: bool,
}

type QualitiesCb = Box<dyn Fn(Vec<u32>, u32) + Send + Sync>;
type AuthExpiredCb = Box<dyn Fn(u16) + Send + Sync>;

#[derive(Clone, PartialEq, Eq, Hash)]
struct RouteKey {
    url: String,
    inject_token: bool,
    kind: String,
}

#[derive(Clone)]
struct RouteEntry {
    url: String,
    inject_token: bool,
    kind: String,
}

struct RouteTable {
    routes: HashMap<String, RouteEntry>,
    rev: HashMap<RouteKey, String>,
    next_id: u64,
}

struct Inner {
    master_url: String,
    token: String,
    stream_origins: Mutex<HashSet<String>>,
    prefix: String,
    master_path: String,
    proxy_path: String,
    routes: Mutex<RouteTable>,
    on_qualities: Option<QualitiesCb>,
    on_auth_expired: Mutex<Option<AuthExpiredCb>>,
    auth_expired_reported: AtomicBool,
    state: Mutex<FeedState>,
    http: Result<WinHttpSession, String>,
    port: AtomicU16,
    active_clients: AtomicUsize,
    stop: AtomicBool,
}

impl Inner {
    fn register_route(&self, absolute_url: &str, inject_token: bool, kind: &str, ext: &str) -> String {
        let key = RouteKey {
            url: absolute_url.to_string(),
            inject_token,
            kind: kind.to_string(),
        };
        let mut table = self.routes.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = table.rev.get(&key) {
            return format!(
                "http://127.0.0.1:{}{}",
                self.port.load(Ordering::SeqCst),
                existing
            );
        }
        table.next_id += 1;
        let rid = table.next_id.to_string();
        let path = format!("{}/{}/{}{}", self.prefix, kind, rid, ext);
        table.routes.insert(
            rid,
            RouteEntry {
                url: absolute_url.to_string(),
                inject_token,
                kind: kind.to_string(),
            },
        );
        table.rev.insert(key, path.clone());
        format!(
            "http://127.0.0.1:{}{}",
            self.port.load(Ordering::SeqCst),
            path
        )
    }

    fn resolve_route(&self, rid: &str) -> Option<RouteEntry> {
        self.routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .routes
            .get(rid)
            .cloned()
    }

    fn local(&self, absolute_url: &str, inject_token: bool, kind: &str, ext: &str) -> String {
        self.register_route(absolute_url, inject_token, kind, ext)
    }

    fn notify_auth_expired(&self, status: u16) {
        if self.stop.load(Ordering::SeqCst) {
            return;
        }
        if self.auth_expired_reported.swap(true, Ordering::SeqCst) {
            return;
        }
        let cb = self
            .on_auth_expired
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(cb) = cb {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(status)));
        }
    }

    fn is_stream_origin(&self, host: &str) -> bool {
        if host.is_empty() {
            return false;
        }
        let host = host.to_ascii_lowercase();
        self.stream_origins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&host)
    }

    fn record_stream_origin(&self, absolute_url: &str) {
        if let Ok(p) = parse_url(absolute_url) {
            let host = p.host.to_ascii_lowercase();
            if !host.is_empty() {
                self.stream_origins
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(host);
            }
        }
    }

    fn rewrite(&self, text: &str, base: &str) -> String {
        self.rewrite_inner(text, base, false)
    }

    fn rewrite_inner(&self, text: &str, base: &str, is_master: bool) -> String {
        let mut out: Vec<String> = Vec::new();
        for line in text.split('\n') {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let stripped = line.trim();
            if stripped.is_empty() {
                out.push(line.to_string());
                continue;
            }
            if stripped.starts_with('#') {
                let mut line_out = line.to_string();
                if line.contains("URI=\"") {
                    let upper = stripped.to_ascii_uppercase();
                    let (uri_kind, uri_ext) = if upper.starts_with("#EXT-X-KEY")
                        || upper.starts_with("#EXT-X-SESSION-KEY")
                    {
                        ("k", ".key")
                    } else if upper.starts_with("#EXT-X-MAP") {
                        ("m", ".mp4")
                    } else {
                        ("p", ".m3u8")
                    };
                    let mut stage = String::with_capacity(line_out.len() + 64);
                    let mut rest = line_out.as_str();
                    const NEEDLE: &str = "URI=\"";
                    while let Some(idx) = rest.find(NEEDLE) {
                        stage.push_str(&rest[..idx + NEEDLE.len()]);
                        let after = &rest[idx + NEEDLE.len()..];
                        match after.find('"') {
                            Some(end) => {
                                let raw = &after[..end];
                                let absolute = urljoin(base, raw);
                                self.record_stream_origin(&absolute);
                                stage.push_str(&self.local(&absolute, true, uri_kind, uri_ext));
                                stage.push('"');
                                rest = &after[end + 1..];
                            }
                            None => {
                                stage.push_str(after);
                                rest = "";
                                break;
                            }
                        }
                    }
                    stage.push_str(rest);
                    line_out = stage;
                }
                out.push(line_out);
            } else {
                let absolute = urljoin(base, stripped);
                self.record_stream_origin(&absolute);
                if is_master {
                    out.push(self.local(&absolute, true, "p", ".m3u8"));
                } else {
                    out.push(self.local(&absolute, true, "s", ".ts"));
                }
            }
        }
        out.join("\n")
    }

    fn process_master(&self, text: &str, base: &str) -> String {
        let lines: Vec<&str> = text.lines().collect();
        let mut heights: HashSet<u32> = HashSet::new();
        // (quality, bandwidth, header line, uri line)
        let mut variants: Vec<(u32, u64, &str, &str)> = Vec::new();
        let mut i = 0;
        while i < lines.len() {
            let line = lines[i].trim();
            if line.starts_with("#EXT-X-STREAM-INF:") {
                let (w, raw_h) = find_resolution(line);
                let bw = find_bandwidth(line);
                let q = normalize_quality_height(w, raw_h, bw);
                if q > 0 {
                    heights.insert(q);
                }
                let uri_line = lines.get(i + 1).map(|l| l.trim()).unwrap_or("");
                if !uri_line.is_empty() && !uri_line.starts_with('#') {
                    variants.push((q, bw, lines[i], lines[i + 1]));
                    i += 2;
                    continue;
                }
            }
            i += 1;
        }

        let mut report: Option<(Vec<u32>, u32)> = None;
        if !heights.is_empty() {
            let mut parsed_q: Vec<u32> = heights.into_iter().collect();
            parsed_q.sort_unstable();
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.qualities = parsed_q.clone();
            if st.quality == 0 {
                let preferred = st.preferred;
                let default = if preferred > 0 {
                    parsed_q
                        .iter()
                        .rev()
                        .find(|&&q| q <= preferred)
                        .copied()
                        .unwrap_or(parsed_q[0])
                } else {
                    parsed_q[parsed_q.len() - 1]
                };
                st.quality = default;
            }
            if !st.reported {
                st.reported = true;
                report = Some((parsed_q, st.quality));
            }
        }
        if let Some((qs, active)) = report {
            if let Some(cb) = &self.on_qualities {
                cb(qs, active);
            }
        }

        let quality = self.state.lock().unwrap_or_else(|e| e.into_inner()).quality;
        if quality > 0 && !variants.is_empty() {
            let exact: Vec<&(u32, u64, &str, &str)> =
                variants.iter().filter(|v| v.0 == quality).collect();
            let best = if !exact.is_empty() {
                // max by bandwidth; first wins ties
                let mut best = exact[0];
                for v in &exact[1..] {
                    if v.1 > best.1 {
                        best = v;
                    }
                }
                best
            } else {
                let mut best = &variants[0];
                let key = |v: &(u32, u64, &str, &str)| {
                    (v.0.abs_diff(quality), std::cmp::Reverse(v.1))
                };
                for v in &variants[1..] {
                    if key(v) < key(best) {
                        best = v;
                    }
                }
                best
            };
            let mut header_lines: Vec<&str> = Vec::new();
            let mut j = 0;
            while j < lines.len() {
                let st = lines[j].trim();
                if st.starts_with("#EXT-X-STREAM-INF:") {
                    if j + 1 < lines.len() && !lines[j + 1].trim().starts_with('#') {
                        j += 2;
                        continue;
                    }
                } else {
                    header_lines.push(lines[j]);
                }
                j += 1;
            }
            header_lines.push(best.2);
            header_lines.push(best.3);
            let selected = header_lines.join("\n");
            return self.rewrite_inner(&selected, base, true);
        }
        self.rewrite_inner(text, base, true)
    }

    fn open_upstream(
        &self,
        url: &str,
        method: &str,
        headers: &[(String, String)],
        inject_token: bool,
    ) -> Result<(WinHttpResponse, String), String> {
        let session = self.http.as_ref().map_err(|e| e.clone())?;
        let mut current = url.to_string();
        for _ in 0..=MAX_REDIRECTS {
            if !is_supported_url(&current) {
                return Err("Unsupported redirect scheme".into());
            }
            let host = parse_url(&current).map(|p| p.host).unwrap_or_default();
            let allow_token = inject_token && self.is_stream_origin(&host);
            let final_url = if allow_token {
                append_token_params(&current, &self.token)
            } else {
                current.clone()
            };
            let resp = send(session, method, &final_url, headers, None)?;
            if REDIRECT_CODES.contains(&resp.status) {
                let loc = resp.header("Location").unwrap_or("").to_string();
                drop(resp);
                if loc.is_empty() {
                    return Err("Redirect without Location".into());
                }
                let next = urljoin(&final_url, &loc);
                if allow_token {
                    self.record_stream_origin(&next);
                }
                current = next;
                continue;
            }
            return Ok((resp, final_url));
        }
        Err("Too many redirects".into())
    }
}

#[derive(Debug)]
enum BoundedError {
    TooLarge,
    Read,
}

fn read_bounded(
    resp: &mut WinHttpResponse,
    limit: usize,
    prefix: &[u8],
) -> Result<Vec<u8>, BoundedError> {
    let mut out: Vec<u8> = Vec::with_capacity(prefix.len().min(limit));
    out.extend_from_slice(prefix);
    if out.len() > limit {
        return Err(BoundedError::TooLarge);
    }
    let mut buf = vec![0u8; CHUNK_SIZE];
    loop {
        let want = (limit + 1 - out.len()).min(CHUNK_SIZE);
        if want == 0 {
            return Err(BoundedError::TooLarge);
        }
        let n = resp
            .read_chunk(&mut buf[..want])
            .map_err(|_| BoundedError::Read)?;
        if n == 0 {
            return Ok(out);
        }
        out.extend_from_slice(&buf[..n]);
        if out.len() > limit {
            return Err(BoundedError::TooLarge);
        }
    }
}

fn write_head(
    stream: &mut TcpStream,
    status: u16,
    headers: &[(&str, String)],
) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {} {}\r\n", status, reason_phrase(status));
    for (k, v) in headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str("Connection: close\r\n\r\n");
    stream.write_all(head.as_bytes())
}

fn send_simple(stream: &mut TcpStream, status: u16, body: &[u8]) {
    let _ = write_head(
        stream,
        status,
        &[
            ("Content-Type", "text/plain".into()),
            ("Content-Length", body.len().to_string()),
        ],
    );
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn parse_content_length(resp: &WinHttpResponse) -> Option<usize> {
    resp.header("Content-Length")
        .and_then(|v| v.trim().parse::<usize>().ok())
}

fn write_buffered_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
    resp: &WinHttpResponse,
    strip_off: usize,
) -> std::io::Result<()> {
    let mut hs: Vec<(&str, String)> = vec![
        ("Content-Type", content_type.to_string()),
        ("Content-Length", body.len().to_string()),
    ];
    for h in ["Accept-Ranges", "Content-Range", "Cache-Control"] {
        if strip_off > 0 && h == "Content-Range" {
            continue;
        }
        if let Some(v) = resp.header(h) {
            hs.push((h, v.to_string()));
        }
    }
    write_head(stream, status, &hs)?;
    if !body.is_empty() {
        stream.write_all(body)?;
    }
    stream.flush()
}

enum AttemptError {
    Retry(String),
    Abort,
}

fn sleep_backoff(inner: &Inner, attempt: usize) {
    let base_ms = 250u64 * (1u64 << (attempt.saturating_sub(1).min(3)));
    let jitter = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0) as u64
        % 120)
        + 1;
    let total = base_ms.min(1500) + jitter;
    let mut slept = 0u64;
    while slept < total {
        if inner.stop.load(Ordering::SeqCst) {
            return;
        }
        let step = 25u64.min(total - slept);
        std::thread::sleep(Duration::from_millis(step));
        slept += step;
    }
}

fn serve_head(
    inner: &Inner,
    stream: &mut TcpStream,
    target: &str,
    headers: &[(String, String)],
    inject_token: bool,
    is_master: bool,
    kind: &str,
) {
    match inner.open_upstream(target, "HEAD", headers, inject_token) {
        Ok((resp, final_url)) => {
            let status = resp.status;
            let content_type = resp
                .header("Content-Type")
                .unwrap_or("application/octet-stream")
                .to_string();
            let is_playlist =
                is_master || kind == "p" || is_playlist_hint(&final_url, &content_type);
            let mut out_ct = content_type.clone();
            if is_playlist {
                out_ct = "application/vnd.apple.mpegurl".to_string();
            } else if kind == "s" || kind == "m" {
                let (ct, _) = inspect_segment_chunk(&[], &content_type, false, kind);
                out_ct = ct;
            }
            let mut hs: Vec<(&str, String)> = vec![("Content-Type", out_ct)];
            if !is_playlist {
                if let Some(cl) = resp.header("Content-Length") {
                    hs.push(("Content-Length", cl.to_string()));
                }
            }
            for h in ["Accept-Ranges", "Content-Range", "Cache-Control"] {
                if let Some(v) = resp.header(h) {
                    hs.push((h, v.to_string()));
                }
            }
            if write_head(stream, status, &hs).is_ok() {
                let _ = stream.flush();
            }
        }
        Err(_) => {
            if !inner.stop.load(Ordering::SeqCst) {
                send_simple(stream, 502, b"Upstream fetch failed");
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn serve_get_attempt(
    inner: &Inner,
    stream: &mut TcpStream,
    target: &str,
    headers: &[(String, String)],
    inject_token: bool,
    is_master: bool,
    kind: &str,
    range_hdr: Option<&str>,
    attempt: usize,
) -> Result<(), AttemptError> {
    let (mut resp, final_url) = inner
        .open_upstream(target, "GET", headers, inject_token)
        .map_err(AttemptError::Retry)?;
    let status = resp.status;

    if RETRYABLE_HTTP_CODES.contains(&status) && attempt + 1 < MAX_UPSTREAM_ATTEMPTS {
        return Err(AttemptError::Retry(format!("HTTP {status}")));
    }
    if AUTH_EXPIRED_CODES.contains(&status)
        && inject_token
        && matches!(kind, "p" | "s" | "m" | "k")
    {
        inner.notify_auth_expired(status);
    }

    let content_type = resp
        .header("Content-Type")
        .unwrap_or("application/octet-stream")
        .to_string();
    let expected_cl = parse_content_length(&resp);
    let is_playlist = is_master || kind == "p" || is_playlist_hint(&final_url, &content_type);

    // 1. Playlists (always buffered and rewritten)
    if is_playlist {
        let raw = match read_bounded(&mut resp, MAX_PLAYLIST_BYTES, &[]) {
            Ok(raw) => raw,
            Err(BoundedError::Read) => {
                return Err(AttemptError::Retry("playlist read failed".into()));
            }
            Err(BoundedError::TooLarge) => {
                send_simple(stream, 502, b"Playlist fetch failed");
                return Err(AttemptError::Abort);
            }
        };
        if let Some(expected) = expected_cl {
            if raw.len() < expected {
                return Err(AttemptError::Retry(format!(
                    "short playlist read ({}/{expected})",
                    raw.len()
                )));
            }
        }
        let (body, out_ct, out_status) = if is_extm3u(&raw) {
            let text = String::from_utf8_lossy(strip_bom(&raw));
            let text = if is_master {
                inner.process_master(&text, &final_url)
            } else {
                inner.rewrite(&text, &final_url)
            };
            (
                text.into_bytes(),
                "application/vnd.apple.mpegurl".to_string(),
                if status == 206 { 200 } else { status },
            )
        } else {
            (raw, content_type.clone(), status)
        };
        write_buffered_response(stream, out_status, &out_ct, &body, &resp, 0)
            .map_err(|_| AttemptError::Abort)?;
        return Ok(());
    }

    // 2. Peek the first chunk to catch disguised playlists.
    let mut first = vec![0u8; CHUNK_SIZE];
    let n = resp
        .read_chunk(&mut first)
        .map_err(|e| AttemptError::Retry(e))?;
    first.truncate(n);
    if expected_cl.map(|l| l > 0).unwrap_or(false) && first.is_empty() {
        return Err(AttemptError::Retry("empty response body".into()));
    }

    if is_extm3u(&first) {
        let raw = match read_bounded(&mut resp, MAX_PLAYLIST_BYTES, &first) {
            Ok(raw) => raw,
            Err(BoundedError::Read) => {
                return Err(AttemptError::Retry("disguised playlist read failed".into()));
            }
            Err(BoundedError::TooLarge) => {
                send_simple(stream, 502, b"Playlist fetch failed");
                return Err(AttemptError::Abort);
            }
        };
        if let Some(expected) = expected_cl {
            if raw.len() < expected {
                return Err(AttemptError::Retry(format!(
                    "short disguised playlist read ({}/{expected})",
                    raw.len()
                )));
            }
        }
        let text = String::from_utf8_lossy(strip_bom(&raw));
        let text = if is_master {
            inner.process_master(&text, &final_url)
        } else {
            inner.rewrite(&text, &final_url)
        };
        let body = text.into_bytes();
        write_buffered_response(
            stream,
            if status == 206 { 200 } else { status },
            "application/vnd.apple.mpegurl",
            &body,
            &resp,
            0,
        )
        .map_err(|_| AttemptError::Abort)?;
        return Ok(());
    }

    // 3. Binary media / key / subtitle: buffer up to 6 MiB so mid-body CDN
    // stalls and short reads retry transparently before writing to mpv.
    let allow_strip = match range_hdr {
        None => true,
        Some(h) => h.trim().to_ascii_lowercase().starts_with("bytes=0-"),
    };
    let can_buffer_fully = expected_cl
        .map(|l| l <= MAX_BUFFERED_SEGMENT_BYTES)
        .unwrap_or(true);
    let mut chunks: Vec<u8> = Vec::new();
    if !first.is_empty() {
        chunks.extend_from_slice(&first);
    }
    let mut total = chunks.len();
    let mut finished_body = false;
    if can_buffer_fully {
        let mut buf = vec![0u8; CHUNK_SIZE];
        while !inner.stop.load(Ordering::SeqCst) {
            if total >= MAX_BUFFERED_SEGMENT_BYTES {
                break;
            }
            match resp.read_chunk(&mut buf) {
                Ok(0) => {
                    finished_body = true;
                    break;
                }
                Ok(k) => {
                    chunks.extend_from_slice(&buf[..k]);
                    total += k;
                }
                Err(e) => return Err(AttemptError::Retry(e)),
            }
        }
        if finished_body {
            if let Some(expected) = expected_cl {
                if total < expected {
                    return Err(AttemptError::Retry(format!(
                        "short segment read ({total}/{expected})"
                    )));
                }
            }
            let mut body = chunks;
            let mut out_ct = content_type.clone();
            let mut strip_off = 0usize;
            if kind == "s" || kind == "m" {
                let (ct, off) =
                    inspect_segment_chunk(&body, &content_type, allow_strip, kind);
                out_ct = ct;
                strip_off = off;
                if strip_off > 0 {
                    body = body.get(strip_off..).unwrap_or(&[]).to_vec();
                }
            }
            write_buffered_response(stream, status, &out_ct, &body, &resp, strip_off)
                .map_err(|_| AttemptError::Abort)?;
            return Ok(());
        }
    }

    // 4. Large segment (> 6 MiB): stream remaining chunks straight through.
    let mut prefix = chunks;
    let mut out_ct = content_type.clone();
    let mut strip_off = 0usize;
    if kind == "s" || kind == "m" {
        let (ct, off) = inspect_segment_chunk(&prefix, &content_type, allow_strip, kind);
        out_ct = ct;
        strip_off = off;
        if strip_off > 0 {
            prefix = prefix.get(strip_off..).unwrap_or(&[]).to_vec();
        }
    }
    let mut hs: Vec<(&str, String)> = vec![("Content-Type", out_ct)];
    if let Some(expected) = expected_cl {
        hs.push((
            "Content-Length",
            expected.saturating_sub(strip_off).to_string(),
        ));
    }
    for h in ["Accept-Ranges", "Content-Range", "Cache-Control"] {
        if strip_off > 0 && h == "Content-Range" {
            continue;
        }
        if let Some(v) = resp.header(h) {
            hs.push((h, v.to_string()));
        }
    }
    write_head(stream, status, &hs).map_err(|_| AttemptError::Abort)?;
    if !prefix.is_empty() {
        stream.write_all(&prefix).map_err(|_| AttemptError::Abort)?;
    }
    let mut buf = vec![0u8; CHUNK_SIZE];
    while !inner.stop.load(Ordering::SeqCst) {
        match resp.read_chunk(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                stream
                    .write_all(&buf[..n])
                    .map_err(|_| AttemptError::Abort)?;
            }
            Err(_) => return Err(AttemptError::Abort),
        }
    }
    let _ = stream.flush();
    Ok(())
}

fn serve(inner: &Inner, stream: &mut TcpStream, method: &str, path: &str, query: &str, req: &HashMap<String, String>) {
    if inner.stop.load(Ordering::SeqCst) {
        return;
    }
    let is_master = path == inner.master_path;
    let mut inject_token = true;
    let mut kind = "s".to_string();
    let target: String;
    if is_master {
        target = inner.master_url.clone();
        kind = "p".to_string();
    } else if path == inner.proxy_path {
        let mut u = String::new();
        let mut nt = false;
        for part in query.split('&') {
            if part.is_empty() {
                continue;
            }
            let (k, v) = match part.split_once('=') {
                Some((k, v)) => (k, v),
                None => (part, ""),
            };
            if k == "u" {
                u = percent_decode(v);
            } else if k == "nt" {
                nt = percent_decode(v) == "1";
            }
        }
        if nt {
            inject_token = false;
            kind = "sub".to_string();
        }
        target = u;
    } else if let Some(rest) = path.strip_prefix(&format!("{}/", inner.prefix)) {
        let Some((_route_kind, leaf)) = rest.split_once('/') else {
            send_simple(stream, 404, b"Not found");
            return;
        };
        let rid = leaf.split('.').next().unwrap_or("");
        match inner.resolve_route(rid) {
            Some(entry) => {
                target = entry.url;
                inject_token = entry.inject_token;
                kind = entry.kind;
            }
            None => {
                send_simple(stream, 404, b"Unknown resource");
                return;
            }
        }
    } else {
        send_simple(stream, 404, b"Not found");
        return;
    }
    if target.is_empty() {
        send_simple(stream, 404, b"Missing target");
        return;
    }
    if !is_supported_url(&target) {
        send_simple(stream, 400, b"Unsupported scheme");
        return;
    }
    let send_body = method != "HEAD";
    let mut headers: Vec<(String, String)> = vec![
        ("User-Agent".into(), UA.into()),
        ("Referer".into(), REFERER.into()),
        ("Accept-Encoding".into(), "identity".into()),
    ];
    let likely_playlist = is_master || kind == "p" || is_playlist_hint(&target, "");
    let range_hdr = req.get("range").filter(|r| !r.is_empty()).cloned();
    if let Some(range) = &range_hdr {
        if !likely_playlist {
            headers.push(("Range".into(), range.clone()));
        }
    }
    if !send_body {
        serve_head(inner, stream, &target, &headers, inject_token, is_master, &kind);
        return;
    }

    let mut last_err = String::new();
    for attempt in 0..MAX_UPSTREAM_ATTEMPTS {
        if inner.stop.load(Ordering::SeqCst) {
            return;
        }
        if attempt > 0 {
            sleep_backoff(inner, attempt);
            if inner.stop.load(Ordering::SeqCst) {
                return;
            }
        }
        match serve_get_attempt(
            inner,
            stream,
            &target,
            &headers,
            inject_token,
            is_master,
            &kind,
            range_hdr.as_deref(),
            attempt,
        ) {
            Ok(()) => return,
            Err(AttemptError::Abort) => return,
            Err(AttemptError::Retry(e)) => {
                last_err = e;
            }
        }
    }
    let _ = last_err;
    if !inner.stop.load(Ordering::SeqCst) {
        send_simple(stream, 502, b"Upstream fetch failed");
    }
}

fn handle_connection(inner: Arc<Inner>, stream: TcpStream) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let method = parts[0].to_string();
    let target = parts[1].to_string();
    let mut req_headers: HashMap<String, String> = HashMap::new();
    let mut count = 0;
    loop {
        line.clear();
        let n = match reader.read_line(&mut line) {
            Ok(n) => n,
            Err(_) => return,
        };
        if n == 0 {
            break;
        }
        let t = line.trim_end_matches(['\r', '\n']);
        if t.is_empty() {
            break;
        }
        if let Some((k, v)) = t.split_once(':') {
            req_headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
        count += 1;
        if count > 128 {
            break;
        }
    }
    let mut stream = stream;
    if method != "GET" && method != "HEAD" {
        send_simple(&mut stream, 405, b"Method not allowed");
        graceful_close(&mut stream);
        return;
    }
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target.as_str(), ""),
    };
    serve(&inner, &mut stream, &method, path, query, &req_headers);
    graceful_close(&mut stream);
}

struct ClientGuard(Arc<Inner>);

impl Drop for ClientGuard {
    fn drop(&mut self) {
        self.0.active_clients.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Send FIN before closing so Windows does not turn the close into an RST
/// while the client is still draining the response body.
fn graceful_close(stream: &mut TcpStream) {
    let _ = stream.shutdown(Shutdown::Write);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    let mut buf = [0u8; 128];
    let _ = stream.read(&mut buf);
}

// ---------------------------------------------------------------------------
// Feeder
// ---------------------------------------------------------------------------

pub struct Feeder {
    inner: Arc<Inner>,
    accept: Mutex<Option<JoinHandle<()>>>,
}

impl Feeder {
    pub fn new(
        master_url: impl Into<String>,
        on_qualities: Option<Box<dyn Fn(Vec<u32>, u32) + Send + Sync>>,
        preferred_quality: u32,
    ) -> Self {
        let master_url = master_url.into();
        let token = match master_url.find('?') {
            Some(i) => {
                let q = &master_url[i + 1..];
                let q = q.split('#').next().unwrap_or("");
                extract_raw_param(q, "t")
            }
            None => String::new(),
        };
        let master_host = parse_url(&master_url).map(|p| p.host).unwrap_or_default();
        let mut origins = HashSet::new();
        if !master_host.is_empty() {
            origins.insert(master_host.to_ascii_lowercase());
        }
        let session = gen_session_token();
        let prefix = format!("/g{session}");
        let direct = is_loopback_host(&master_host);
        let http = WinHttpSession::new(UA, direct, true, true);
        let inner = Arc::new(Inner {
            master_url,
            token,
            stream_origins: Mutex::new(origins),
            master_path: format!("{prefix}/master.m3u8"),
            proxy_path: format!("{prefix}/f"),
            prefix,
            routes: Mutex::new(RouteTable {
                routes: HashMap::new(),
                rev: HashMap::new(),
                next_id: 0,
            }),
            on_qualities,
            on_auth_expired: Mutex::new(None),
            auth_expired_reported: AtomicBool::new(false),
            state: Mutex::new(FeedState {
                preferred: preferred_quality,
                qualities: Vec::new(),
                quality: 0,
                reported: false,
            }),
            http,
            port: AtomicU16::new(0),
            active_clients: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
        });
        Self {
            inner,
            accept: Mutex::new(None),
        }
    }

    pub fn start(&self) -> std::io::Result<u16> {
        {
            let guard = self.accept.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(h) = guard.as_ref() {
                if !h.is_finished() {
                    return Ok(self.inner.port.load(Ordering::SeqCst));
                }
            }
        }
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        self.inner.port.store(port, Ordering::SeqCst);
        self.inner.stop.store(false, Ordering::SeqCst);
        let inner = Arc::clone(&self.inner);
        let handle = std::thread::Builder::new()
            .name("idlix-feeder-accept".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                loop {
                    if inner.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if inner.active_clients.try_update(
                                Ordering::SeqCst,
                                Ordering::SeqCst,
                                |active| (active < MAX_ACTIVE_CLIENTS).then_some(active + 1),
                            ).is_err() {
                                let mut stream = stream;
                                let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                                send_simple(&mut stream, 503, b"Feeder busy");
                                continue;
                            }
                            let conn_inner = Arc::clone(&inner);
                            let spawned = std::thread::Builder::new()
                                .name("idlix-feeder-conn".into())
                                .stack_size(128 * 1024)
                                .spawn(move || {
                                    let _guard = ClientGuard(conn_inner.clone());
                                    handle_connection(conn_inner, stream);
                                });
                            if spawned.is_err() {
                                inner.active_clients.fetch_sub(1, Ordering::SeqCst);
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Err(_) => {
                            if inner.stop.load(Ordering::SeqCst) {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(10));
                        }
                    }
                }
            })?;
        let mut guard = self.accept.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = guard.take() {
            let _ = old.join();
        }
        *guard = Some(handle);
        Ok(port)
    }

    pub fn stop(&self) {
        self.inner.stop.store(true, Ordering::SeqCst);
        // Wake the non-blocking accept loop promptly.
        let port = self.inner.port.load(Ordering::SeqCst);
        if port != 0 {
            let _ = TcpStream::connect_timeout(
                &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
                Duration::from_millis(100),
            );
        }
        let handle = self
            .accept
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(h) = handle {
            if h.thread().id() != std::thread::current().id() {
                let _ = h.join();
            }
        }
    }

    pub fn is_running(&self) -> bool {
        self.accept
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|h| !h.is_finished())
            .unwrap_or(false)
    }

    pub fn url(&self) -> String {
        format!(
            "http://127.0.0.1:{}{}",
            self.inner.port.load(Ordering::SeqCst),
            self.inner.master_path
        )
    }

    pub fn prefix(&self) -> &str {
        &self.inner.prefix
    }

    pub fn token(&self) -> &str {
        &self.inner.token
    }

    /// Local feeder URL for an absolute URL. External subtitles pass
    /// `inject_token=false` so the stream token never leaks to third parties.
    pub fn proxy_url(&self, absolute_url: &str, inject_token: bool) -> String {
        let low_path = parse_url(absolute_url)
            .map(|p| p.path.to_ascii_lowercase())
            .unwrap_or_else(|_| absolute_url.to_ascii_lowercase());
        let low_path = low_path.split('?').next().unwrap_or("");
        let mut ext = ".vtt";
        for candidate in [".vtt", ".srt", ".ass", ".ssa", ".sub"] {
            if low_path.ends_with(candidate) {
                ext = candidate;
                break;
            }
        }
        self.inner.local(absolute_url, inject_token, "sub", ext)
    }

    /// Register a callback invoked once when upstream returns 401/403 for an
    /// authenticated stream playlist/segment.
    pub fn set_on_auth_expired(&self, cb: Box<dyn Fn(u16) + Send + Sync>) {
        *self
            .inner
            .on_auth_expired
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(cb);
    }

    pub fn set_quality(&self, height: u32) {
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.quality = height;
    }

    pub fn qualities(&self) -> Vec<u32> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .qualities
            .clone()
    }

    pub fn available_qualities(&self) -> Vec<u32> {
        self.qualities()
    }

    pub fn active_quality(&self) -> u32 {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .quality
    }

    pub fn stream_origins(&self) -> HashSet<String> {
        self.inner
            .stream_origins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl Drop for Feeder {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::sync::atomic::AtomicBool;

    const MASTER: &str = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"English\",URI=\"audio/en.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=854x480\nv480/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=6500000,RESOLUTION=1920x1080\nv1080/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2800000,RESOLUTION=1280x544\nv720/index.m3u8\n";

    const MEDIA: &str = "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n#EXTINF:6.0,\nseg0.ts\n#EXTINF:6.0,\n../shared/seg1.ts\n\n#EXT-X-ENDLIST\n";

    fn local_path(url: &str) -> String {
        let rest = url.strip_prefix("http://127.0.0.1:").unwrap_or(url);
        match rest.find('/') {
            Some(i) => rest[i..].to_string(),
            None => "/".to_string(),
        }
    }

    fn parse_response(raw: &[u8]) -> (u16, HashMap<String, String>, Vec<u8>) {
        let idx = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("response has header terminator");
        let head = String::from_utf8_lossy(&raw[..idx]);
        let body = raw[idx + 4..].to_vec();
        let mut lines = head.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let mut headers = HashMap::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        (status, headers, body)
    }

    fn client_request(
        port: u16,
        method: &str,
        target: &str,
        extra: &[(&str, &str)],
    ) -> (u16, HashMap<String, String>, Vec<u8>) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect feeder");
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let mut req = format!(
            "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n"
        );
        for (k, v) in extra {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        let mut raw = Vec::new();
        if let Err(e) = stream.read_to_end(&mut raw) {
            panic!("read {method} {target} failed: {e} (got {} bytes)", raw.len());
        }
        parse_response(&raw)
    }

    fn mock_binary() -> Vec<u8> {
        (0..120_000u32).map(|i| (i % 251) as u8).collect()
    }

    fn ts_payload(packets: usize) -> Vec<u8> {
        let mut out = vec![0u8; packets * 188];
        for p in 0..packets {
            out[p * 188] = 0x47;
            for i in 1..188 {
                out[p * 188 + i] = ((p * 31 + i) % 251) as u8;
            }
        }
        out
    }

    fn png_prefix() -> Vec<u8> {
        b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x01\x00\x00\x00\x01\x00".to_vec()
    }

    fn jpeg_prefix() -> Vec<u8> {
        b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00".to_vec()
    }

    fn webp_prefix() -> Vec<u8> {
        b"RIFF\x24\x00\x00\x00WEBPVP8 \x18\x00\x00\x00".to_vec()
    }

    fn fmp4_payload() -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&[0, 0, 0, 24]);
        out.extend_from_slice(b"ftypisom\x00\x00\x02\x00isomiso2");
        out.extend_from_slice(&[0, 0, 0, 16]);
        out.extend_from_slice(b"moof");
        out.extend_from_slice(&[0u8; 12]);
        out
    }

    fn route_targets(f: &Feeder) -> Vec<String> {
        f.inner
            .routes
            .lock()
            .unwrap()
            .routes
            .values()
            .map(|e| e.url.clone())
            .collect()
    }

    fn route_entries(f: &Feeder) -> Vec<(String, bool, String)> {
        f.inner
            .routes
            .lock()
            .unwrap()
            .routes
            .values()
            .map(|e| (e.url.clone(), e.inject_token, e.kind.clone()))
            .collect()
    }

    #[derive(Clone, Debug)]
    struct Recorded {
        path: String,
        query: String,
        headers: HashMap<String, String>,
    }

    struct MockUpstream {
        port: u16,
        requests: Arc<Mutex<Vec<Recorded>>>,
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl Drop for MockUpstream {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    impl MockUpstream {
        fn find_last(&self, path: &str) -> Option<Recorded> {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find(|r| r.path == path)
                .cloned()
        }
    }

    fn mock_handle(mut stream: TcpStream, requests: &Mutex<Vec<Recorded>>) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match stream.read(&mut buf) {
                Ok(0) => return,
                Ok(n) => {
                    raw.extend_from_slice(&buf[..n]);
                    if raw.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                Err(_) => return,
            }
        }
        let text = String::from_utf8_lossy(&raw);
        let mut lines = text.split("\r\n");
        let first = lines.next().unwrap_or("");
        let mut parts = first.split_whitespace();
        let _method = parts.next().unwrap_or("");
        let target = parts.next().unwrap_or("/").to_string();
        let mut headers = HashMap::new();
        for line in lines {
            if line.is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        let (path, query) = match target.split_once('?') {
            Some((p, q)) => (p.to_string(), q.to_string()),
            None => (target.clone(), String::new()),
        };
        requests.lock().unwrap().push(Recorded {
            path: path.clone(),
            query,
            headers: headers.clone(),
        });

        let seg_body = mock_binary();
        let ts = ts_payload(4);
        let mut png_ts = png_prefix();
        png_ts.extend_from_slice(&ts);
        let mut jpg_ts = jpeg_prefix();
        jpg_ts.extend_from_slice(&ts);
        let mut png_mp4 = png_prefix();
        png_mp4.extend_from_slice(&fmp4_payload());
        let mut webp_fmp4 = webp_prefix();
        webp_fmp4.extend_from_slice(&fmp4_payload());
        let seen = requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.path == path)
            .count();
        let has_range = headers.contains_key("range");
        let (status, ctype, extra_headers, body): (u16, &str, Vec<(String, String)>, Vec<u8>) =
            match path.as_str() {
                "/redirect" => (
                    302,
                    "text/plain",
                    vec![("Location".into(), "/master.m3u8".into())],
                    Vec::new(),
                ),
                "/master.m3u8" => (
                    200,
                    "application/vnd.apple.mpegurl",
                    vec![],
                    MASTER.as_bytes().to_vec(),
                ),
                "/audio/en.m3u8" => (
                    200,
                    "application/vnd.apple.mpegurl",
                    vec![],
                    b"#EXTM3U\n#EXTINF:6.0,\naseg.ts\n#EXT-X-ENDLIST\n".to_vec(),
                ),
                "/v480/index.m3u8" | "/v720/index.m3u8" | "/v1080/index.m3u8" => (
                    200,
                    "application/vnd.apple.mpegurl",
                    vec![],
                    MEDIA.as_bytes().to_vec(),
                ),
                "/v480/seg0.ts" | "/v720/seg0.ts" | "/v1080/seg0.ts" | "/v720/key.bin" => {
                    let mut hs = vec![("Accept-Ranges".to_string(), "bytes".to_string())];
                    let status = if has_range {
                        hs.push((
                            "Content-Range".to_string(),
                            format!("bytes 0-{}/{}", seg_body.len() - 1, seg_body.len()),
                        ));
                        206
                    } else {
                        200
                    };
                    (status, "video/mp2t", hs, seg_body.clone())
                }
                "/subs/x.vtt" => (200, "text/vtt", vec![], b"WEBVTT\n\nhello\n".to_vec()),
                "/disguised.webp" => (200, "image/webp", vec![], png_ts.clone()),
                "/disguised.jpg" => (200, "image/jpeg", vec![], jpg_ts.clone()),
                "/disguised.png" => (200, "image/png", vec![], png_mp4.clone()),
                "/disguised.fmp4.webp" => (200, "image/webp", vec![], webp_fmp4.clone()),
                "/decoy.ts" => (200, "image/webp", vec![], ts.clone()),
                "/flaky.ts" => {
                    if seen <= 2 {
                        (503, "text/plain", vec![], b"busy".to_vec())
                    } else {
                        (200, "video/mp2t", vec![], ts.clone())
                    }
                }
                "/auth403.ts" => (403, "text/plain", vec![], b"expired".to_vec()),
                "/disguised_playlist.json" => {
                    let mut b = b"\xef\xbb\xbf".to_vec();
                    b.extend_from_slice(
                        b"#EXTM3U\n#EXTINF:6.0,\nseg0.ts?x=1\n#EXT-X-ENDLIST\n",
                    );
                    (200, "application/json", vec![], b)
                }
                _ => (404, "text/plain", vec![], b"mock 404".to_vec()),
            };
        let mut out = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
            status,
            reason_phrase(status),
            ctype,
            body.len()
        );
        for (k, v) in extra_headers {
            out.push_str(&format!("{k}: {v}\r\n"));
        }
        out.push_str("\r\n");
        let _ = stream.write_all(out.as_bytes());
        let _ = stream.write_all(&body);
        let _ = stream.flush();
    }

    fn start_mock() -> MockUpstream {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let reqs = Arc::clone(&requests);
        let st = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !st.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        mock_handle(stream, &reqs);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        MockUpstream {
            port,
            requests,
            stop,
            handle: Some(handle),
        }
    }

    #[test]
    fn pure_helpers() {
        assert_eq!(normalize_quality_height(1920, 1080, 0), 1080);
        assert_eq!(normalize_quality_height(1280, 720, 0), 720);
        assert_eq!(normalize_quality_height(1280, 544, 0), 720);
        assert_eq!(normalize_quality_height(640, 272, 0), 360);
        assert_eq!(normalize_quality_height(854, 480, 0), 480);
        assert_eq!(normalize_quality_height(3840, 2160, 0), 2160);
        assert_eq!(normalize_quality_height(0, 0, 5_000_000), 1080);
        assert_eq!(normalize_quality_height(0, 0, 1_800_000), 720);
        assert_eq!(normalize_quality_height(0, 0, 900_000), 480);
        assert_eq!(normalize_quality_height(0, 0, 1000), 360);
        assert_eq!(normalize_quality_height(0, 0, 0), 0);
        assert_eq!(normalize_quality_height(1920, 0, 0), 1080);

        assert_eq!(extract_raw_param("a=1&t=xyz&pm=browser", "t"), "xyz");
        assert_eq!(extract_raw_param("a=1&t=", "t"), "");
        assert_eq!(extract_raw_param("", "t"), "");
        assert_eq!(append_token_params("https://cdn/x.m3u8", "abc"), "https://cdn/x.m3u8?t=abc&pm=browser");
        assert_eq!(
            append_token_params("https://cdn/x.m3u8?token=1", "abc"),
            "https://cdn/x.m3u8?token=1&t=abc&pm=browser"
        );
        assert_eq!(
            append_token_params("https://cdn/x.m3u8?t=old", "abc"),
            "https://cdn/x.m3u8?t=old"
        );
        assert_eq!(append_token_params("https://cdn/x.m3u8", ""), "https://cdn/x.m3u8");

        let base = "https://cdn.example/a/b/master.m3u8?token=1";
        assert_eq!(urljoin(base, "seg.ts"), "https://cdn.example/a/b/seg.ts");
        assert_eq!(urljoin(base, "../up.ts"), "https://cdn.example/a/up.ts");
        assert_eq!(urljoin(base, "../../x.ts"), "https://cdn.example/x.ts");
        assert_eq!(urljoin(base, "/root/x.ts"), "https://cdn.example/root/x.ts");
        assert_eq!(urljoin(base, "//other.example/x.ts"), "https://other.example/x.ts");
        assert_eq!(urljoin(base, "http://abs.example/y.ts"), "http://abs.example/y.ts");
        assert_eq!(urljoin(base, "?foo=1"), "https://cdn.example/a/b/master.m3u8?foo=1");
        assert_eq!(urljoin(base, "seg.ts?x=1"), "https://cdn.example/a/b/seg.ts?x=1");
        assert_eq!(urljoin(base, ""), base);
        assert_eq!(urljoin(base, "./sub/../s.ts"), "https://cdn.example/a/b/s.ts");
        assert_eq!(urljoin("http://h/p", "//o/q"), "http://o/q");

        assert!(is_playlist_hint("https://x/a/index.m3u8?x=1", ""));
        assert!(is_playlist_hint("https://x/a/seg.ts", "application/vnd.apple.mpegurl"));
        assert!(is_playlist_hint("https://x/a/seg.ts", "application/x-mpegURL"));
        assert!(is_playlist_hint("https://x/a/file.M3U", "video/mp2t"));
        assert!(!is_playlist_hint("https://x/a/seg.ts", "video/mp2t"));

        // BOM-prefixed and whitespace-prefixed playlists
        assert!(is_extm3u(b"\xef\xbb\xbf#EXTM3U\n#EXTINF:1,\n"));
        assert!(is_extm3u(b"\n  #EXTM3U\n"));
        assert!(!is_extm3u(b"<html>nope</html>"));

        // MPEG-TS sync detection: aligned, ID3-prefixed, PNG/JPEG/WEBP camouflage
        let ts = ts_payload(4);
        assert_eq!(find_mpegts_sync_offset(&ts), Some(0));
        assert_eq!(find_mpegts_sync_offset(b"ID3\x04\x00\x00\x00\x00\x00\x00rest"), Some(0));
        for prefix in [png_prefix(), jpeg_prefix(), webp_prefix()] {
            let mut data = prefix.clone();
            data.extend_from_slice(&ts);
            assert_eq!(find_mpegts_sync_offset(&data), Some(prefix.len()));
        }
        assert_eq!(find_mpegts_sync_offset(&mock_binary()), None);
        let mut two_packets = vec![0u8; 200];
        two_packets[0] = 0x47;
        two_packets[188] = 0x47;
        assert_eq!(find_mpegts_sync_offset(&two_packets), Some(0));
        assert_eq!(find_mpegts_sync_offset(&vec![0u8; 100]), None);

        // fMP4 box detection at offset 0 and after image camouflage
        let mp4 = fmp4_payload();
        assert_eq!(find_fmp4_box_offset(&mp4), Some(0));
        for prefix in [png_prefix(), jpeg_prefix(), webp_prefix()] {
            let mut data = prefix.clone();
            data.extend_from_slice(&mp4);
            assert_eq!(find_fmp4_box_offset(&data), Some(prefix.len()));
        }
        assert_eq!(find_fmp4_box_offset(&vec![0u8; 64]), None);

        // Segment content-type normalization and camouflage stripping
        let png = png_prefix();
        let mut png_ts = png.clone();
        png_ts.extend_from_slice(&ts);
        let (ct, off) = inspect_segment_chunk(&png_ts, "image/webp", true, "s");
        assert_eq!(ct, "video/mp2t");
        assert_eq!(off, png.len());
        // Range request (allow_strip=false) must never strip bytes
        let (ct, off) = inspect_segment_chunk(&png_ts, "image/webp", false, "s");
        assert_eq!(ct, "video/mp2t");
        assert_eq!(off, 0);
        // Decoy content type with clean TS payload
        let (ct, off) = inspect_segment_chunk(&ts, "image/webp", true, "s");
        assert_eq!(ct, "video/mp2t");
        assert_eq!(off, 0);
        // Disguised fMP4 segment
        let mut png_mp4 = png.clone();
        png_mp4.extend_from_slice(&mp4);
        let (ct, off) = inspect_segment_chunk(&png_mp4, "image/jpeg", true, "s");
        assert_eq!(ct, "video/mp4");
        assert_eq!(off, png.len());
        // EXT-X-MAP init segment is always video/mp4
        let (ct, off) = inspect_segment_chunk(&png_mp4, "image/jpeg", true, "m");
        assert_eq!(ct, "video/mp4");
        assert_eq!(off, png.len());
        let (ct, off) = inspect_segment_chunk(&ts, "image/png", true, "m");
        assert_eq!(ct, "video/mp4");
        assert_eq!(off, 0);
        // Real media content-type is preserved
        let (ct, off) = inspect_segment_chunk(&mock_binary(), "video/mp4", true, "s");
        assert_eq!(ct, "video/mp4");
        assert_eq!(off, 0);
    }

    #[test]
    fn master_selection_and_rewrites() {
        let events: Arc<Mutex<Vec<(Vec<u32>, u32)>>> = Arc::new(Mutex::new(Vec::new()));
        let ev = Arc::clone(&events);
        let f = Feeder::new(
            "https://cdn.example/hls/master.m3u8?t=abc",
            Some(Box::new(move |qs, active| ev.lock().unwrap().push((qs, active)))),
            0,
        );
        assert_eq!(f.token(), "abc");
        let base = "https://cdn.example/hls/master.m3u8?t=abc";
        let out = f.inner.process_master(MASTER, base);
        assert_eq!(out.matches("#EXT-X-STREAM-INF:").count(), 1);
        assert!(out.contains("RESOLUTION=1920x1080"));
        assert!(!out.contains("1280x544"));
        assert!(!out.contains("854x480"));
        assert!(out.contains("#EXT-X-MEDIA:TYPE=AUDIO"));
        assert!(out.contains("URI=\"http://127.0.0.1:0/g"));
        assert!(out.contains(".m3u8\""));
        assert!(out.matches(".m3u8").count() >= 2);
        assert!(out.contains("#EXT-X-VERSION:3"));
        assert!(!out.contains("&nt=1"));
        let targets = route_targets(&f);
        assert!(targets.contains(&"https://cdn.example/hls/v1080/index.m3u8".to_string()));
        assert!(targets.contains(&"https://cdn.example/hls/audio/en.m3u8".to_string()));
        assert_eq!(f.qualities(), vec![480, 720, 1080]);
        assert_eq!(f.active_quality(), 1080);
        assert_eq!(*events.lock().unwrap(), vec![(vec![480, 720, 1080], 1080)]);
        assert!(f.stream_origins().contains("cdn.example"));

        // second pass reports qualities only once
        let _ = f.inner.process_master(MASTER, base);
        assert_eq!(events.lock().unwrap().len(), 1);

        f.set_quality(0);
        let pref_events: Arc<Mutex<Vec<(Vec<u32>, u32)>>> = Arc::new(Mutex::new(Vec::new()));
        let pe = Arc::clone(&pref_events);
        let f720 = Feeder::new(
            "https://cdn.example/hls/master.m3u8?t=abc",
            Some(Box::new(move |qs, a| pe.lock().unwrap().push((qs, a)))),
            720,
        );
        let out720 = f720.inner.process_master(MASTER, base);
        assert_eq!(out720.matches("#EXT-X-STREAM-INF:").count(), 1);
        assert!(out720.contains("RESOLUTION=1280x544"));
        assert!(out720.contains("/p/"));
        assert!(!out720.contains("1920x1080"));
        assert!(route_targets(&f720).contains(&"https://cdn.example/hls/v720/index.m3u8".to_string()));
        assert_eq!(f720.active_quality(), 720);
        assert_eq!(*pref_events.lock().unwrap(), vec![(vec![480, 720, 1080], 720)]);

        // switching to an exact tier
        f720.set_quality(480);
        assert_eq!(f720.active_quality(), 480);
        let out480 = f720.inner.process_master(MASTER, base);
        assert!(out480.contains("RESOLUTION=854x480"));
        assert_eq!(out480.matches("#EXT-X-STREAM-INF:").count(), 1);
        assert_eq!(pref_events.lock().unwrap().len(), 1);

        // unavailable tier falls back to nearest (1080 for 1440)
        f720.set_quality(1440);
        let out1440 = f720.inner.process_master(MASTER, base);
        assert!(out1440.contains("RESOLUTION=1920x1080"));
        assert_eq!(out1440.matches("#EXT-X-STREAM-INF:").count(), 1);

        // same quality tier twice picks highest bandwidth
        let dup = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000,RESOLUTION=1280x720\nlo.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=9000,RESOLUTION=1280x720\nhi.m3u8\n";
        let fdup = Feeder::new("https://cdn.example/m.m3u8", None, 0);
        fdup.set_quality(720);
        let out_dup = fdup.inner.process_master(dup, "https://cdn.example/m.m3u8");
        assert!(route_targets(&fdup).contains(&"https://cdn.example/hi.m3u8".to_string()));
        assert!(!route_targets(&fdup).contains(&"https://cdn.example/lo.m3u8".to_string()));
        assert_eq!(out_dup.matches("http://127.0.0.1:0/g").count(), 1);

        // preferred larger than any tier -> highest
        let f4k = Feeder::new("https://cdn.example/m.m3u8", None, 2160);
        let out4k = f4k.inner.process_master(MASTER, base);
        assert!(out4k.contains("RESOLUTION=1920x1080"));

        // media playlist rewrite: URI attributes + relative segments + blank line
        let fmedia = Feeder::new("https://cdn.example/hls/v720/index.m3u8?t=abc", None, 0);
        let media = fmedia.inner.rewrite(
            MEDIA,
            "https://cdn.example/hls/v720/index.m3u8?t=abc",
        );
        assert!(media.contains("URI=\"http://127.0.0.1:0/g"));
        assert!(media.contains(".key\""));
        assert!(media.contains(".ts\n"));
        assert!(media.contains("\n\n#EXT-X-ENDLIST"));
        assert!(media.contains("#EXT-X-KEY:METHOD=AES-128,URI=\""));
        assert!(media.contains("#EXT-X-TARGETDURATION:6"));
        assert!(!media.contains("&nt=1"));
        let targets = route_targets(&fmedia);
        assert!(targets.contains(&"https://cdn.example/hls/v720/key.bin".to_string()));
        assert!(targets.contains(&"https://cdn.example/hls/v720/seg0.ts".to_string()));
        assert!(targets.contains(&"https://cdn.example/hls/shared/seg1.ts".to_string()));
        let entries = route_entries(&fmedia);
        assert!(entries.contains(&(
            "https://cdn.example/hls/v720/key.bin".to_string(),
            true,
            "k".to_string()
        )));
        assert!(entries.contains(&(
            "https://cdn.example/hls/v720/seg0.ts".to_string(),
            true,
            "s".to_string()
        )));

        // process_master treats entries as playlist URIs and reports no qualities
        let out_media = fmedia.inner.process_master(MEDIA, "https://cdn.example/hls/v720/index.m3u8?t=abc");
        assert!(out_media.contains(".m3u8"));
        assert!(fmedia.qualities().is_empty());

        // absolute URI attribute in EXT-X-KEY is rewritten + origin recorded
        let ext_key = "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"https://keys.example/k.bin\"\n#EXTINF:4,\ns.ts\n#EXT-X-ENDLIST\n";
        let out_ext = fmedia.inner.rewrite(ext_key, "https://cdn.example/v/index.m3u8");
        assert!(out_ext.contains(".key\""));
        assert!(route_targets(&fmedia).contains(&"https://keys.example/k.bin".to_string()));
        assert!(fmedia.stream_origins().contains("keys.example"));
    }

    #[test]
    fn live_loopback_feeder_and_mock_upstream() {
        let mock = start_mock();
        let events: Arc<Mutex<Vec<(Vec<u32>, u32)>>> = Arc::new(Mutex::new(Vec::new()));
        let ev = Arc::clone(&events);
        let feeder = Feeder::new(
            format!("http://127.0.0.1:{}/master.m3u8?t=tok123", mock.port),
            Some(Box::new(move |qs, active| ev.lock().unwrap().push((qs, active)))),
            720,
        );
        let port = feeder.start().expect("feeder starts");
        assert!(port > 0);
        assert_eq!(feeder.start().unwrap(), port);
        assert!(feeder.is_running());
        let local_master = feeder.url();
        assert!(local_master.starts_with(&format!("http://127.0.0.1:{port}/g")));
        assert!(local_master.ends_with("/master.m3u8"));
        assert_eq!(feeder.token(), "tok123");

        // 1. master playlist: single rendition chosen at preferred 720, URIs rewritten
        let (status, headers, body) =
            client_request(port, "GET", &local_path(&local_master), &[]);
        assert_eq!(status, 200);
        assert_eq!(
            headers.get("content-type").map(String::as_str),
            Some("application/vnd.apple.mpegurl")
        );
        let text = String::from_utf8(body).unwrap();
        assert_eq!(text.matches("#EXT-X-STREAM-INF:").count(), 1);
        assert!(text.contains("RESOLUTION=1280x544"));
        assert!(!text.contains("1920x1080"));
        assert!(!text.contains("854x480"));
        assert!(text.contains("#EXT-X-MEDIA:TYPE=AUDIO"));
        assert!(text.contains("/p/"));
        assert!(!text.contains("&nt=1"));
        assert!(route_targets(&feeder).contains(&format!("http://127.0.0.1:{}/audio/en.m3u8", mock.port)));
        assert_eq!(*events.lock().unwrap(), vec![(vec![480, 720, 1080], 720)]);
        assert_eq!(feeder.qualities(), vec![480, 720, 1080]);
        assert_eq!(feeder.available_qualities(), vec![480, 720, 1080]);
        assert_eq!(feeder.active_quality(), 720);
        let first_req = mock.find_last("/master.m3u8").unwrap();
        assert_eq!(first_req.query, "t=tok123"); // existing t param is not duplicated

        // 2. fetch the rewritten variant -> media playlist gets token + rewritten segments
        let variant_url = text
            .lines()
            .skip_while(|l| !l.starts_with("#EXT-X-STREAM-INF:"))
            .nth(1)
            .unwrap()
            .trim()
            .to_string();
        assert!(variant_url.starts_with(&format!("http://127.0.0.1:{port}/g")));
        assert!(variant_url.contains("/p/"));
        assert!(variant_url.ends_with(".m3u8"));
        assert!(!variant_url.contains("?u="));
        let (status, _, body) = client_request(port, "GET", &local_path(&variant_url), &[]);
        assert_eq!(status, 200);
        let media = String::from_utf8(body).unwrap();
        let req720 = mock.find_last("/v720/index.m3u8").unwrap();
        assert_eq!(req720.query, "t=tok123&pm=browser");
        assert_eq!(
            req720.headers.get("referer").map(String::as_str),
            Some("https://z4.idlixku.com/")
        );
        assert!(req720.headers.get("user-agent").unwrap().contains("Windows NT 10.0"));
        assert!(media.contains("#EXT-X-KEY:METHOD=AES-128,URI=\"http://127.0.0.1:"));
        let seg_local = media
            .lines()
            .find(|l| l.starts_with("http://127.0.0.1:"))
            .expect("segment line rewritten")
            .to_string();
        let key_local = {
            let idx = media.find("URI=\"").unwrap() + 5;
            let rest = &media[idx..];
            let end = rest.find('"').unwrap();
            rest[..end].to_string()
        };
        assert!(key_local.contains("/k/"));
        assert!(key_local.ends_with(".key"));
        let (kst, _, kbody) = client_request(port, "GET", &local_path(&key_local), &[]);
        assert_eq!(kst, 200);
        assert_eq!(kbody, mock_binary());
        assert_eq!(mock.find_last("/v720/key.bin").unwrap().query, "t=tok123&pm=browser");

        // 3. binary segment streams through untouched, no Range unless requested
        let bin = mock_binary();
        let (status, headers, body) = client_request(port, "GET", &local_path(&seg_local), &[]);
        assert_eq!(status, 200);
        assert_eq!(body, bin);
        assert_eq!(headers.get("content-type").map(String::as_str), Some("video/mp2t"));
        assert_eq!(headers.get("accept-ranges").map(String::as_str), Some("bytes"));
        let seg_req = mock.find_last("/v720/seg0.ts").unwrap();
        assert_eq!(seg_req.query, "t=tok123&pm=browser");
        assert!(!seg_req.headers.contains_key("range"));

        // 4. Range header forwarded for media, 206 + headers/body preserved
        let (status, headers, body) =
            client_request(port, "GET", &local_path(&seg_local), &[("Range", "bytes=0-99")]);
        assert_eq!(status, 206);
        assert_eq!(body, bin);
        let expect_cr = format!("bytes 0-{}/{}", bin.len() - 1, bin.len());
        assert_eq!(headers.get("content-range").map(String::as_str), Some(expect_cr.as_str()));
        let seg_req = mock.find_last("/v720/seg0.ts").unwrap();
        assert_eq!(seg_req.headers.get("range").map(String::as_str), Some("bytes=0-99"));

        // 5. inject_token=false proxy URL never forwards the token
        let no_tok = feeder.proxy_url(
            &format!("http://127.0.0.1:{}/v720/seg0.ts", mock.port),
            false,
        );
        assert!(no_tok.starts_with(&format!("http://127.0.0.1:{port}/g")));
        assert!(no_tok.contains("/sub/"));
        assert!(!no_tok.contains("t="));
        let (status, _, body) = client_request(port, "GET", &local_path(&no_tok), &[]);
        assert_eq!(status, 200);
        assert_eq!(body, bin);
        let seg_req = mock.find_last("/v720/seg0.ts").unwrap();
        assert_eq!(seg_req.query, "");
        // external subtitle URL keeps token off and clean subtitle extension
        let sub_url = format!("http://127.0.0.1:{}/subs/x.vtt", mock.port);
        let sub = feeder.proxy_url(&sub_url, false);
        assert!(sub.starts_with("http://127.0.0.1:"));
        assert!(sub.contains("/sub/"));
        assert!(sub.ends_with(".vtt"));
        let (status, headers, body) = client_request(port, "GET", &local_path(&sub), &[]);
        assert_eq!(status, 200);
        assert_eq!(headers.get("content-type").map(String::as_str), Some("text/vtt"));
        assert_eq!(body, b"WEBVTT\n\nhello\n");
        assert_eq!(mock.find_last("/subs/x.vtt").unwrap().query, "");
        // same URL with token injection gets its own route
        let sub_tok = feeder.proxy_url(&sub_url, true);
        assert_ne!(sub, sub_tok);
        let (status, _, _) = client_request(port, "GET", &local_path(&sub_tok), &[]);
        assert_eq!(status, 200);
        assert_eq!(
            mock.find_last("/subs/x.vtt").unwrap().query,
            "t=tok123&pm=browser"
        );

        // 6. HEAD forwards headers without a body
        let (status, headers, body) = client_request(port, "HEAD", &local_path(&no_tok), &[]);
        assert_eq!(status, 200);
        assert_eq!(
            headers.get("content-length").and_then(|v| v.parse::<usize>().ok()),
            Some(bin.len())
        );
        assert!(body.is_empty());

        // 7. error routes
        let (status, _, body) = client_request(port, "GET", "/nope", &[]);
        assert_eq!(status, 404);
        assert_eq!(body, b"Not found");
        let (status, _, body) =
            client_request(port, "GET", &format!("{}/f", feeder.prefix()), &[]);
        assert_eq!(status, 404);
        assert_eq!(body, b"Missing target");
        let bad = feeder.proxy_url("ftp://example.com/x.ts", true);
        let (status, _, body) = client_request(port, "GET", &local_path(&bad), &[]);
        assert_eq!(status, 400);
        assert_eq!(body, b"Unsupported scheme");
        let (status, _, _) = client_request(port, "POST", "/", &[]);
        assert_eq!(status, 405);

        // 8. switching quality changes the single rendition, no second callback
        feeder.set_quality(1080);
        assert_eq!(feeder.active_quality(), 1080);
        let (status, _, body) = client_request(port, "GET", &local_path(&local_master), &[]);
        assert_eq!(status, 200);
        let text = String::from_utf8(body).unwrap();
        assert_eq!(text.matches("#EXT-X-STREAM-INF:").count(), 1);
        assert!(text.contains("RESOLUTION=1920x1080"));
        assert!(!text.contains("1280x544"));
        assert_eq!(events.lock().unwrap().len(), 1);

        // 9. redirects on a stream origin carry the token to the new URL
        let rf = Feeder::new(
            format!("http://127.0.0.1:{}/redirect?t=tok123", mock.port),
            None,
            0,
        );
        let rport = rf.start().unwrap();
        let (status, _, body) = client_request(rport, "GET", &local_path(&rf.url()), &[]);
        assert_eq!(status, 200);
        let rtext = String::from_utf8(body).unwrap();
        assert!(rtext.contains("RESOLUTION=1920x1080"));
        let red = mock.find_last("/redirect").unwrap();
        assert_eq!(red.query, "t=tok123"); // existing t is kept as-is
        let followed = mock.find_last("/master.m3u8").unwrap();
        assert_eq!(followed.query, "t=tok123&pm=browser");
        rf.stop();
        assert!(!rf.is_running());

        // 10. stop closes the listener
        feeder.stop();
        feeder.stop();
        assert!(!feeder.is_running());
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        assert!(TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_err());
    }

    #[test]
    fn disguised_segments_retry_and_auth_expired() {
        let mock = start_mock();
        let feeder = Feeder::new(
            format!("http://127.0.0.1:{}/master.m3u8?t=tok123", mock.port),
            None,
            0,
        );
        let port = feeder.start().expect("feeder starts");
        let local = |path: &str, ext: &str| {
            let target = format!("http://127.0.0.1:{}{}", mock.port, path);
            feeder.inner.local(&target, true, "s", ext)
        };
        let ts = ts_payload(4);
        let mp4 = fmp4_payload();

        // Disguised .webp/.jpg with fake PNG/JPEG headers before MPEG-TS packets:
        // content type is normalized and the camouflage prefix stripped.
        for (path, expected_ct, expected_body) in [
            ("/disguised.webp", "video/mp2t", ts.clone()),
            ("/disguised.jpg", "video/mp2t", ts.clone()),
            ("/disguised.png", "video/mp4", mp4.clone()),
            ("/disguised.fmp4.webp", "video/mp4", mp4.clone()),
            ("/decoy.ts", "video/mp2t", ts.clone()),
        ] {
            let url = local(path, ".ts");
            let (status, headers, body) =
                client_request(port, "GET", &local_path(&url), &[]);
            assert_eq!(status, 200, "path {path}");
            assert_eq!(
                headers.get("content-type").map(String::as_str),
                Some(expected_ct),
                "path {path}"
            );
            assert_eq!(body, expected_body, "path {path}");
            assert!(!headers.contains_key("content-range"), "path {path}");
            let req = mock.find_last(path).expect("upstream recorded");
            assert_eq!(req.query, "t=tok123&pm=browser", "path {path}");
        }

        // Disguised BOM-prefixed JSON playlist is detected and rewritten.
        let pl_url = local("/disguised_playlist.json", ".ts");
        let (status, headers, body) =
            client_request(port, "GET", &local_path(&pl_url), &[]);
        assert_eq!(status, 200);
        assert_eq!(
            headers.get("content-type").map(String::as_str),
            Some("application/vnd.apple.mpegurl")
        );
        let text = String::from_utf8(body).unwrap();
        assert!(text.starts_with("#EXTM3U"));
        assert!(text.contains(".ts"));
        assert!(!text.contains("seg0.ts?x=1"));
        assert!(route_targets(&feeder)
            .contains(&format!("http://127.0.0.1:{}/seg0.ts?x=1", mock.port)));

        // Transient 503s are retried with backoff and eventually succeed.
        let flaky_url = local("/flaky.ts", ".ts");
        let (status, headers, body) =
            client_request(port, "GET", &local_path(&flaky_url), &[]);
        assert_eq!(status, 200);
        assert_eq!(headers.get("content-type").map(String::as_str), Some("video/mp2t"));
        assert_eq!(body, ts);
        let flaky_count = mock
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.path == "/flaky.ts")
            .count();
        assert_eq!(flaky_count, 3);

        // Upstream 401/403 fires on_auth_expired exactly once.
        let auth_events: Arc<Mutex<Vec<u16>>> = Arc::new(Mutex::new(Vec::new()));
        let events_clone = Arc::clone(&auth_events);
        feeder.set_on_auth_expired(Box::new(move |status| {
            events_clone.lock().unwrap().push(status);
        }));
        let auth_url = local("/auth403.ts", ".ts");
        let (status, _, body) =
            client_request(port, "GET", &local_path(&auth_url), &[]);
        assert_eq!(status, 403);
        assert_eq!(body, b"expired");
        let (status, _, _) =
            client_request(port, "GET", &local_path(&auth_url), &[]);
        assert_eq!(status, 403);
        assert_eq!(*auth_events.lock().unwrap(), vec![403]);

        feeder.stop();
    }
}

