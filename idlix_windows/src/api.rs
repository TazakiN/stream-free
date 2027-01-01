//! IDLIX guest API client over WinHTTP.
//!
//! Only WinHTTP is used (no TLS crates): one persistent session per client,
//! a Mutex guarded manual cookie jar, retries for transient failures and
//! cooperative cancellation through an `AtomicBool`.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::models::{
    unwrap_media_item, CatalogPage, ClaimResponse, CollectionDetail, CollectionSummary,
    FilterOptions, HomepageData, MediaItem, PlayInfo, ResolvedStream, SeasonInfo,
    TrendingSearch,
};

pub const API_BASE: &str = "https://api.idlixku.com/api";
pub const WEB_ORIGIN: &str = "https://z4.idlixku.com";
pub const DEFAULT_UA: &str = "IDLIX-Windows/0.7.27 (Windows NT 10.0; Win64; x64)";
const RETRY_AFTER_CAP_S: f64 = 5.0;

pub fn user_agent() -> String {
    match std::env::var("IDLIX_UA") {
        Ok(v) if !v.trim().is_empty() => v.trim().to_string(),
        _ => DEFAULT_UA.to_string(),
    }
}

// ---------------------------------------------------------------------------
// errors
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    Cancelled,
    Api { status: u16, message: String },
}

impl ApiError {
    pub fn status(&self) -> u16 {
        match self {
            ApiError::Cancelled => 0,
            ApiError::Api { status, .. } => *status,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            ApiError::Cancelled => "Cancelled",
            ApiError::Api { message, .. } => message,
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApiError::Cancelled => write!(f, "Cancelled"),
            ApiError::Api { status, message } => {
                if *status > 0 {
                    write!(f, "HTTP {status}: {message}")
                } else {
                    write!(f, "{message}")
                }
            }
        }
    }
}

impl std::error::Error for ApiError {}

fn check_cancel(cancel: Option<&AtomicBool>) -> Result<(), ApiError> {
    match cancel {
        Some(c) if c.load(Ordering::Relaxed) => Err(ApiError::Cancelled),
        _ => Ok(()),
    }
}

/// Sleep in small slices so cancellation is responsive.
fn sleep_cancelable(secs: f64, cancel: Option<&AtomicBool>) -> Result<(), ApiError> {
    if secs <= 0.0 {
        return check_cancel(cancel);
    }
    let deadline = Instant::now() + Duration::from_secs_f64(secs);
    loop {
        check_cancel(cancel)?;
        let now = Instant::now();
        if now >= deadline {
            return Ok(());
        }
        let slice = (deadline - now).min(Duration::from_millis(20));
        std::thread::sleep(slice);
    }
}

// ---------------------------------------------------------------------------
// small HTTP helpers shared with feeder.rs
// ---------------------------------------------------------------------------

pub(crate) mod http {
    use std::ffi::c_void;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::GetLastError;
    use windows::Win32::Networking::WinHttp::{
        WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
        WINHTTP_ACCESS_TYPE, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
        WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE,
        WINHTTP_DECOMPRESSION_FLAG_DEFLATE, WINHTTP_DECOMPRESSION_FLAG_GZIP, WINHTTP_DISABLE_COOKIES,
        WINHTTP_DISABLE_REDIRECTS, WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS,
        WINHTTP_OPTION_DECOMPRESSION, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_RAW_HEADERS_CRLF, WINHTTP_QUERY_STATUS_CODE,
    };

    pub(crate) const CHUNK_SIZE: usize = 32 * 1024;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn last_error() -> u32 {
        unsafe { GetLastError().0 }
    }

