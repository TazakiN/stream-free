"""Local HLS feeder: rewrites upstream playlists and streams segments to libmpv.

The upstream CDN expects the redeem token as a query parameter on every
playlist and segment request, and frequently disguises HLS playlists/segments
with decoy extensions (.json, .webp, .jpg, .png, .css, .js) or fake image
headers. This loopback server:
  - Adds the redeem token strictly on recorded stream origins,
  - Rewrites playlist/segment URLs to clean local paths (.m3u8, .ts, .mp4, .key)
    so FFmpeg never misidentifies video segments as image2/webp,
  - Normalizes decoy Content-Types and strips verified fake image headers
    prepended before MPEG-TS sync packets (0x47) or fMP4 boxes while preserving
    valid ID3-tagged TS segments,
  - Buffers normal-sized segments with full retry + backoff on CDN timeouts,
    mid-body disconnects, short reads, and 429/5xx errors so libmpv never
    receives truncated/broken chunks,
  - Enforces a 20s idle TTL on pooled keep-alive TLS sockets to eliminate
    stale RemoteDisconnected / BrokenPipe errors,
  - Notifies the player on upstream 401/403 so expired stream tokens recover
    automatically without interrupting viewing.
"""

import http.client
import http.server
import os
import queue
import random
import re
import secrets
import socket
import socketserver
import ssl
import struct
import threading
import time
import urllib.parse
import zlib

from . import api, store

UA = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/131 Safari/537.36"
REFERER = api.WEB_ORIGIN.rstrip("/") + "/"
CHUNK_SIZE = 65536
MAX_REDIRECTS = 5
MAX_POOL_PER_ORIGIN = 8
POOL_IDLE_TTL_S = 20.0
UPSTREAM_TIMEOUT_S = 20.0
MAX_UPSTREAM_ATTEMPTS = 4
MAX_LOG_BYTES = 512 * 1024
MAX_PLAYLIST_BYTES = 8 * 1024 * 1024
MAX_BUFFERED_SEGMENT_BYTES = 6 * 1024 * 1024
MAX_CAMOUFLAGE_SCAN = 4096
RECOVERY_INTERVAL_MS = 5000

_REDIRECT_CODES = {301, 302, 303, 307, 308}
_RETRYABLE_HTTP_CODES = {408, 425, 429, 500, 502, 503, 504}
_AUTH_EXPIRED_CODES = {401, 403}
_URI_RE = re.compile(r'URI="([^"]+)"')
_RES_RE = re.compile(r'RESOLUTION=(\d+)x(\d+)')
_BW_RE = re.compile(r'BANDWIDTH=(\d+)')
_QUALITY_RUNGS = (240, 360, 480, 720, 1080, 1440, 2160)
_MP4_BOXES = (b"ftyp", b"styp", b"moof", b"moov", b"sidx")
_DECOY_CT_PREFIXES = (
    "image/",
    "text/",
    "application/javascript",
    "application/x-javascript",
    "application/json",
    "application/octet-stream",
)
_SSL_CTX = ssl.create_default_context()


def normalize_quality_height(width, height, bandwidth=0):
    """Map widescreen/cinemascope (e.g. 1280x544, 640x272) to standard quality tiers (720, 360)."""
    w = int(width or 0)
    h = int(height or 0)
    if w > 0 or h > 0:
        eff = max(h, int(round(w * 9.0 / 16.0)))
        nearest = min(_QUALITY_RUNGS, key=lambda r: abs(r - eff))
        if abs(nearest - eff) <= max(40, int(nearest * 0.16)):
            return nearest
        return eff
    bw = int(bandwidth or 0)
    if bw >= 5_000_000:
        return 1080
    if bw >= 1_800_000:
        return 720
    if bw >= 900_000:
        return 480
    if bw > 0:
        return 360
    return 0


def _strip_bom(raw):
    if raw.startswith(b"\xef\xbb\xbf"):
        return raw[3:]
    return raw


def _is_extm3u(raw):
    return _strip_bom(raw).lstrip().startswith(b"#EXTM3U")


def find_mpegts_sync_offset(data):
    """Return byte offset of verified 188-byte MPEG-TS packet alignment, or -1.

    Preserves valid ID3-prefixed HLS TS segments (offset 0) and requires at
    least 3 consecutive 0x47 sync bytes at 188-byte intervals (4 when enough
    bytes exist) so encrypted/random payloads never false-match.
    """
    n = len(data)
    if n >= 10 and data[:3] == b"ID3":
        # Valid ID3v2 timed-metadata header natively parsed by FFmpeg's mpegts/hls demuxer.
        return 0
    if n < 377:
        return 0 if (n >= 189 and data[0] == 0x47 and data[188] == 0x47) else -1
    if data[0] == 0x47 and data[188] == 0x47 and data[376] == 0x47:
        return 0
    limit = min(MAX_CAMOUFLAGE_SCAN, n - 377)
    pos = 1
    while pos <= limit:
        idx = data.find(0x47, pos, limit + 1)
        if idx < 0:
            break
        if data[idx + 188] == 0x47 and data[idx + 376] == 0x47:
            if idx + 564 >= n or data[idx + 564] == 0x47:
                return idx
        pos = idx + 1
    return -1


