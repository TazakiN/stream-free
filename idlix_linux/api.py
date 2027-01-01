"""IDLIX guest API client: catalog, play-info, claim, redeem."""

import http.cookiejar
import json
import math
import os
import threading
import time
import urllib.error
import urllib.parse
import urllib.request

API = "https://api.idlixku.com/api"
WEB_ORIGIN = "https://z4.idlixku.com"
UA = os.environ.get("IDLIX_UA") or "IDLIX-Windows/0.7.27 (Windows NT 10.0; Win64; x64)"
_RETRYABLE_STATUS = {502, 503, 504}
_RETRY_AFTER_CAP_S = 5.0


class ApiError(Exception):
    def __init__(self, status, message):
        super().__init__(message)
        self.status = status
        self.message = message


class CancelledError(Exception):
    """Raised when an in-flight stream resolution is cancelled by the user."""


class _ThreadSafeCookieProcessor(urllib.request.HTTPCookieProcessor):
    """Guards CookieJar reads/writes across concurrent worker threads."""

    def __init__(self, cookiejar, lock):
        super().__init__(cookiejar)
        self._lock = lock

    def http_request(self, request):
        with self._lock:
            return super().http_request(request)

    def http_response(self, request, response):
        with self._lock:
            return super().http_response(request, response)

    https_request = http_request
    https_response = http_response


def _retry_after_delay(headers, fallback):
    if not headers:
        return fallback
    raw = headers.get("Retry-After")
    if not raw:
        return fallback
    try:
        secs = float(str(raw).strip())
        return max(0.1, min(_RETRY_AFTER_CAP_S, secs))
    except (TypeError, ValueError):
        return fallback


def _sleep_cancelable(delay, cancel):
    if cancel is not None:
        if cancel.wait(delay):
            raise CancelledError()
    else:
        time.sleep(delay)