    /// Percent-encode everything except RFC 3986 unreserved characters.
    pub(crate) fn percent_encode_component(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for b in s.bytes() {
            let c = b as char;
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
                out.push(c);
            } else {
                out.push_str(&format!("%{:02X}", b));
            }
        }
        out
    }

    /// Decode a query component (`+` becomes a space).
    pub(crate) fn percent_decode(s: &str) -> String {
        let bytes = s.as_bytes();
        let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'+' => {
                    out.push(b' ');
                    i += 1;
                }
                b'%' if i + 2 < bytes.len() => {
                    let h = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]));
                    if let (Some(a), Some(b)) = h {
                        out.push((a << 4) | b);
                        i += 3;
                    } else {
                        out.push(b'%');
                        i += 1;
                    }
                }
                other => {
                    out.push(other);
                    i += 1;
                }
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    fn hex_val(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) struct ParsedUrl {
        pub secure: bool,
        pub host: String,
        pub port: u16,
        /// Path plus optional query string, always starting with `/`.
        pub path: String,
    }

    pub(crate) fn parse_url(url: &str) -> Result<ParsedUrl, String> {
        let idx = url
            .find("://")
            .ok_or_else(|| format!("Invalid URL (missing scheme): {}", &url[..url.len().min(80)]))?;
        let scheme = url[..idx].to_ascii_lowercase();
        let secure = match scheme.as_str() {
            "https" => true,
            "http" => false,
            _ => return Err(format!("Unsupported URL scheme: {scheme}")),
        };
        let rest = &url[idx + 3..];
        let end_authority = rest
            .find(|c| matches!(c, '/' | '?' | '#'))
            .unwrap_or(rest.len());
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

        // Drop any userinfo.
        let hostport = match authority.rfind('@') {
            Some(i) => &authority[i + 1..],
            None => authority,
        };
        let default_port = if secure { 443 } else { 80 };
        let (host, port) = if hostport.starts_with('[') {
            let close = hostport
                .find(']')
                .ok_or_else(|| "Invalid IPv6 host".to_string())?;
            let host = hostport[1..close].to_string();
            let rest = &hostport[close + 1..];
            let port = if let Some(p) = rest.strip_prefix(':') {
                p.parse::<u16>().map_err(|_| "Invalid port".to_string())?
            } else {
                default_port
            };
            (host, port)
        } else if let Some((h, p)) = hostport.rsplit_once(':') {
            if !h.is_empty() && !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) {
                (
                    h.to_string(),
                    p.parse::<u16>().map_err(|_| "Invalid port".to_string())?,
                )
            } else {
                (hostport.to_string(), default_port)
            }
        } else {
            (hostport.to_string(), default_port)
        };
        if host.is_empty() {
            return Err("Invalid URL (empty host)".to_string());
        }
        Ok(ParsedUrl {
            secure,
            host,
            port,
            path,
        })
    }

    pub(crate) struct WinHttpSession {
        handle: *mut c_void,
        feature_flags: u32,
    }

    // WinHTTP handles are thread-safe.
    unsafe impl Send for WinHttpSession {}
    unsafe impl Sync for WinHttpSession {}

    impl WinHttpSession {
        /// `direct` uses NO_PROXY (loopback/mock servers); otherwise automatic
        /// proxy discovery with a default-proxy fallback.
        pub(crate) fn new(
            agent: &str,
            direct: bool,
            disable_cookies: bool,
            disable_redirects: bool,
        ) -> Result<Self, String> {
            let agent_w = wide(agent);
            let open = |kind: WINHTTP_ACCESS_TYPE| unsafe {
                WinHttpOpen(
                    PCWSTR(agent_w.as_ptr()),
                    kind,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    0,
                )
            };
            let mut handle = if direct {
                open(WINHTTP_ACCESS_TYPE_NO_PROXY)
            } else {
                let h = open(WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY);
                if h.is_null() {
                    open(WINHTTP_ACCESS_TYPE_DEFAULT_PROXY)
                } else {
                    h
                }
            };
            if handle.is_null() {
                handle = open(WINHTTP_ACCESS_TYPE_DEFAULT_PROXY);
            }
            if handle.is_null() {
                return Err(format!("WinHttpOpen failed (Win32 error {})", last_error()));
            }
            let mut flags: u32 = 0;
            if disable_cookies {
                flags |= WINHTTP_DISABLE_COOKIES;
            }
            if disable_redirects {
                flags |= WINHTTP_DISABLE_REDIRECTS;
            }
            let session = Self {
                handle,
                feature_flags: flags,
            };
            unsafe {
                let _ = WinHttpSetTimeouts(session.handle, 10_000, 10_000, 20_000, 20_000);
                let decomp: u32 =
                    WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE;
                let _ = WinHttpSetOption(
                    Some(session.handle as *const c_void),
                    WINHTTP_OPTION_DECOMPRESSION,
                    Some(std::slice::from_raw_parts(
                        &decomp as *const u32 as *const u8,
                        4,
                    )),
                );
                // Best-effort at session level; `send` also applies the flags
                // to every request handle, where WinHTTP honors them.
                if flags != 0 {
                    let _ = WinHttpSetOption(
                        Some(session.handle as *const c_void),
                        WINHTTP_OPTION_DISABLE_FEATURE,
                        Some(std::slice::from_raw_parts(&flags as *const u32 as *const u8, 4)),
                    );
                }
            }
            Ok(session)
        }

    }

    impl Drop for WinHttpSession {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.handle);
                }
            }
        }
    }

    /// An open response with streaming body reads.
    pub(crate) struct WinHttpResponse {
        request: *mut c_void,
        connect: *mut c_void,
        pub status: u16,
        pub headers: Vec<(String, String)>,
        eof: bool,
    }

    unsafe impl Send for WinHttpResponse {}

    impl WinHttpResponse {
        pub(crate) fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        }

        /// Read up to `buf.len()` bytes. Returns `Ok(0)` at end of body.
        pub(crate) fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, String> {
            if self.eof || buf.is_empty() {
                return Ok(0);
            }
            let mut avail: u32 = 0;
            let ok = unsafe { WinHttpQueryDataAvailable(self.request, &mut avail) };
            if ok.is_err() {
                return Err(format!(
                    "WinHttpQueryDataAvailable failed (Win32 error {})",
                    last_error()
                ));
            }
            if avail == 0 {
                self.eof = true;
                return Ok(0);
            }
            let want = (avail as usize).min(buf.len());
            let mut got: u32 = 0;
            let ok = unsafe {
                WinHttpReadData(
                    self.request,
                    buf.as_mut_ptr() as *mut c_void,
                    want as u32,
                    &mut got,
                )
            };
            if ok.is_err() {
                return Err(format!(
                    "WinHttpReadData failed (Win32 error {})",
                    last_error()
                ));
            }
            if got == 0 {
                self.eof = true;
            }
            Ok(got as usize)
        }

        /// Read the whole body, optionally enforcing a maximum size.
        pub(crate) fn read_all(&mut self, max: Option<usize>) -> Result<Vec<u8>, String> {
            let mut out: Vec<u8> = Vec::new();
            let mut buf = [0u8; CHUNK_SIZE];
            loop {
                let n = self.read_chunk(&mut buf)?;
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..n]);
                if let Some(limit) = max {
                    if out.len() > limit {
                        return Err(format!("Response exceeds {limit} bytes limit"));
                    }
                }
            }
            Ok(out)
        }
    }

    impl Drop for WinHttpResponse {
        fn drop(&mut self) {
            unsafe {
                if !self.request.is_null() {
                    let _ = WinHttpCloseHandle(self.request);
                }
                if !self.connect.is_null() {
                    let _ = WinHttpCloseHandle(self.connect);
                }
            }
        }
    }

    fn close_pair(request: *mut c_void, connect: *mut c_void) {
        unsafe {
            if !request.is_null() {
                let _ = WinHttpCloseHandle(request);
            }
            if !connect.is_null() {
                let _ = WinHttpCloseHandle(connect);
            }
        }
    }

    fn query_headers_raw(request: *mut c_void) -> Vec<(String, String)> {
        let mut size: u32 = 0;
        unsafe {
            let _ = WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_RAW_HEADERS_CRLF,
                PCWSTR::null(),
                None,
                &mut size,
                std::ptr::null_mut(),
            );
        }
        if size == 0 {
            return Vec::new();
        }
        let mut buf: Vec<u16> = vec![0; (size as usize / 2) + 4];
        let mut bytes = (buf.len() * 2) as u32;
        let ok = unsafe {
            WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_RAW_HEADERS_CRLF,
                PCWSTR::null(),
                Some(buf.as_mut_ptr() as *mut c_void),
                &mut bytes,
                std::ptr::null_mut(),
            )
        };
        if ok.is_err() {
            return Vec::new();
        }
        let mut n = (bytes as usize / 2).min(buf.len());
        while n > 0 && buf[n - 1] == 0 {
            n -= 1;
        }
        let text = String::from_utf16_lossy(&buf[..n]);
        let mut out = Vec::new();
        for line in text.split("\r\n").skip(1) {
            if line.is_empty() {
                continue;
            }
            if let Some((k, v)) = line.split_once(':') {
                out.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
        out
    }

    /// Send a request and return once response headers are available.
    /// The caller must read (or drop) the response body before reusing the
    /// underlying session connection.
    pub(crate) fn send(
        session: &WinHttpSession,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<WinHttpResponse, String> {
        let parsed = parse_url(url)?;
        let host_w = wide(&parsed.host);
        let connect = unsafe {
            WinHttpConnect(
                session.handle,
                PCWSTR(host_w.as_ptr()),
                parsed.port,
                0,
            )
        };
        if connect.is_null() {
            return Err(format!("WinHttpConnect failed (Win32 error {})", last_error()));
        }
        let flags = if parsed.secure {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let method_w = wide(method);
        let path_w = wide(&parsed.path);
        let request = unsafe {
            WinHttpOpenRequest(
                connect,
                PCWSTR(method_w.as_ptr()),
                PCWSTR(path_w.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                flags,
            )
        };
        if request.is_null() {
            let err = last_error();
            close_pair(std::ptr::null_mut(), connect);
            return Err(format!("WinHttpOpenRequest failed (Win32 error {err})"));
        }
        if session.feature_flags != 0 {
            let f = session.feature_flags;
            unsafe {
                let _ = WinHttpSetOption(
                    Some(request as *const c_void),
                    WINHTTP_OPTION_DISABLE_FEATURE,
                    Some(std::slice::from_raw_parts(&f as *const u32 as *const u8, 4)),
                );
            }
        }

        for (name, value) in headers {
            let line = format!("{name}: {value}\r\n");
            let line_w: Vec<u16> = line.encode_utf16().collect();
            let ok = unsafe {
                WinHttpAddRequestHeaders(
                    request,
                    &line_w,
                    WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
                )
            };
            if ok.is_err() {
                let err = last_error();
                close_pair(request, connect);
                return Err(format!(
                    "WinHttpAddRequestHeaders failed (Win32 error {err})"
                ));
            }
        }

        let body_ptr = body
            .filter(|b| !b.is_empty())
            .map(|b| b.as_ptr() as *const c_void);
        let body_len = body.map(|b| b.len() as u32).unwrap_or(0);
        let sent = unsafe {
            WinHttpSendRequest(request, None, body_ptr, body_len, body_len, 0)
        };
        if sent.is_err() {
            let err = last_error();
            close_pair(request, connect);
            return Err(format!("WinHttpSendRequest failed (Win32 error {err})"));
        }
        let received = unsafe { WinHttpReceiveResponse(request, std::ptr::null_mut()) };
        if received.is_err() {
            let err = last_error();
            close_pair(request, connect);
            return Err(format!(
                "WinHttpReceiveResponse failed (Win32 error {err})"
            ));
        }

        let mut status: u32 = 0;
        let mut status_len: u32 = std::mem::size_of::<u32>() as u32;
        let status_ok = unsafe {
            WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut u32 as *mut c_void),
                &mut status_len,
                std::ptr::null_mut(),
            )
        };
        if status_ok.is_err() {
            let err = last_error();
            close_pair(request, connect);
            return Err(format!(
                "WinHttpQueryHeaders(status) failed (Win32 error {err})"
            ));
        }
        let headers = query_headers_raw(request);
        Ok(WinHttpResponse {
            request,
            connect,
            status: status as u16,
            headers,
            eof: false,
        })
    }

}

// ---------------------------------------------------------------------------
// GuestClient
// ---------------------------------------------------------------------------

pub struct GuestClient {
    base: String,
    ua: String,
    session: OnceLock<Result<http::WinHttpSession, String>>,
    cookies: Mutex<BTreeMap<String, String>>,
}

impl Default for GuestClient {
    fn default() -> Self {
        Self::new()
    }
}

struct RawResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl GuestClient {
    pub fn new() -> Self {
        Self::with_base_and_ua(API_BASE, user_agent())
    }

    /// Point the client at a different API base (used by tests/mock servers).
    pub fn with_base(base: impl Into<String>) -> Self {
        Self::with_base_and_ua(base, user_agent())
    }

    pub fn with_base_and_ua(base: impl Into<String>, ua: impl Into<String>) -> Self {
        Self {
            base: base.into().trim_end_matches('/').to_string(),
            ua: ua.into(),
            session: OnceLock::new(),
            cookies: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn user_agent(&self) -> &str {
        &self.ua
    }

    fn is_loopback(&self) -> bool {
        let b = self.base.to_ascii_lowercase();
        b.starts_with("http://127.0.0.1") || b.starts_with("http://localhost")
    }

    fn session(&self) -> Result<&http::WinHttpSession, ApiError> {
        let direct = self.is_loopback();
        let result = self.session.get_or_init(|| {
            http::WinHttpSession::new(&self.ua, direct, true, false)
        });
        result.as_ref().map_err(|e| ApiError::Api {
            status: 0,
            message: e.clone(),
        })
    }

    fn cookie_header(&self) -> Option<String> {
        let jar = self.cookies.lock().unwrap_or_else(|e| e.into_inner());
        if jar.is_empty() {
            None
        } else {
            Some(
                jar.iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join("; "),
            )
        }
    }

    fn store_cookies(&self, headers: &[(String, String)]) {
        let mut jar = self.cookies.lock().unwrap_or_else(|e| e.into_inner());
        for (k, v) in headers {
            if !k.eq_ignore_ascii_case("set-cookie") {
                continue;
            }
            let pair = v.split(';').next().unwrap_or("").trim();
            if let Some((name, value)) = pair.split_once('=') {
                let name = name.trim();
                if !name.is_empty() {
                    jar.insert(name.to_string(), value.trim().to_string());
                }
            }
        }
    }

    fn request_once(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        headers: &[(&str, &str)],
    ) -> Result<RawResponse, ApiError> {
        let url = if path.starts_with("http://") || path.starts_with("https://") {
            path.to_string()
        } else {
            format!("{}/{}", self.base, path.trim_start_matches('/'))
        };
        let session = self.session()?;

        let mut hdrs: Vec<(String, String)> =
            vec![("User-Agent".into(), self.ua.clone()), ("Accept".into(), "application/json".into())];
        for (k, v) in headers {
            if let Some(existing) = hdrs
                .iter_mut()
                .find(|(name, _)| name.eq_ignore_ascii_case(k))
            {
                existing.1 = (*v).to_string();
            } else {
                hdrs.push(((*k).to_string(), (*v).to_string()));
            }
        }
        if let Some(cookie) = self.cookie_header() {
            hdrs.push(("Cookie".into(), cookie));
        }
        let body_bytes = match body {
            Some(v) => {
                hdrs.push(("Content-Type".into(), "application/json".into()));
                Some(serde_json::to_vec(v).map_err(|e| ApiError::Api {
                    status: 0,
                    message: format!("Could not encode request body: {e}"),
                })?)
            }
            None => None,
        };

        let mut resp = http::send(
            session,
            method,
            &url,
            &hdrs,
            body_bytes.as_deref(),
        )
        .map_err(|e| ApiError::Api {
            status: 0,
            message: e,
        })?;
        let status = resp.status;
        let resp_headers = resp.headers.clone();
        let body = resp.read_all(None).map_err(|e| ApiError::Api {
            status: 0,
            message: e,
        })?;
        self.store_cookies(&resp_headers);
        Ok(RawResponse {
            status,
            headers: resp_headers,
            body,
        })
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        headers: &[(&str, &str)],
        retries: u32,
        cancel: Option<&AtomicBool>,
        retry_429: bool,
    ) -> Result<RawResponse, ApiError> {
        let mut last_err: Option<ApiError> = None;
        for attempt in 0..=retries {
            check_cancel(cancel)?;
            match self.request_once(method, path, body, headers) {
                Ok(resp) => {
                    if resp.status >= 400 {
                        let message = error_message(&resp.body);
                        let err = ApiError::Api {
                            status: resp.status,
                            message,
                        };
                        let retryable = matches!(resp.status, 502 | 503 | 504)
                            || (retry_429 && resp.status == 429);
                        if retryable && attempt < retries {
                            last_err = Some(err);
                            let fallback = (0.5 * (attempt as f64 + 1.0)).min(RETRY_AFTER_CAP_S);
                            let delay = if resp.status == 429 {
                                retry_after_delay(&resp.headers, fallback)
                            } else {
                                fallback
                            };
                            sleep_cancelable(delay, cancel)?;
                            continue;
                        }
                        return Err(err);
                    }
                    return Ok(resp);
                }
                Err(err) => {
                    let retryable = matches!(&err, ApiError::Api { status: 0, .. });
                    if retryable && attempt < retries {
                        last_err = Some(err);
                        let fallback = (0.5 * (attempt as f64 + 1.0)).min(RETRY_AFTER_CAP_S);
                        sleep_cancelable(fallback, cancel)?;
                        continue;
                    }
                    return Err(err);
                }
            }
        }
        Err(last_err.unwrap_or(ApiError::Api {
            status: 0,
            message: "Request failed".into(),
        }))
    }

    fn get_json(
        &self,
        path: &str,
        retries: u32,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, ApiError> {
        let resp = self.request("GET", path, None, &[], retries, cancel, true)?;
        serde_json::from_slice::<Value>(&resp.body).map_err(|e| ApiError::Api {
            status: 0,
            message: format!("Invalid JSON response: {e}"),
        })
    }

    fn post_json(
        &self,
        path: &str,
        body: &Value,
        retries: u32,
        retry_429: bool,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, ApiError> {
        let resp = self.request(
            "POST",
            path,
            Some(body),
            &[],
            retries,
            cancel,
            retry_429,
        )?;
        serde_json::from_slice::<Value>(&resp.body).map_err(|e| ApiError::Api {
            status: 0,
            message: format!("Invalid JSON response: {e}"),
        })
    }

    // --- catalog ---------------------------------------------------------

    pub fn homepage(&self) -> Result<HomepageData, ApiError> {
        let mut raw = self.get_json("homepage", 2, None)?;
        strip_homepage_ads(&mut raw);
        serde_json::from_value::<HomepageData>(raw).map_err(|e| ApiError::Api {
            status: 0,
            message: format!("Unexpected homepage shape: {e}"),
        })
    }

    pub fn search(&self, query: &str) -> Result<Vec<MediaItem>, ApiError> {
        let q = http::percent_encode_component(query);
        let raw = self.get_json(&format!("search?q={q}"), 2, None)?;
        Ok(items_from_search_value(&raw))
    }

    pub fn search_trending(&self) -> Result<TrendingSearch, ApiError> {
        let raw = self.get_json("search/trending", 2, None)?;
        let trending = raw
            .get("trending")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|it| match it {
                        Value::String(s) => Some(s.clone()),
                        Value::Object(o) => o
                            .get("query")
                            .or_else(|| o.get("text"))
                            .or_else(|| o.get("title"))
                            .and_then(|x| x.as_str())
                            .map(|s| s.to_string()),
                        _ => None,
                    })
                    .filter(|s| !s.trim().is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let trending_details = raw
            .get("trendingDetails")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(unwrap_media_item).collect())
            .unwrap_or_default();
        Ok(TrendingSearch {
            trending,
            trending_details,
        })
    }

    pub fn movie_filter_options(&self) -> Result<FilterOptions, ApiError> {
        let raw = self.get_json("movies/filter-options", 2, None)?;
        serde_json::from_value(raw).map_err(|e| ApiError::Api {
            status: 0,
            message: format!("Unexpected filter shape: {e}"),
        })
    }

    pub fn series_filter_options(&self) -> Result<FilterOptions, ApiError> {
        let raw = self.get_json("series/filter-options", 2, None)?;
        serde_json::from_value(raw).map_err(|e| ApiError::Api {
            status: 0,
            message: format!("Unexpected filter shape: {e}"),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn movies(
        &self,
        page: u32,
        limit: u32,
        sort: &str,
        genre: Option<&str>,
        country: Option<&str>,
        year: Option<&str>,
        quality: Option<&str>,
    ) -> Result<CatalogPage, ApiError> {
        let mut params: Vec<(&str, String)> = vec![
            ("page", page.to_string()),
            ("limit", limit.to_string()),
        ];
        if !sort.is_empty() {
            params.push(("sort", sort.to_string()));
        }
        for (k, v) in [
            ("genre", genre),
            ("country", country),
            ("year", year),
            ("quality", quality),
        ] {
            if let Some(val) = v.filter(|s| !s.is_empty()) {
                params.push((k, val.to_string()));
            }
        }
        let raw = self.get_json(&format!("movies?{}", encode_params(&params)), 2, None)?;
        catalog_from_value(raw)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn series(
        &self,
        page: u32,
        limit: u32,
        sort: &str,
        genre: Option<&str>,
        country: Option<&str>,
        year: Option<&str>,
    ) -> Result<CatalogPage, ApiError> {
        let mut params: Vec<(&str, String)> = vec![
            ("page", page.to_string()),
            ("limit", limit.to_string()),
        ];
        if !sort.is_empty() {
            params.push(("sort", sort.to_string()));
        }
        for (k, v) in [("genre", genre), ("country", country), ("year", year)] {
            if let Some(val) = v.filter(|s| !s.is_empty()) {
                params.push((k, val.to_string()));
            }
        }
        let raw = self.get_json(&format!("series?{}", encode_params(&params)), 2, None)?;
        catalog_from_value(raw)
    }

    pub fn collections(&self) -> Result<Vec<CollectionSummary>, ApiError> {
        let raw = self.get_json("collections", 2, None)?;
        let arr = match &raw {
            Value::Array(a) => a.clone(),
            Value::Object(o) => o
                .get("collections")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        Ok(arr
            .into_iter()
            .filter_map(|v| serde_json::from_value::<CollectionSummary>(v).ok())
            .collect())
    }

    pub fn collections_page(&self, cursor: Option<&str>) -> Result<Value, ApiError> {
        let qs = match cursor.filter(|s| !s.is_empty()) {
            Some(c) => format!("?{}", encode_params(&[("cursor", c.to_string())])),
            None => String::new(),
        };
        self.get_json(&format!("collections/page{qs}"), 2, None)
    }

    pub fn collection_detail(&self, slug: &str) -> Result<CollectionDetail, ApiError> {
        let raw = self.get_json(
            &format!("collections/{}", http::percent_encode_component(slug)),
            2,
            None,
        )?;
        serde_json::from_value(raw).map_err(|e| ApiError::Api {
            status: 0,
            message: format!("Unexpected collection shape: {e}"),
        })
    }

    pub fn movie_detail(&self, slug: &str) -> Result<MediaItem, ApiError> {
        let mut raw = self.get_json(
            &format!("movies/{}", http::percent_encode_component(slug)),
            2,
            None,
        )?;
        strip_detail_ads(&mut raw);
        force_content_type(&mut raw, "movie");
        serde_json::from_value(raw).map_err(|e| ApiError::Api {
            status: 0,
            message: format!("Unexpected movie detail shape: {e}"),
        })
    }

    pub fn series_detail(&self, slug: &str) -> Result<MediaItem, ApiError> {
        let mut raw = self.get_json(
            &format!("series/{}", http::percent_encode_component(slug)),
            2,
            None,
        )?;
        strip_detail_ads(&mut raw);
        force_content_type(&mut raw, "tv_series");
        serde_json::from_value(raw).map_err(|e| ApiError::Api {
            status: 0,
            message: format!("Unexpected series detail shape: {e}"),
        })
    }

    pub fn season_episodes(&self, slug: &str, season_num: i64) -> Result<SeasonInfo, ApiError> {
        let raw = self.get_json(
            &format!(
                "series/{}/season/{}",
                http::percent_encode_component(slug),
                season_num
            ),
            2,
            None,
        )?;
        let series = raw.get("series").cloned();
        let season_val = raw
            .get("season")
            .cloned()
            .or_else(|| {
                if raw.get("episodes").is_some() {
                    Some(raw.clone())
                } else {
                    None
                }
            })
            .unwrap_or(Value::Null);
        let mut season_obj = match season_val {
            Value::Object(map) => map,
            _ => serde_json::Map::new(),
        };
        if let Some(series) = series {
            season_obj.insert("series".into(), series);
        }
        if !season_obj.contains_key("seasonNumber") {
            season_obj.insert("seasonNumber".into(), json!(season_num));
        }
        serde_json::from_value::<SeasonInfo>(Value::Object(season_obj)).map_err(|e| ApiError::Api {
            status: 0,
            message: format!("Unexpected season shape: {e}"),
        })
    }

    pub fn movie_related(&self, slug: &str) -> Result<Vec<MediaItem>, ApiError> {
        let raw = self.get_json(
            &format!("movies/{}/related", http::percent_encode_component(slug)),
            2,
            None,
        )?;
        Ok(items_from_related_value(&raw))
    }

    pub fn series_related(&self, slug: &str) -> Result<Vec<MediaItem>, ApiError> {
        let raw = self.get_json(
            &format!("series/{}/related", http::percent_encode_component(slug)),
            2,
            None,
        )?;
        Ok(items_from_related_value(&raw))
    }

    // --- playback --------------------------------------------------------

    pub fn play_info(
        &self,
        content_type: &str,
        content_id: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<PlayInfo, ApiError> {
        let ct = http::percent_encode_component(content_type);
        let cid = http::percent_encode_component(content_id);
        let mut raw = self.get_json(&format!("watch/play-info/{ct}/{cid}"), 1, cancel)?;
        strip_play_info_ads(&mut raw);
        let mut info: PlayInfo = serde_json::from_value(raw.clone()).map_err(|e| ApiError::Api {
            status: 0,
            message: format!("Unexpected play-info shape: {e}"),
        })?;
        info.raw = raw;
        Ok(info)
    }

    pub fn claim(
        &self,
        gate_token: &str,
        verification_token: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<ClaimResponse, ApiError> {
        let body = json!({
            "gateToken": gate_token,
            "verificationToken": verification_token,
        });
        let raw = self.post_json("watch/session/claim", &body, 1, false, cancel)?;
        serde_json::from_value(raw).map_err(|e| ApiError::Api {
            status: 0,
            message: format!("Unexpected claim shape: {e}"),
        })
    }

    pub fn redeem(
        &self,
        claim_token: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<ResolvedStream, ApiError> {
        let body = json!({"claim": claim_token, "mode": "browser"});
        let raw = self.post_json("watch/session/redeem", &body, 1, false, cancel)?;
        serde_json::from_value(raw).map_err(|e| ApiError::Api {
            status: 0,
            message: format!("Unexpected redeem shape: {e}"),
        })
    }

    /// Alias for [`GuestClient::claim`] (`watch/session/claim`).
    pub fn session_claim(
        &self,
        gate_token: &str,
        verification_token: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<ClaimResponse, ApiError> {
        self.claim(gate_token, verification_token, cancel)
    }

    /// Alias for [`GuestClient::redeem`] (`watch/session/redeem`).
    pub fn session_redeem(
        &self,
        claim_token: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<ResolvedStream, ApiError> {
        self.redeem(claim_token, cancel)
    }

    pub fn refresh_claim(
        &self,
        renewal_token: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, ApiError> {
        let body = json!({"renewalToken": renewal_token});
        self.post_json("watch/session/refresh-claim", &body, 1, false, cancel)
    }

    /// Full guest flow: play-info -> (pending wait) -> (gate: unlock, Turnstile,
    /// claim, optional pending wait + retry) -> redeem -> resolved URL.
    pub fn resolve_stream(
        &self,
        content_type: &str,
        content_id: &str,
        cancel: Option<&AtomicBool>,
        mint_token: &dyn Fn(&str) -> Option<String>,
        on_status: Option<&dyn Fn(&str)>,
    ) -> Result<ResolvedStream, ApiError> {
        self.resolve_stream_with_site_key(
            content_type,
            content_id,
            cancel,
            &|action, _site_key| mint_token(action),
            on_status,
        )
    }

    /// Same as [`GuestClient::resolve_stream`] but forwards the gate's optional
    /// `verification.siteKey` to the token minter.
    pub fn resolve_stream_with_site_key(
        &self,
        content_type: &str,
        content_id: &str,
        cancel: Option<&AtomicBool>,
        mint_token: &dyn Fn(&str, Option<&str>) -> Option<String>,
        on_status: Option<&dyn Fn(&str)>,
    ) -> Result<ResolvedStream, ApiError> {
        let status = |msg: &str| {
            if let Some(cb) = on_status {
                cb(msg);
            }
        };

        check_cancel(cancel)?;
        status("Fetching stream info…");
        let mut info = self.play_info(content_type, content_id, cancel)?;
        let mut kind = info.kind.clone();

        if kind == "pending" {
            wait_for_unlock(
                info.unlock_remaining_secs(),
                cancel,
                on_status,
                "Waiting for content unlock",
            )?;
            check_cancel(cancel)?;
            status("Fetching stream info…");
            info = self.play_info(content_type, content_id, cancel)?;
            kind = info.kind.clone();
        }

        if kind == "gate" {
            let ver = info.verification.clone().unwrap_or_default();
            let action = ver.action_or_play();
            let site_key = ver
                .site_key
                .clone()
                .filter(|s| !s.trim().is_empty());
            wait_for_unlock(
                info.unlock_remaining_secs(),
                cancel,
                on_status,
                "Waiting for gate unlock",
            )?;
            check_cancel(cancel)?;
            status("Completing verification…");
            let mut token = mint_token(&action, site_key.as_deref());
            check_cancel(cancel)?;
            let mut token = match token.take().filter(|t| !t.trim().is_empty()) {
                Some(t) => t,
                None => {
                    return Err(ApiError::Api {
                        status: 0,
                        message: "Verification token unavailable or cancelled".into(),
                    })
                }
            };
            status("Claiming playback session…");
            let gate_token = info.gate_token.clone().unwrap_or_default();
            let mut claim = self.claim(&gate_token, &token, cancel)?;
            if claim.kind == "pending" {
                let remaining = (claim.unlock_at.unwrap_or(0.0) - claim.server_now.unwrap_or(0.0))
                    / 1000.0;
                wait_for_unlock(remaining, cancel, on_status, "Waiting for claim unlock")?;
                check_cancel(cancel)?;
                status("Completing verification…");
                token = mint_token(&action, site_key.as_deref())
                    .filter(|t| !t.trim().is_empty())
                    .ok_or_else(|| ApiError::Api {
                        status: 0,
                        message: "Verification token unavailable or cancelled".into(),
                    })?;
                check_cancel(cancel)?;
                status("Claiming playback session…");
                claim = self.claim(&gate_token, &token, cancel)?;
            }
            if claim.kind != "pentos" {
                return Err(ApiError::Api {
                    status: 0,
                    message: format!("Unexpected claim response: {}", claim.kind),
                });
            }
            check_cancel(cancel)?;
            status("Redeeming stream URL…");
            let claim_token = claim.claim.clone().unwrap_or_default();
            let mut redeemed = self.redeem(&claim_token, cancel)?;
            if redeemed.url.is_empty() {
                return Err(ApiError::Api {
                    status: 0,
                    message: "Stream URL missing from redeem response".into(),
                });
            }
            if redeemed.renewal_token.is_none() {
                redeemed.renewal_token = claim.renewal_token.clone();
            }
            redeemed.claim = Some(serde_json::to_value(&claim).unwrap_or(Value::Null));
            return Ok(redeemed);
        }

        if kind == "pentos" {
            check_cancel(cancel)?;
            status("Redeeming stream URL…");
            let claim_token = info.claim.clone().unwrap_or_default();
            let mut redeemed = self.redeem(&claim_token, cancel)?;
            if redeemed.url.is_empty() {
                return Err(ApiError::Api {
                    status: 0,
                    message: "Stream URL missing from redeem response".into(),
                });
            }
            if redeemed.renewal_token.is_none() {
                redeemed.renewal_token = info.renewal_token.clone();
            }
            redeemed.claim = Some(serde_json::to_value(&info).unwrap_or(Value::Null));
            return Ok(redeemed);
        }

        if kind == "masterUrl" || info.master_url.is_some() {
            return Ok(ResolvedStream {
                url: info.master_url.clone().unwrap_or_default(),
                subtitles: info.subtitles.clone(),
                preferred_heights: info.preferred_heights.clone(),
                renewal_token: info.renewal_token.clone(),
                claim: None,
            });
        }

        Err(ApiError::Api {
            status: 0,
            message: format!("Unsupported play-info kind: {kind}"),
        })
    }
}

fn wait_for_unlock(
    remaining_secs: f64,
    cancel: Option<&AtomicBool>,
    on_status: Option<&dyn Fn(&str)>,
    label: &str,
) -> Result<(), ApiError> {
    if remaining_secs <= 0.0 {
        return Ok(());
    }
    // Small grace period like idlix_linux (0.25s) so the server clock has
    // definitely passed unlockAt when the next request goes out.
    let total = remaining_secs + 0.25;
    let deadline = Instant::now() + Duration::from_secs_f64(total);
    let mut last_sec: Option<i64> = None;
    loop {
        check_cancel(cancel)?;
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let left = (deadline - now).as_secs_f64();
        let sec = ((left.ceil()) as i64).max(1);
        if last_sec != Some(sec) {
            if let Some(cb) = on_status {
                cb(&format!("{label} ({sec}s)…"));
            }
            last_sec = Some(sec);
        }
        let chunk = left.min(0.25);
        sleep_cancelable(chunk, cancel)?;
    }
    Ok(())
}

fn error_message(body: &[u8]) -> String {
    if let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(body) {
        for key in ["error", "message"] {
            if let Some(v) = obj.get(key) {
                if !v.is_null() {
                    return match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                }
            }
        }
    }
    let end = body.len().min(200);
    String::from_utf8_lossy(&body[..end]).into_owned()
}

fn retry_after_delay(headers: &[(String, String)], fallback: f64) -> f64 {
    let raw = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("retry-after"))
        .map(|(_, v)| v.trim());
    match raw.and_then(|s| s.parse::<f64>().ok()) {
        Some(secs) => secs.clamp(0.1, RETRY_AFTER_CAP_S),
        None => fallback,
    }
}

fn encode_params(params: &[(&str, String)]) -> String {
    params
        .iter()
        .map(|(k, v)| {
            format!(
                "{}={}",
                http::percent_encode_component(k),
                http::percent_encode_component(v)
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn items_from_search_value(raw: &Value) -> Vec<MediaItem> {
    let arr = match raw {
        Value::Array(a) => Some(a),
        Value::Object(o) => o
            .get("results")
            .or_else(|| o.get("data"))
            .and_then(|v| v.as_array()),
        _ => None,
    };
    arr.map(|a| a.iter().filter_map(unwrap_media_item).collect())
        .unwrap_or_default()
}

fn items_from_related_value(raw: &Value) -> Vec<MediaItem> {
    let arr = match raw {
        Value::Array(a) => Some(a),
        Value::Object(o) => ["results", "data", "items", "related", "recommendations"]
            .iter()
            .find_map(|k| o.get(*k).and_then(|v| v.as_array())),
        _ => None,
    };
    arr.map(|a| a.iter().filter_map(unwrap_media_item).collect())
        .unwrap_or_default()
}

fn catalog_from_value(raw: Value) -> Result<CatalogPage, ApiError> {
    serde_json::from_value(raw).map_err(|e| ApiError::Api {
        status: 0,
        message: format!("Unexpected catalog shape: {e}"),
    })
}

fn force_content_type(raw: &mut Value, ct: &str) {
    if let Value::Object(map) = raw {
        let missing = map
            .get("contentType")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().is_empty())
            .unwrap_or(true);
        if missing || map.get("contentType").map(|v| v.is_null()).unwrap_or(false) {
            map.insert("contentType".into(), Value::String(ct.to_string()));
        }
    }
}

// ---------------------------------------------------------------------------
// ad stripping (also used by tests)
// ---------------------------------------------------------------------------

/// Drop the preroll ad block so nothing can play before the title.
pub fn strip_play_info_ads(play_info: &mut Value) {
    if let Value::Object(map) = play_info {
        map.remove("preroll");
    }
}

/// Drop homepage ad slots, promo modals and per-section ad ids.
pub fn strip_homepage_ads(homepage: &mut Value) {
    let Value::Object(map) = homepage else {
        return;
    };
    map.remove("ads");
    map.remove("promoModals");
    for key in ["above", "below"] {
        if let Some(Value::Array(sections)) = map.get_mut(key) {
            for section in sections {
                if let Value::Object(sec) = section {
                    sec.remove("adIds");
                    sec.insert("showAds".into(), Value::Bool(false));
                }
            }
        }
    }
}

/// Drop ad blocks from movie/series detail responses.
pub fn strip_detail_ads(detail: &mut Value) {
    if let Value::Object(map) = detail {
        for key in ["surfaceAds", "homepageAds", "promoModals", "ads"] {
            map.remove(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn strip_homepage_ads_removes_slots_and_flags() {
        let mut v = json!({
            "ads": [{"id": "a"}],
            "promoModals": [{"id": "p"}],
            "above": [{"id": "s", "showAds": true, "adIds": ["a1"], "data": []}],
            "below": [{"id": "t", "showAds": true, "adIds": ["a2"], "data": []}]
        });
        strip_homepage_ads(&mut v);
        assert!(v.get("ads").is_none());
        assert!(v.get("promoModals").is_none());
        for key in ["above", "below"] {
            let sec = &v[key][0];
            assert!(sec.get("adIds").is_none());
            assert_eq!(sec["showAds"], json!(false));
        }
    }

    #[test]
    fn strip_detail_and_play_ads() {
        let mut detail = json!({
            "id": "1",
            "surfaceAds": [1],
            "homepageAds": [2],
            "promoModals": [3],
            "ads": [4],
            "preroll": {"countdownSec": 7}
        });
        strip_detail_ads(&mut detail);
        for key in ["surfaceAds", "homepageAds", "promoModals", "ads"] {
            assert!(detail.get(key).is_none());
        }
        strip_play_info_ads(&mut detail);
        assert!(detail.get("preroll").is_none());
        assert_eq!(detail["id"], json!("1"));
    }

    #[test]
    fn homepage_deser_from_stripped_fixture() {
        let mut raw = json!({
            "ads": [],
            "promoModals": [],
            "above": [{
                "id": "sec-1",
                "type": "featured",
                "title": "Featured",
                "slug": "featured",
                "showAds": true,
                "adIds": ["x"],
                "data": [{
                    "id": "wrap-1",
                    "contentType": "tv_series",
                    "content": {
                        "id": "c1", "title": "Show", "slug": "show",
                        "voteAverage": "8.1", "firstAirDate": "2024-01-01"
                    }
                }]
            }],
            "below": [{
                "id": "sec-2", "type": "latest_episodes", "title": "",
                "showAds": true, "adIds": ["y"],
                "data": [{
                    "id": "ep1", "name": "Episode One", "episodeNumber": 1,
                    "voteAverage": "0.00", "hasVideo": true,
                    "season": {"seasonNumber": 2},
                    "series": {"title": "Show", "slug": "show", "firstAirDate": "2024-01-01"},
                    "contentType": "episode"
                }]
            }]
        });
        strip_homepage_ads(&mut raw);
        let home: HomepageData = serde_json::from_value(raw).unwrap();
        assert_eq!(home.above.len(), 1);
        assert!(!home.above[0].show_ads);
        assert_eq!(home.above[0].data[0].title, "Show");
        assert_eq!(home.below[0].data[0].series_title.as_deref(), Some("Show"));
        assert_eq!(home.below[0].data[0].season_number, Some(2));
    }

    #[test]
    fn mock_homepage_over_winhttp() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body = r#"{"ads":[{"id":"a"}],"promoModals":[],"above":[{"id":"1","type":"featured","title":"Featured","adIds":["a"],"showAds":true,"data":[{"contentType":"movie","content":{"id":"m1","title":"Mock Movie","voteAverage":"7.5"}}]}],"below":[]}"#;
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            loop {
                let n = stream.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let req = String::from_utf8_lossy(&buf);
            assert!(req.starts_with("GET /api/homepage "), "unexpected request: {req}");
            assert!(req.to_ascii_lowercase().contains("user-agent: idlix-windows/0.7.27"));
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        });

        let client = GuestClient::with_base(format!("http://{addr}/api"));
        let home = client.homepage().unwrap();
        assert_eq!(home.above.len(), 1);
        assert_eq!(home.above[0].title, "Featured");
        assert!(!home.above[0].show_ads);
        assert_eq!(home.above[0].data[0].title, "Mock Movie");
        assert_eq!(home.above[0].data[0].id, "m1");
        server.join().unwrap();
    }

    #[test]
    fn resolve_stream_passes_gate_site_key() {
        use std::sync::{Arc, Mutex};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let responses = [
                r#"{"kind":"gate","gateToken":"g1","verification":{"action":"play","siteKey":"0xSITE"}}"#,
                r#"{"kind":"pentos","claim":"c1","renewalToken":"r1"}"#,
                r#"{"url":"https://cdn.example/master.m3u8?t=abc","subtitles":[],"preferredHeights":[1080]}"#,
            ];
            let mut claim_body = String::new();
            for (i, body) in responses.iter().enumerate() {
                let (mut stream, _) = listener.accept().unwrap();
                let mut raw = Vec::new();
                let mut tmp = [0u8; 4096];
                let header_end;
                loop {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        header_end = raw.len();
                        break;
                    }
                    raw.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = pos + 4;
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
                let cl = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                while raw.len() < header_end + cl {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&tmp[..n]);
                }
                if i == 0 {
                    assert!(head.starts_with("GET /api/watch/play-info/movie/42 "), "{head}");
                } else if i == 1 {
                    assert!(head.starts_with("POST /api/watch/session/claim "), "{head}");
                    claim_body = String::from_utf8_lossy(&raw[header_end..]).to_string();
                } else {
                    assert!(head.starts_with("POST /api/watch/session/redeem "), "{head}");
                }
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
            claim_body
        });

        let client = GuestClient::with_base(format!("http://{addr}/api"));
        let seen: Arc<Mutex<Vec<(String, Option<String>)>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_cb = Arc::clone(&seen);
        let resolved = client
            .resolve_stream_with_site_key(
                "movie",
                "42",
                None,
                &move |action, site_key| {
                    seen_cb
                        .lock()
                        .unwrap()
                        .push((action.to_string(), site_key.map(str::to_string)));
                    Some("tok123".to_string())
                },
                None,
            )
            .unwrap();
        assert_eq!(resolved.url, "https://cdn.example/master.m3u8?t=abc");
        assert_eq!(
            *seen.lock().unwrap(),
            vec![("play".to_string(), Some("0xSITE".to_string()))]
        );
        let claim_body = server.join().unwrap();
        assert!(claim_body.contains("\"verificationToken\":\"tok123\""), "{claim_body}");

        // Legacy wrapper still works and ignores siteKey.
        let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let server2 = std::thread::spawn(move || {
            for body in [
                r#"{"kind":"gate","gateToken":"g1","verification":{"action":"play","siteKey":"0xSITE"}}"#,
                r#"{"kind":"pentos","claim":"c1"}"#,
                r#"{"url":"https://cdn.example/master.m3u8?t=abc"}"#,
            ] {
                let (mut stream, _) = listener2.accept().unwrap();
                let mut tmp = [0u8; 4096];
                let _ = stream.read(&mut tmp);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        let client2 = GuestClient::with_base(format!("http://{addr2}/api"));
        let legacy = client2
            .resolve_stream("movie", "42", None, &|action| {
                (action == "play").then(|| "tok123".to_string())
            }, None)
            .unwrap();
        assert_eq!(legacy.url, "https://cdn.example/master.m3u8?t=abc");
        server2.join().unwrap();
    }

    #[test]
    fn season_episodes_parses_nested_and_flat_shape() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let bodies = [
                r#"{"season":{"seasonNumber":1,"episodes":[{"id":"e1","episodeNumber":1,"name":"Nested","hasVideo":true}]}}"#,
                r#"{"episodes":[{"id":"e2","episodeNumber":2,"name":"Flat","hasVideo":false}]}"#,
            ];
            for body in bodies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut tmp = [0u8; 4096];
                let _ = stream.read(&mut tmp);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        let client = GuestClient::with_base(format!("http://{addr}/api"));
        let nested = client.season_episodes("show", 1).unwrap();
        assert_eq!(nested.number(), 1);
        assert_eq!(nested.episodes.len(), 1);
        assert_eq!(nested.episodes[0].id, "e1");
        assert_eq!(nested.episodes[0].name, "Nested");
        assert!(nested.episodes[0].has_video);

        let flat = client.season_episodes("show", 2).unwrap();
        assert_eq!(flat.number(), 2);
        assert_eq!(flat.episodes.len(), 1);
        assert_eq!(flat.episodes[0].id, "e2");
        assert!(!flat.episodes[0].has_video);
        server.join().unwrap();
    }

    #[test]
    fn url_parse_and_percent_helpers() {
        let p = http::parse_url("https://api.idlixku.com/api/movies?page=1").unwrap();
        assert!(p.secure);
        assert_eq!(p.host, "api.idlixku.com");
        assert_eq!(p.port, 443);
        assert_eq!(p.path, "/api/movies?page=1");
        let p2 = http::parse_url("http://127.0.0.1:8080/x").unwrap();
        assert!(!p2.secure);
        assert_eq!(p2.port, 8080);
        assert_eq!(p2.path, "/x");
        assert!(http::parse_url("ftp://x/y").is_err());
        assert_eq!(http::percent_encode_component("a b/c?t=1"), "a%20b%2Fc%3Ft%3D1");
        assert_eq!(http::percent_decode("a%20b%2Fc+d"), "a b/c d");
    }

    #[test]
    #[ignore = "live network smoke test"]
    fn live_homepage_smoke() {
        let client = GuestClient::new();
        let home = client.homepage().expect("live homepage should load");
        assert!(
            !home.above.is_empty() || !home.below.is_empty(),
            "live homepage had no sections"
        );
        for sec in home.sections() {
            assert!(!sec.show_ads);
        }
        let movies = client
            .movies(1, 2, "popular", None, None, None, None)
            .expect("live movies should load");
        assert!(!movies.data.is_empty());
        assert!(movies.pagination.total > 0);
    }
}