def find_fmp4_box_offset(data):
    """Return byte offset of a verified fMP4 box (ftyp/styp/moof/moov/sidx), or -1."""
    n = len(data)
    if n < 12:
        return -1
    if data[4:8] in _MP4_BOXES:
        size = struct.unpack(">I", data[:4])[0]
        if 8 <= size <= n or size == 0 or size == 1:
            return 0
    limit = min(MAX_CAMOUFLAGE_SCAN, n - 8)
    for box in (b"ftyp", b"styp", b"moof"):
        pos = 4
        while pos <= limit:
            idx = data.find(box, pos, limit + 4)
            if idx < 4:
                break
            off = idx - 4
            size = struct.unpack(">I", data[off : off + 4])[0]
            if 8 <= size <= max(n - off, 65536):
                return off
            pos = idx + 4
    return -1


def inspect_segment_chunk(first, upstream_ct, allow_strip=True, kind="s"):
    """Determine (normalized_content_type, strip_offset) for a media segment chunk."""
    ct_low = (upstream_ct or "").split(";", 1)[0].strip().lower()
    if kind == "m":
        if allow_strip and first:
            mp4_off = find_fmp4_box_offset(first)
            if mp4_off >= 0:
                return "video/mp4", mp4_off
        return "video/mp4", 0
    if first:
        mp4_off = find_fmp4_box_offset(first)
        if mp4_off == 0 or (allow_strip and mp4_off > 0):
            return "video/mp4", mp4_off if allow_strip else 0
    if allow_strip and first:
        ts_off = find_mpegts_sync_offset(first)
        if ts_off >= 0:
            return "video/mp2t", ts_off
    if not ct_low or any(ct_low.startswith(p) for p in _DECOY_CT_PREFIXES):
        return "video/mp2t", 0
    return upstream_ct, 0


def _is_playlist_hint(url, content_type):
    ct = (content_type or "").lower()
    if "mpegurl" in ct or "x-mpegurl" in ct:
        return True
    path = urllib.parse.urlparse(url).path.lower()
    return path.endswith(".m3u8") or path.endswith(".m3u")


def _extract_raw_param(query, name):
    for part in (query or "").split("&"):
        if not part:
            continue
        k, sep, v = part.partition("=")
        if sep and k == name:
            return v
    return ""


def _append_token_params(url, raw_token):
    """Append t & pm query params without re-encoding existing signed params."""
    if not raw_token:
        return url
    parsed = urllib.parse.urlparse(url)
    existing_keys = {
        part.partition("=")[0] for part in parsed.query.split("&") if part
    }
    if "t" in existing_keys:
        return url
    extra = f"t={raw_token}&pm=browser"
    new_query = f"{parsed.query}&{extra}" if parsed.query else extra
    return urllib.parse.urlunparse(parsed._replace(query=new_query))


def _read_bounded(resp, limit=MAX_PLAYLIST_BYTES, prefix=b""):
    chunks = [prefix] if prefix else []
    total = len(prefix)
    while total < limit:
        chunk = resp.read(min(CHUNK_SIZE, limit - total + 1))
        if not chunk:
            break
        chunks.append(chunk)
        total += len(chunk)
        if total > limit:
            raise ValueError(f"Response exceeds {limit} bytes limit")
    return b"".join(chunks)


def _decompress_bounded(raw, encoding, limit=MAX_PLAYLIST_BYTES):
    enc = (encoding or "").strip().lower()
    if enc == "gzip":
        wbits = 16 + zlib.MAX_WBITS
    elif enc == "deflate":
        wbits = zlib.MAX_WBITS
    else:
        return raw
    try:
        decomp = zlib.decompressobj(wbits)
        out = decomp.decompress(raw, limit + 1)
    except zlib.error:
        if enc == "deflate":
            decomp = zlib.decompressobj(-zlib.MAX_WBITS)
            out = decomp.decompress(raw, limit + 1)
        else:
            raise
    if len(out) > limit or decomp.unconsumed_tail:
        raise ValueError(f"Decompressed payload exceeds {limit} bytes limit")
    tail = decomp.flush(limit - len(out) + 1)
    if len(out) + len(tail) > limit:
        raise ValueError(f"Decompressed payload exceeds {limit} bytes limit")
    return out + tail