class GuestClient:
    """Talks to the public API as a guest. No account, no login."""

    def __init__(self):
        self._cookie_lock = threading.RLock()
        self.cookies = http.cookiejar.CookieJar()
        self.opener = urllib.request.build_opener(
            _ThreadSafeCookieProcessor(self.cookies, self._cookie_lock)
        )

    def _request(
        self,
        method,
        path,
        body=None,
        headers=None,
        timeout=20,
        retries=0,
        cancel=None,
        retry_429=True,
    ):
        url = path if path.startswith("http") else f"{API}/{path}"
        hdrs = {"User-Agent": UA, "Accept": "application/json"}
        if headers:
            hdrs.update(headers)
        data = None
        if body is not None:
            data = json.dumps(body).encode("utf-8")
            hdrs["Content-Type"] = "application/json"

        last_err = None
        for attempt in range(retries + 1):
            _check_cancel(cancel)
            req = urllib.request.Request(url, data=data, headers=hdrs, method=method)
            try:
                with self.opener.open(req, timeout=timeout) as resp:
                    return resp.status, resp.read()
            except urllib.error.HTTPError as e:
                raw = e.read()
                try:
                    payload = json.loads(raw)
                    msg = (
                        payload.get("error")
                        or payload.get("message")
                        or raw[:200].decode("utf-8", "replace")
                    )
                except Exception:
                    msg = raw[:200].decode("utf-8", "replace")
                err = ApiError(e.code, str(msg))
                is_retryable = e.code in _RETRYABLE_STATUS or (
                    retry_429 and e.code == 429
                )
                if is_retryable and attempt < retries:
                    last_err = err
                    fallback = min(_RETRY_AFTER_CAP_S, 0.5 * (attempt + 1))
                    delay = (
                        _retry_after_delay(e.headers, fallback)
                        if e.code == 429
                        else fallback
                    )
                    _sleep_cancelable(delay, cancel)
                    continue
                raise err from None
            except urllib.error.URLError as e:
                err = ApiError(0, str(e.reason))
                if attempt < retries:
                    last_err = err
                    _sleep_cancelable(min(_RETRY_AFTER_CAP_S, 0.5 * (attempt + 1)), cancel)
                    continue
                raise err from None
            except TimeoutError:
                err = ApiError(0, "Request timed out")
                if attempt < retries:
                    last_err = err
                    _sleep_cancelable(min(_RETRY_AFTER_CAP_S, 0.5 * (attempt + 1)), cancel)
                    continue
                raise err from None
        raise last_err or ApiError(0, "Request failed")

    def get_json(self, path, cancel=None, **kw):
        kw.setdefault("retries", 2)
        _, raw = self._request("GET", path, cancel=cancel, **kw)
        return json.loads(raw)

    def post_json(self, path, body, cancel=None, **kw):
        _, raw = self._request("POST", path, body=body, cancel=cancel, **kw)
        return json.loads(raw)

    # --- catalog ---------------------------------------------------------

    def homepage(self):
        return strip_homepage_ads(self.get_json("homepage"))

    def search(self, query):
        return self.get_json("search?" + urllib.parse.urlencode({"q": query}))

    def search_trending(self):
        return self.get_json("search/trending")

    def trending_top(self, content_type=None, period=None):
        params = {}
        if content_type:
            params["contentType"] = content_type
        if period:
            params["period"] = period
        qs = ("?" + urllib.parse.urlencode(params)) if params else ""
        return self.get_json(f"trending/top{qs}")

    def movie_filter_options(self):
        return self.get_json("movies/filter-options")

    def series_filter_options(self):
        return self.get_json("series/filter-options")

    def movies(
        self,
        page=1,
        limit=24,
        sort="popular",
        genre=None,
        country=None,
        year=None,
        quality=None,
    ):
        params = {"page": int(page), "limit": int(limit)}
        if sort:
            params["sort"] = sort
        if genre:
            params["genre"] = genre
        if country:
            params["country"] = country
        if year:
            params["year"] = year
        if quality:
            params["quality"] = quality
        return self.get_json("movies?" + urllib.parse.urlencode(params))

    def series_list(
        self,
        page=1,
        limit=24,
        sort="popular",
        genre=None,
        country=None,
        year=None,
    ):
        params = {"page": int(page), "limit": int(limit)}
        if sort:
            params["sort"] = sort
        if genre:
            params["genre"] = genre
        if country:
            params["country"] = country
        if year:
            params["year"] = year
        return self.get_json("series?" + urllib.parse.urlencode(params))

    def collections_page(self, cursor=None):
        qs = ("?" + urllib.parse.urlencode({"cursor": cursor})) if cursor else ""
        return self.get_json(f"collections/page{qs}")

    def movie(self, slug):
        return strip_detail_ads(
            self.get_json(f"movies/{urllib.parse.quote(str(slug), safe='')}")
        )

    def series(self, slug):
        return strip_detail_ads(
            self.get_json(f"series/{urllib.parse.quote(str(slug), safe='')}")
        )

    def season(self, slug, number):
        return self.get_json(
            f"series/{urllib.parse.quote(str(slug), safe='')}/season/{int(number)}"
        )

    def movie_related(self, slug):
        return self.get_json(
            f"movies/{urllib.parse.quote(str(slug), safe='')}/related"
        )

    def series_related(self, slug):
        return self.get_json(
            f"series/{urllib.parse.quote(str(slug), safe='')}/related"
        )

    def collections(self):
        return self.get_json("collections")

    def collection_detail(self, slug):
        return self.get_json(
            f"collections/{urllib.parse.quote(str(slug), safe='')}"
        )

    # --- playback --------------------------------------------------------

    def play_info(self, content_type, content_id, cancel=None):
        ct = urllib.parse.quote(str(content_type), safe="")
        cid = urllib.parse.quote(str(content_id), safe="")
        return self.get_json(f"watch/play-info/{ct}/{cid}", retries=1, cancel=cancel)

    def claim(self, gate_token, verification_token, cancel=None):
        return self.post_json(
            "watch/session/claim",
            {"gateToken": gate_token, "verificationToken": verification_token},
            retries=1,
            retry_429=False,
            cancel=cancel,
        )

    def redeem(self, claim_token, cancel=None):
        return self.post_json(
            "watch/session/redeem",
            {"claim": claim_token, "mode": "browser"},
            retries=1,
            retry_429=False,
            cancel=cancel,
        )

    def refresh_claim(self, renewal_token, cancel=None):
        return self.post_json(
            "watch/session/refresh-claim",
            {"renewalToken": renewal_token},
            retries=1,
            retry_429=False,
            cancel=cancel,
        )


def _check_cancel(cancel):
    if cancel is not None and cancel.is_set():
        raise CancelledError()


def wait_until_unlock(
    play_info,
    sleep=time.sleep,
    cancel=None,
    on_status=None,
    label="Waiting for unlock",
):
    """Sleep until the gate's unlockAt, using serverNow as the clock."""
    remaining = (play_info.get("unlockAt", 0) - play_info.get("serverNow", 0)) / 1000.0
    if remaining <= 0:
        return
    total = remaining + 0.25
    deadline = time.monotonic() + total
    last_sec = None
    while True:
        _check_cancel(cancel)
        left = deadline - time.monotonic()
        if left <= 0:
            break
        sec = max(1, math.ceil(left))
        if on_status and sec != last_sec:
            on_status(f"{label} ({sec}s)…")
            last_sec = sec
        chunk = min(0.25, left)
        if cancel is not None:
            if cancel.wait(chunk):
                raise CancelledError()
        else:
            sleep(chunk)