class _RetryableFetchError(Exception):
    """Internal signal that a buffered upstream attempt should be retried."""


class Feeder:
    def __init__(
        self,
        master_url,
        on_qualities=None,
        preferred_quality=0,
        on_auth_expired=None,
    ):
        self.master_url = master_url
        parsed = urllib.parse.urlparse(master_url)
        self.token = _extract_raw_param(parsed.query, "t")
        master_host = (parsed.hostname or "").lower()
        self._stream_origins = {master_host} if master_host else set()
        self._origins_lock = threading.Lock()
        self.session_token = secrets.token_hex(8)
        self._prefix = f"/g{self.session_token}"
        self._master_path = f"{self._prefix}/master.m3u8"
        self._proxy_path = f"{self._prefix}/f"
        self._routes_lock = threading.Lock()
        self._routes = {}  # id_str -> (absolute_url, inject_token, kind)
        self._routes_rev = {}  # (absolute_url, inject_token, kind) -> path
        self._next_route_id = 0
        self.on_qualities = on_qualities
        self.on_auth_expired = on_auth_expired
        self._auth_expired_reported = False
        self._auth_lock = threading.Lock()
        self._preferred_quality = max(0, int(preferred_quality or 0))
        self.qualities = []
        self.quality = 0
        self._qualities_reported = False
        self._server = None
        self._thread = None
        self.port = None
        self._closing = threading.Event()
        self._pool = {}  # (scheme, host, port) -> queue.LifoQueue(maxsize=MAX_POOL_PER_ORIGIN) of (conn, ts)
        self._pool_lock = threading.Lock()
        self._all_conns = set()
        self._conns_lock = threading.Lock()
        self._log_lock = threading.Lock()

    def _notify_auth_expired(self, status):
        with self._auth_lock:
            if self._auth_expired_reported or self._closing.is_set():
                return
            self._auth_expired_reported = True
        if callable(self.on_auth_expired):
            try:
                self.on_auth_expired(int(status))
            except Exception:
                pass

    def start(self):
        feeder = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def do_GET(self):
                self._serve(send_body=True)

            def do_HEAD(self):
                self._serve(send_body=False)

            def _serve(self, send_body):
                if feeder._closing.is_set():
                    self.close_connection = True
                    return
                parsed = urllib.parse.urlparse(self.path)
                is_master = parsed.path == feeder._master_path
                inject_token = True
                kind = "s"
                target = ""

                if is_master:
                    target = feeder.master_url
                    kind = "p"
                elif parsed.path == feeder._proxy_path:
                    qs = urllib.parse.parse_qs(parsed.query)
                    target = qs.get("u", [""])[0]
                    if qs.get("nt", ["0"])[0] == "1":
                        inject_token = False
                        kind = "sub"
                elif parsed.path.startswith(feeder._prefix + "/"):
                    rest = parsed.path[len(feeder._prefix) + 1 :]
                    parts = rest.split("/", 1)
                    if len(parts) == 2:
                        _route_kind, leaf = parts
                        rid = leaf.split(".", 1)[0]
                        entry = feeder._resolve_route(rid)
                        if entry is not None:
                            target, inject_token, kind = entry
                        else:
                            self._send_simple(404, b"Unknown resource")
                            return
                    else:
                        self._send_simple(404, b"Not found")
                        return
                else:
                    self._send_simple(404, b"Not found")
                    return

                if not target:
                    self._send_simple(404, b"Missing target")
                    return
                target_scheme = urllib.parse.urlparse(target).scheme.lower()
                if target_scheme not in ("http", "https"):
                    self._send_simple(400, b"Unsupported scheme")
                    return

                req_headers = {
                    "User-Agent": UA,
                    "Referer": REFERER,
                    "Accept-Encoding": "identity",
                }
                likely_playlist = is_master or kind == "p" or _is_playlist_hint(target, "")
                range_hdr = self.headers.get("Range")
                if range_hdr and not likely_playlist:
                    req_headers["Range"] = range_hdr

                if not send_body:
                    self._serve_head(target, req_headers, inject_token, is_master, kind)
                    return

                # Buffered retry path: handles playlists, keys, subtitles, and normal-sized
                # HLS segments (<= 6 MiB) with full retry on mid-body timeouts/drops/5xx.
                last_exc = None
                for attempt in range(MAX_UPSTREAM_ATTEMPTS):
                    if feeder._closing.is_set():
                        self.close_connection = True
                        return
                    if attempt > 0:
                        delay = min(1.5, 0.25 * (2 ** (attempt - 1))) + random.uniform(0.0, 0.12)
                        if feeder._closing.wait(delay):
                            self.close_connection = True
                            return

                    resp = None
                    conn = None
                    conn_key = None
                    reusable = False
                    headers_sent = False
                    try:
                        resp, final_url, conn, conn_key = feeder._open_upstream(
                            target,
                            method="GET",
                            headers=req_headers,
                            inject_token=inject_token,
                            prefer_pool=(attempt == 0),
                        )
                        status = resp.status
                        if status in _RETRYABLE_HTTP_CODES and attempt + 1 < MAX_UPSTREAM_ATTEMPTS:
                            try:
                                resp.read(8192)
                            except Exception:
                                pass
                            raise _RetryableFetchError(f"HTTP {status}")
                        if status in _AUTH_EXPIRED_CODES and inject_token and kind in ("p", "s", "m", "k"):
                            feeder._log(f"upstream auth HTTP {status} for {final_url[:120]}")
                            feeder._notify_auth_expired(status)
                        elif status >= 400:
                            feeder._log(f"upstream HTTP {status} for {final_url[:120]}")

                        content_type = resp.getheader("Content-Type") or "application/octet-stream"
                        content_enc = (resp.getheader("Content-Encoding") or "").lower()
                        cl_raw = resp.getheader("Content-Length")
                        expected_cl = None
                        if cl_raw is not None:
                            try:
                                expected_cl = int(cl_raw)
                            except ValueError:
                                expected_cl = None

                        is_playlist = is_master or kind == "p" or _is_playlist_hint(final_url, content_type)

                        # 1. Playlists (always buffered & rewritten)
                        if is_playlist:
                            raw = _read_bounded(resp, MAX_PLAYLIST_BYTES)
                            if expected_cl is not None and len(raw) < expected_cl:
                                raise _RetryableFetchError(
                                    f"short playlist read ({len(raw)}/{expected_cl})"
                                )
                            reusable = True
                            if content_enc in ("gzip", "deflate") and raw:
                                try:
                                    raw = _decompress_bounded(raw, content_enc, MAX_PLAYLIST_BYTES)
                                except ValueError:
                                    self._send_simple(502, b"Decompressed playlist too large")
                                    return
                                except Exception:
                                    pass
                            if _is_extm3u(raw):
                                text = _strip_bom(raw).decode("utf-8", "replace")
                                if is_master:
                                    text = feeder._process_master(text, final_url)
                                else:
                                    text = feeder._rewrite(text, final_url)
                                body = text.encode("utf-8")
                                out_ct = "application/vnd.apple.mpegurl"
                                out_status = 200 if status == 206 else status
                            else:
                                body = raw
                                out_ct = content_type
                                out_status = status
                            self._write_buffered_response(
                                out_status, out_ct, body, resp, strip_off=0
                            )
                            return

                        # 2. Peek first chunk (handles disguised playlists & gzipped payloads)
                        first = resp.read(CHUNK_SIZE)
                        if expected_cl is not None and expected_cl > 0 and not first:
                            raise _RetryableFetchError("empty response body")

                        if content_enc in ("gzip", "deflate") and first:
                            raw = _read_bounded(resp, MAX_PLAYLIST_BYTES, prefix=first)
                            if expected_cl is not None and len(raw) < expected_cl:
                                raise _RetryableFetchError(
                                    f"short compressed read ({len(raw)}/{expected_cl})"
                                )
                            reusable = True
                            try:
                                raw = _decompress_bounded(raw, content_enc, MAX_PLAYLIST_BYTES)
                            except ValueError:
                                self._send_simple(502, b"Compressed response too large")
                                return
                            except Exception:
                                pass
                            if _is_extm3u(raw):
                                text = _strip_bom(raw).decode("utf-8", "replace")
                                text = feeder._rewrite(text, final_url)
                                body = text.encode("utf-8")
                                self._write_buffered_response(
                                    200 if status == 206 else status,
                                    "application/vnd.apple.mpegurl",
                                    body,
                                    resp,
                                    strip_off=0,
                                )
                                return
                            out_ct = content_type
                            strip_off = 0
                            if kind in ("s", "m"):
                                allow_strip = (not range_hdr) or range_hdr.strip().lower().startswith("bytes=0-")
                                out_ct, strip_off = inspect_segment_chunk(
                                    raw, content_type, allow_strip=allow_strip, kind=kind
                                )
                                if strip_off > 0:
                                    raw = raw[strip_off:]
                            self._write_buffered_response(
                                200 if status == 206 else status,
                                out_ct,
                                raw,
                                resp,
                                strip_off=strip_off,
                            )
                            return

                        if _is_extm3u(first):
                            raw = _read_bounded(resp, MAX_PLAYLIST_BYTES, prefix=first)
                            if expected_cl is not None and len(raw) < expected_cl:
                                raise _RetryableFetchError(
                                    f"short disguised playlist read ({len(raw)}/{expected_cl})"
                                )
                            reusable = True
                            text = _strip_bom(raw).decode("utf-8", "replace")
                            if is_master:
                                text = feeder._process_master(text, final_url)
                            else:
                                text = feeder._rewrite(text, final_url)
                            body = text.encode("utf-8")
                            self._write_buffered_response(
                                200 if status == 206 else status,
                                "application/vnd.apple.mpegurl",
                                body,
                                resp,
                                strip_off=0,
                            )
                            return

                        # 3. Binary media / key / subtitle: buffer up to MAX_BUFFERED_SEGMENT_BYTES
                        # so mid-body CDN stalls & short reads retry transparently before writing to mpv!
                        can_buffer_fully = (
                            expected_cl is None or expected_cl <= MAX_BUFFERED_SEGMENT_BYTES
                        )
                        chunks = [first] if first else []
                        total_read = len(first)
                        finished_body = False
                        if can_buffer_fully:
                            while not feeder._closing.is_set():
                                if total_read >= MAX_BUFFERED_SEGMENT_BYTES:
                                    break
                                chunk = resp.read(CHUNK_SIZE)
                                if not chunk:
                                    finished_body = True
                                    break
                                chunks.append(chunk)
                                total_read += len(chunk)

                            if finished_body:
                                if expected_cl is not None and total_read < expected_cl:
                                    raise _RetryableFetchError(
                                        f"short segment read ({total_read}/{expected_cl})"
                                    )
                                reusable = (resp.getheader("Connection") or "").lower() != "close"
                                body = b"".join(chunks)
                                out_ct = content_type
                                strip_off = 0
                                if kind in ("s", "m"):
                                    allow_strip = (not range_hdr) or range_hdr.strip().lower().startswith("bytes=0-")
                                    out_ct, strip_off = inspect_segment_chunk(
                                        body, content_type, allow_strip=allow_strip, kind=kind
                                    )
                                    if strip_off > 0:
                                        body = body[strip_off:]
                                self._write_buffered_response(
                                    status, out_ct, body, resp, strip_off=strip_off
                                )
                                return

                        # 4. Large segment (> 6 MiB): stream remaining chunks straight through
                        prefix = b"".join(chunks)
                        out_ct = content_type
                        strip_off = 0
                        if kind in ("s", "m"):
                            allow_strip = (not range_hdr) or range_hdr.strip().lower().startswith("bytes=0-")
                            out_ct, strip_off = inspect_segment_chunk(
                                prefix, content_type, allow_strip=allow_strip, kind=kind
                            )
                            if strip_off > 0:
                                prefix = prefix[strip_off:]

                        headers_sent = True
                        self.send_response(status)
                        self.send_header("Content-Type", out_ct)
                        use_close = expected_cl is None
                        if expected_cl is not None:
                            self.send_header("Content-Length", str(max(0, expected_cl - strip_off)))
                        else:
                            self.send_header("Connection", "close")
                            self.close_connection = True
                        for h in ("Accept-Ranges", "Content-Range", "Cache-Control"):
                            if strip_off > 0 and h == "Content-Range":
                                continue
                            v = resp.getheader(h)
                            if v:
                                self.send_header(h, v)
                        self.end_headers()
                        if prefix:
                            self.wfile.write(prefix)
                        eof = False
                        while not feeder._closing.is_set():
                            chunk = resp.read(CHUNK_SIZE)
                            if not chunk:
                                eof = True
                                break
                            self.wfile.write(chunk)
                        if eof and not use_close and (resp.getheader("Connection") or "").lower() != "close":
                            reusable = True
                        if use_close:
                            self.close_connection = True
                        return

                    except (BrokenPipeError, ConnectionResetError) as exc:
                        if headers_sent:
                            # Local client (libmpv) disconnected (seek/stop) — stop immediately.
                            self.close_connection = True
                            reusable = False
                            return
                        last_exc = exc
                        reusable = False
                    except (
                        _RetryableFetchError,
                        http.client.HTTPException,
                        socket.timeout,
                        TimeoutError,
                        ssl.SSLError,
                        OSError,
                    ) as exc:
                        last_exc = exc
                        reusable = False
                        if headers_sent:
                            self.close_connection = True
                            return
                    except Exception as exc:
                        last_exc = exc
                        reusable = False
                        if headers_sent:
                            self.close_connection = True
                            return
                        break
                    finally:
                        if resp is not None:
                            try:
                                resp.close()
                            except Exception:
                                pass
                        if conn is not None:
                            if reusable and conn_key is not None and not feeder._closing.is_set():
                                feeder._release_conn(conn_key, conn)
                            else:
                                feeder._drop_conn(conn)

                feeder._log(f"upstream error for {target[:120]}: {last_exc}")
                if not feeder._closing.is_set():
                    self._send_simple(502, b"Upstream fetch failed")
                else:
                    self.close_connection = True

            def _serve_head(self, target, req_headers, inject_token, is_master, kind):
                resp = None
                conn = None
                conn_key = None
                reusable = False
                try:
                    resp, final_url, conn, conn_key = feeder._open_upstream(
                        target,
                        method="HEAD",
                        headers=req_headers,
                        inject_token=inject_token,
                        prefer_pool=True,
                    )
                    status = resp.status
                    content_type = resp.getheader("Content-Type") or "application/octet-stream"
                    is_playlist = is_master or kind == "p" or _is_playlist_hint(final_url, content_type)
                    out_ct = content_type
                    if is_playlist:
                        out_ct = "application/vnd.apple.mpegurl"
                    elif kind in ("s", "m"):
                        out_ct, _ = inspect_segment_chunk(
                            b"", content_type, allow_strip=False, kind=kind
                        )
                    self.send_response(status)
                    self.send_header("Content-Type", out_ct)
                    cl = resp.getheader("Content-Length")
                    if cl and not is_playlist:
                        self.send_header("Content-Length", cl)
                    for h in ("Accept-Ranges", "Content-Range", "Cache-Control"):
                        v = resp.getheader(h)
                        if v:
                            self.send_header(h, v)
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.close_connection = True
                    resp.read()
                    reusable = True
                except Exception as exc:
                    feeder._log(f"upstream HEAD error for {target[:120]}: {exc}")
                    if not feeder._closing.is_set():
                        self._send_simple(502, b"Upstream fetch failed")
                    else:
                        self.close_connection = True
                finally:
                    if resp is not None:
                        try:
                            resp.close()
                        except Exception:
                            pass
                    if conn is not None:
                        if reusable and conn_key is not None and not feeder._closing.is_set():
                            feeder._release_conn(conn_key, conn)
                        else:
                            feeder._drop_conn(conn)

            def _write_buffered_response(self, status, content_type, body, resp, strip_off=0):
                try:
                    self.send_response(status)
                    self.send_header("Content-Type", content_type)
                    self.send_header("Content-Length", str(len(body)))
                    for h in ("Accept-Ranges", "Content-Range", "Cache-Control"):
                        if strip_off > 0 and h == "Content-Range":
                            continue
                        v = resp.getheader(h)
                        if v:
                            self.send_header(h, v)
                    self.end_headers()
                    if body:
                        self.wfile.write(body)
                except (BrokenPipeError, ConnectionResetError, OSError):
                    self.close_connection = True

            def _send_simple(self, code, body):
                try:
                    self.send_response(code)
                    self.send_header("Content-Type", "text/plain")
                    self.send_header("Content-Length", str(len(body)))
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(body)
                except (BrokenPipeError, ConnectionResetError, OSError):
                    pass
                self.close_connection = True

        class Server(socketserver.ThreadingTCPServer):
            allow_reuse_address = True
            daemon_threads = True
            request_queue_size = 64

            def handle_error(self, request, client_address):
                # Suppress noisy tracebacks when libmpv drops connections on seek/stop.
                pass

        self._server = Server(("127.0.0.1", 0), Handler)
        self.port = self._server.server_address[1]
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()
        return self.port

    def stop(self):
        self._closing.set()
        srv = self._server
        self._server = None
        if srv is not None:
            def _shutdown():
                try:
                    srv.shutdown()
                    srv.server_close()
                except Exception:
                    pass
            threading.Thread(target=_shutdown, daemon=True).start()
        with self._pool_lock:
            queues = list(self._pool.values())
            self._pool.clear()
        for q in queues:
            while True:
                try:
                    item = q.get_nowait()
                except queue.Empty:
                    break
                c = item[0] if isinstance(item, tuple) else item
                try:
                    c.close()
                except Exception:
                    pass
        with self._conns_lock:
            conns = list(self._all_conns)
            self._all_conns.clear()
        for conn in conns:
            try:
                conn.close()
            except Exception:
                pass

    @property
    def url(self):
        return f"http://127.0.0.1:{self.port}{self._master_path}"

    def set_quality(self, height):
        try:
            self.quality = max(0, int(height or 0))
        except Exception:
            self.quality = 0

    def proxy_url(self, absolute_url, inject_token=False):
        """Return a local feeder URL that fetches absolute_url with headers.

        External subtitles default to inject_token=False so the stream token is
        never leaked to third-party subtitle hosts.
        """
        ext = ".vtt"
        low_path = urllib.parse.urlparse(absolute_url).path.lower()
        for candidate in (".vtt", ".srt", ".ass", ".ssa", ".sub"):
            if low_path.endswith(candidate):
                ext = candidate
                break
        return self._register_route(
            absolute_url, inject_token=inject_token, kind="sub", ext=ext
        )

    def _register_route(self, absolute_url, inject_token=True, kind="s", ext=".ts"):
        key = (absolute_url, bool(inject_token), kind)
        with self._routes_lock:
            existing = self._routes_rev.get(key)
            if existing is not None:
                return f"http://127.0.0.1:{self.port}{existing}"
            self._next_route_id += 1
            rid = str(self._next_route_id)
            path = f"{self._prefix}/{kind}/{rid}{ext}"
            self._routes[rid] = (absolute_url, bool(inject_token), kind)
            self._routes_rev[key] = path
        return f"http://127.0.0.1:{self.port}{path}"

    def _resolve_route(self, rid):
        with self._routes_lock:
            return self._routes.get(rid)

    def _is_stream_origin(self, hostname):
        if not hostname:
            return False
        host = hostname.lower()
        with self._origins_lock:
            return host in self._stream_origins

    def _record_stream_origin(self, absolute_url):
        host = (urllib.parse.urlparse(absolute_url).hostname or "").lower()
        if host:
            with self._origins_lock:
                self._stream_origins.add(host)

    def _make_conn(self, scheme, host, port):
        if scheme == "https":
            conn = http.client.HTTPSConnection(
                host, port or 443, timeout=UPSTREAM_TIMEOUT_S, context=_SSL_CTX
            )
        else:
            conn = http.client.HTTPConnection(host, port or 80, timeout=UPSTREAM_TIMEOUT_S)
        with self._conns_lock:
            self._all_conns.add(conn)
        return conn

    def _acquire_conn(self, key):
        now = time.monotonic()
        with self._pool_lock:
            q = self._pool.get(key)
        if q is not None:
            while True:
                try:
                    conn, released_at = q.get_nowait()
                except queue.Empty:
                    break
                if (now - released_at) <= POOL_IDLE_TTL_S and conn.sock is not None:
                    return conn
                self._drop_conn(conn)
        return self._make_conn(*key)

    def _release_conn(self, key, conn):
        if conn is None or self._closing.is_set() or conn.sock is None:
            self._drop_conn(conn)
            return
        with self._pool_lock:
            q = self._pool.get(key)
            if q is None:
                q = queue.LifoQueue(maxsize=MAX_POOL_PER_ORIGIN)
                self._pool[key] = q
        try:
            q.put_nowait((conn, time.monotonic()))
        except queue.Full:
            self._drop_conn(conn)

    def _drop_conn(self, conn):
        if conn is None:
            return
        try:
            conn.close()
        except Exception:
            pass
        with self._conns_lock:
            self._all_conns.discard(conn)

    def _open_upstream(
        self, url, method="GET", headers=None, inject_token=True, prefer_pool=True
    ):
        current = url
        hdrs = dict(headers or {})
        hdrs.setdefault("Connection", "keep-alive")
        for _ in range(MAX_REDIRECTS + 1):
            parsed_cur = urllib.parse.urlparse(current)
            if parsed_cur.scheme.lower() not in ("http", "https"):
                raise ValueError("Unsupported redirect scheme")
            allow_token = inject_token and self._is_stream_origin(parsed_cur.hostname)
            final = _append_token_params(current, self.token) if allow_token else current
            parsed = urllib.parse.urlparse(final)
            key = (parsed.scheme.lower(), parsed.hostname, parsed.port)
            target_path = parsed.path or "/"
            if parsed.query:
                target_path += "?" + parsed.query

            resp = None
            conn = None
            for attempt in range(2):
                use_pool = prefer_pool and attempt == 0
                conn = self._acquire_conn(key) if use_pool else self._make_conn(*key)
                try:
                    conn.request(method, target_path, headers=hdrs)
                    resp = conn.getresponse()
                    break
                except (
                    http.client.HTTPException,
                    socket.timeout,
                    TimeoutError,
                    ConnectionError,
                    ssl.SSLError,
                    OSError,
                ):
                    self._drop_conn(conn)
                    conn = None
                    if attempt == 1 or self._closing.is_set():
                        raise

            if resp.status in _REDIRECT_CODES:
                loc = resp.getheader("Location")
                try:
                    resp.read()
                except Exception:
                    pass
                resp.close()
                self._release_conn(key, conn)
                if not loc:
                    raise http.client.HTTPException("Redirect without Location")
                next_url = urllib.parse.urljoin(final, loc)
                if allow_token:
                    self._record_stream_origin(next_url)
                current = next_url
                continue
            return resp, final, conn, key

        raise http.client.HTTPException("Too many redirects")

    def _log(self, msg):
        with self._log_lock:
            try:
                os.makedirs(store.CACHE_DIR, exist_ok=True)
                path = os.path.join(store.CACHE_DIR, "feeder.log")
                if os.path.exists(path) and os.path.getsize(path) >= MAX_LOG_BYTES:
                    os.replace(path, path + ".old")
                with open(path, "a", encoding="utf-8") as f:
                    f.write(msg + "\n")
            except Exception:
                pass

    def _local(self, absolute_url, inject_token=True, kind="s", ext=".ts"):
        return self._register_route(
            absolute_url, inject_token=inject_token, kind=kind, ext=ext
        )

    def _choose_default_quality(self, parsed_q):
        if self._preferred_quality > 0:
            under = [q for q in parsed_q if q <= self._preferred_quality]
            return under[-1] if under else parsed_q[0]
        return parsed_q[-1]

    def _process_master(self, text, base):
        lines = text.splitlines()
        heights = set()
        variants = []
        i = 0
        while i < len(lines):
            line = lines[i].strip()
            if line.startswith("#EXT-X-STREAM-INF:"):
                m = _RES_RE.search(line)
                bm = _BW_RE.search(line)
                w = int(m.group(1)) if m else 0
                raw_h = int(m.group(2)) if m else 0
                bw = int(bm.group(1)) if bm else 0
                q = normalize_quality_height(w, raw_h, bw)
                if q > 0:
                    heights.add(q)
                uri_line = lines[i + 1].strip() if i + 1 < len(lines) else ""
                if uri_line and not uri_line.startswith("#"):
                    variants.append((q, bw, lines[i], lines[i + 1]))
                    i += 2
                    continue
            i += 1

        if heights:
            parsed_q = sorted(heights)
            self.qualities = parsed_q
            if self.quality <= 0:
                self.quality = self._choose_default_quality(parsed_q)
            if not self._qualities_reported and callable(self.on_qualities):
                self._qualities_reported = True
                try:
                    self.on_qualities(list(parsed_q), self.quality)
                except TypeError:
                    try:
                        self.on_qualities(list(parsed_q))
                    except Exception:
                        pass
                except Exception:
                    pass

        # Emit only the selected rendition (highest bitrate for that tier) so mpv
        # immediately streams the chosen quality.
        if self.quality > 0 and variants:
            exact = [v for v in variants if v[0] == self.quality]
            if exact:
                best = max(exact, key=lambda v: v[1])
            else:
                best = min(variants, key=lambda v: (abs((v[0] or 0) - self.quality), -v[1]))
            header_lines = []
            j = 0
            while j < len(lines):
                st = lines[j].strip()
                if st.startswith("#EXT-X-STREAM-INF:"):
                    if j + 1 < len(lines) and not lines[j + 1].strip().startswith("#"):
                        j += 2
                        continue
                else:
                    header_lines.append(lines[j])
                j += 1
            header_lines.append(best[2])
            header_lines.append(best[3])
            text = "\n".join(header_lines)

        return self._rewrite(text, base, is_master=True)

    def _rewrite(self, text, base, is_master=False):
        out = []
        for line in text.splitlines():
            stripped = line.strip()
            if not stripped:
                out.append(line)
                continue
            if stripped.startswith("#"):
                if 'URI="' in line:
                    upper = stripped.upper()
                    if upper.startswith("#EXT-X-KEY") or upper.startswith("#EXT-X-SESSION-KEY"):
                        uri_kind, uri_ext = "k", ".key"
                    elif upper.startswith("#EXT-X-MAP"):
                        uri_kind, uri_ext = "m", ".mp4"
                    else:
                        uri_kind, uri_ext = "p", ".m3u8"

                    def replace_uri(match, uk=uri_kind, ue=uri_ext):
                        raw = match.group(1)
                        absolute = urllib.parse.urljoin(base, raw)
                        self._record_stream_origin(absolute)
                        return f'URI="{self._local(absolute, inject_token=True, kind=uk, ext=ue)}"'

                    line = _URI_RE.sub(replace_uri, line)
                out.append(line)
            else:
                absolute = urllib.parse.urljoin(base, stripped)
                self._record_stream_origin(absolute)
                if is_master:
                    out.append(self._local(absolute, inject_token=True, kind="p", ext=".m3u8"))
                else:
                    out.append(self._local(absolute, inject_token=True, kind="s", ext=".ts"))
        return "\n".join(out)