def strip_play_info_ads(play_info):
    """Drop the preroll ad block so nothing can play before the title."""
    if isinstance(play_info, dict):
        play_info.pop("preroll", None)
    return play_info


def strip_homepage_ads(homepage):
    """Drop homepage ad slots, promo modals, and per-section ad ids."""
    if not isinstance(homepage, dict):
        return homepage
    homepage.pop("ads", None)
    homepage.pop("promoModals", None)
    for key in ("above", "below"):
        for section in homepage.get(key) or []:
            if isinstance(section, dict):
                section.pop("adIds", None)
                section["showAds"] = False
    return homepage


def strip_detail_ads(detail):
    """Drop ad blocks from movie/series detail responses."""
    if isinstance(detail, dict):
        for key in ("surfaceAds", "homepageAds", "promoModals", "ads"):
            detail.pop(key, None)
    return detail


def _call_client(fn, *args, cancel=None, client=None):
    if cancel is not None and isinstance(client, GuestClient):
        return fn(*args, cancel=cancel)
    return fn(*args)


def resolve_stream(
    client,
    content_type,
    content_id,
    mint_token,
    on_status=None,
    cancel=None,
):
    """Run the full guest flow and return the redeem response.

    mint_token(action) returns a Turnstile token for the gate's verification action.
    """

    def status(msg):
        if on_status:
            on_status(msg)

    _check_cancel(cancel)
    status("Fetching stream info…")
    info = _call_client(client.play_info, content_type, content_id, cancel=cancel, client=client)
    strip_play_info_ads(info)
    kind = info.get("kind")

    if kind == "pending":
        wait_until_unlock(
            info, cancel=cancel, on_status=status, label="Waiting for content unlock"
        )
        _check_cancel(cancel)
        status("Fetching stream info…")
        info = _call_client(client.play_info, content_type, content_id, cancel=cancel, client=client)
        strip_play_info_ads(info)
        kind = info.get("kind")

    if kind == "gate":
        ver = info.get("verification") or {}
        action = ver.get("action", "play")
        site_key = ver.get("siteKey") or None
        wait_until_unlock(
            info, cancel=cancel, on_status=status, label="Waiting for gate unlock"
        )
        _check_cancel(cancel)
        status("Completing verification…")
        try:
            token = mint_token(action, site_key)
        except TypeError:
            token = mint_token(action)
        _check_cancel(cancel)
        if not token:
            raise ApiError(0, "Verification token unavailable or cancelled")
        status("Claiming playback session…")
        claim = _call_client(client.claim, info["gateToken"], token, cancel=cancel, client=client)
        if claim.get("kind") == "pending":
            wait_until_unlock(
                claim, cancel=cancel, on_status=status, label="Waiting for claim unlock"
            )
            _check_cancel(cancel)
            status("Completing verification…")
            try:
                token = mint_token(action, site_key)
            except TypeError:
                token = mint_token(action)
            _check_cancel(cancel)
            if not token:
                raise ApiError(0, "Verification token unavailable or cancelled")
            status("Claiming playback session…")
            claim = _call_client(client.claim, info["gateToken"], token, cancel=cancel, client=client)
        if claim.get("kind") != "pentos":
            raise ApiError(0, f"Unexpected claim response: {claim.get('kind')}")
        _check_cancel(cancel)
        status("Redeeming stream URL…")
        redeemed = _call_client(client.redeem, claim["claim"], cancel=cancel, client=client)
        if not isinstance(redeemed, dict) or not redeemed.get("url"):
            raise ApiError(0, "Stream URL missing from redeem response")
        redeemed["_claim"] = claim
        return redeemed

    if kind == "pentos":
        _check_cancel(cancel)
        status("Redeeming stream URL…")
        redeemed = _call_client(client.redeem, info["claim"], cancel=cancel, client=client)
        if not isinstance(redeemed, dict) or not redeemed.get("url"):
            raise ApiError(0, "Stream URL missing from redeem response")
        redeemed["_claim"] = info
        return redeemed

    if kind == "masterUrl" or (isinstance(info, dict) and info.get("masterUrl")):
        return {
            "url": info["masterUrl"],
            "subtitles": info.get("subtitles") or [],
            "preferredHeights": info.get("preferredHeights") or [],
        }

    raise ApiError(0, f"Unsupported play-info kind: {kind}")
