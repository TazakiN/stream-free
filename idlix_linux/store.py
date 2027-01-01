"""Lightweight local persistence for watch history, watchlist, bookmarks, scenes, watched set, requests, search history, settings, and subtitle preferences."""

import atexit
import json
import os
import queue
import shutil
import threading
import time
import uuid

CACHE_DIR = os.path.join(
    os.environ.get("XDG_CACHE_HOME") or os.path.expanduser("~/.cache"),
    "idlix-linux",
)
DATA_DIR = os.path.join(
    os.environ.get("XDG_DATA_HOME") or os.path.expanduser("~/.local/share"),
    "idlix-linux",
)
CONFIG_DIR = os.path.join(
    os.environ.get("XDG_CONFIG_HOME") or os.path.expanduser("~/.config"),
    "idlix-linux",
)

HISTORY_FILE = os.path.join(DATA_DIR, "history.json")
WATCHLIST_FILE = os.path.join(DATA_DIR, "watchlist.json")
RECENT_WATCHED_FILE = os.path.join(DATA_DIR, "recent_watched.json")
BOOKMARKS_FILE = os.path.join(DATA_DIR, "bookmarks.json")
SCENES_FILE = os.path.join(DATA_DIR, "scenes.json")
REQUESTS_FILE = os.path.join(DATA_DIR, "missing_requests.json")
WATCHED_FILE = os.path.join(DATA_DIR, "watched.json")
SEARCH_HISTORY_FILE = os.path.join(DATA_DIR, "search_history.json")
PREFS_FILE = os.path.join(CONFIG_DIR, "prefs.json")

DEFAULT_BOOKMARK_FOLDERS = ("Favorites", "Rewatch", "Weekend")

DEFAULT_CAPTIONS = {
    "font": "sans-serif",
    "text": "#FFFFFF",
    "scale": 100,
    "color": "#000000",
    "opacity": 55,
    "position": 0,
    "latency": 0,
    "language": "id",
    "enabled": True,
}

DEFAULT_SETTINGS = {
    "hwdec": "auto",
    "max_quality": 720,
    "audio_lang": "en",
    "sub_lang": "id",
    "sub_enabled": True,
    "sub_ass_override": "strip",
    "volume_boost": False,
    "autoplay_next": True,
    "skip_intro_secs": 85,
    "skip_outro_secs": 90,
    "window_width": 1360,
    "window_height": 860,
    "window_maximized": False,
}

WATCHLIST_FIELDS = (
    "contentType",
    "id",
    "slug",
    "title",
    "posterPath",
    "backdropPath",
    "voteAverage",
    "releaseDate",
    "firstAirDate",
    "quality",
    "numberOfSeasons",
    "hasVideo",
)

RECENT_WATCHED_FIELDS = (
    "contentType",
    "id",
    "slug",
    "title",
    "seriesTitle",
    "seriesSlug",
    "seasonNumber",
    "episodeNumber",
    "posterPath",
    "backdropPath",
    "stillPath",
    "voteAverage",
    "releaseDate",
    "firstAirDate",
    "quality",
)

MAX_HISTORY = 40
MAX_RECENT_WATCHED = 40
MAX_SCENES = 100
MAX_SEARCH_HISTORY = 12
_BOOKMARKS_FOLDERS_KEY = "_folders"
_PROGRESS_DIRTY_DELTA_S = 3.0

_io_lock = threading.Lock()
_progress_lock = threading.Lock()
_progress_queue = queue.Queue()
_progress_last_written = {}  # key -> (position, finished)
_progress_worker = None
_progress_idle_event = threading.Event()
_progress_idle_event.set()


def _read_json(path, default):
    try:
        with open(path, "r", encoding="utf-8") as f:
            return json.load(f)
    except Exception:
        return default


def _write_json(path, data):
    target_dir = os.path.dirname(path) or DATA_DIR
    os.makedirs(target_dir, exist_ok=True)
    tmp = f"{path}.{os.getpid()}.{threading.get_ident()}.tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(data, f, indent=2)
    os.replace(tmp, path)


def migrate_legacy_data():
    """One-time idempotent copy of legacy JSON files from CACHE_DIR to XDG dirs."""
    legacy_map = (
        ("history.json", HISTORY_FILE),
        ("watchlist.json", WATCHLIST_FILE),
        ("recent_watched.json", RECENT_WATCHED_FILE),
        ("bookmarks.json", BOOKMARKS_FILE),
        ("scenes.json", SCENES_FILE),
        ("missing_requests.json", REQUESTS_FILE),
        ("watched.json", WATCHED_FILE),
        ("search_history.json", SEARCH_HISTORY_FILE),
        ("prefs.json", PREFS_FILE),
    )
    try:
        if not os.path.isdir(CACHE_DIR):
            return
    except OSError:
        return
    for name, target in legacy_map:
        legacy = os.path.join(CACHE_DIR, name)
        try:
            if not os.path.isfile(legacy) or os.path.exists(target):
                continue
            if os.path.realpath(legacy) == os.path.realpath(target):
                continue
            target_dir = os.path.dirname(target) or DATA_DIR
            os.makedirs(target_dir, exist_ok=True)
            tmp = f"{target}.{os.getpid()}.{threading.get_ident()}.migrate.tmp"
            shutil.copy2(legacy, tmp)
            os.replace(tmp, target)
        except OSError:
            pass


migrate_legacy_data()


# --- watch history -----------------------------------------------------------


def history_key(content_type, content_id):
    return f"{content_type}:{content_id}"


def load_history():
    data = _read_json(HISTORY_FILE, {})
    return data if isinstance(data, dict) else {}


def get_progress(content_type, content_id):
    entry = load_history().get(history_key(content_type, content_id))
    if not isinstance(entry, dict):
        return None
    pos = float(entry.get("position") or 0)
    dur = float(entry.get("duration") or 0)
    if dur <= 0 or pos < 15:
        return None
    if pos / dur >= 0.94 or (dur - pos) <= 45:
        return None
    return entry


def _is_finished(position, duration):
    return duration > 0 and (position / duration >= 0.94 or (duration - position) <= 45)


def save_progress(meta, position, duration):
    if not meta or not meta.get("contentType") or not meta.get("id"):
        return
    duration = float(duration)
    position = float(position)
    if duration <= 60:
        return
    key = history_key(meta["contentType"], meta["id"])
    finished = _is_finished(position, duration)
    with _io_lock:
        history = load_history()
        # Mark finished items as removed from Continue Watching.
        if finished:
            if key in history:
                history.pop(key, None)
                _write_json(HISTORY_FILE, history)
            with _progress_lock:
                _progress_last_written[key] = (position, True)
            return
        if position < 15:
            return
        entry = dict(meta)
        entry["position"] = round(position, 1)
        entry["duration"] = round(duration, 1)
        entry["updatedAt"] = int(time.time())
        history[key] = entry
        # Prune oldest entries beyond MAX_HISTORY.
        if len(history) > MAX_HISTORY:
            ordered = sorted(
                history.items(),
                key=lambda kv: kv[1].get("updatedAt", 0)
                if isinstance(kv[1], dict)
                else 0,
                reverse=True,
            )
            history = dict(ordered[:MAX_HISTORY])
        _write_json(HISTORY_FILE, history)
    with _progress_lock:
        _progress_last_written[key] = (position, False)


def _progress_worker_loop():
    while True:
        item = _progress_queue.get()
        if item is None:
            _progress_queue.task_done()
            if _progress_queue.empty():
                _progress_idle_event.set()
            break
        try:
            meta, pos, dur = item
            save_progress(meta, pos, dur)
        except Exception:
            pass
        finally:
            _progress_queue.task_done()
            if _progress_queue.empty():
                _progress_idle_event.set()


def _ensure_progress_worker():
    global _progress_worker
    with _progress_lock:
        if _progress_worker is None or not _progress_worker.is_alive():
            _progress_worker = threading.Thread(
                target=_progress_worker_loop,
                name="idlix-progress-writer",
                daemon=True,
            )
            _progress_worker.start()


def save_progress_async(meta, position, duration):
    """Queue a dirty-checked progress write on a single background worker."""
    if not meta or not meta.get("contentType") or not meta.get("id"):
        return False
    duration = float(duration)
    position = float(position)
    if duration <= 60:
        return False
    key = history_key(meta["contentType"], meta["id"])
    finished = _is_finished(position, duration)
    if not finished and position < 15:
        return False
    with _progress_lock:
        prev = _progress_last_written.get(key)
        if prev is not None:
            last_pos, last_fin = prev
            if finished == last_fin and (
                finished or abs(position - last_pos) < _PROGRESS_DIRTY_DELTA_S
            ):
                return False
        _progress_last_written[key] = (position, finished)
    _ensure_progress_worker()
    _progress_idle_event.clear()
    _progress_queue.put((dict(meta), position, duration))
    return True


def flush_progress(timeout=3.0):
    """Block until any queued async progress writes have been flushed to disk."""
    deadline = time.monotonic() + max(0.0, float(timeout))
    while not _progress_idle_event.is_set():
        rem = deadline - time.monotonic()
        if rem <= 0:
            break
        _progress_idle_event.wait(min(0.1, rem))


atexit.register(lambda: flush_progress(1.0))


def remove_history(content_type, content_id):
    key = history_key(content_type, content_id)
    with _io_lock:
        history = load_history()
        if key in history:
            history.pop(key, None)
            _write_json(HISTORY_FILE, history)
    with _progress_lock:
        _progress_last_written.pop(key, None)


def list_continue_watching(limit=12):
    history = load_history()
    items = []
    for entry in history.values():
        if not isinstance(entry, dict):
            continue
        pos = float(entry.get("position") or 0)
        dur = float(entry.get("duration") or 0)
        if dur <= 60 or pos < 15:
            continue
        if pos / dur >= 0.94 or (dur - pos) <= 45:
            continue
        items.append(entry)
    items.sort(key=lambda e: e.get("updatedAt", 0), reverse=True)
    return items[:limit]


# --- watchlist (My List) -----------------------------------------------------


def watchlist_key(content_type, content_id):
    return f"{content_type}:{content_id}"


def load_watchlist():
    data = _read_json(WATCHLIST_FILE, {})
    return data if isinstance(data, dict) else {}


def is_in_watchlist(content_type, content_id):
    if not content_type or not content_id:
        return False
    return watchlist_key(content_type, content_id) in load_watchlist()


def toggle_watchlist(item_meta):
    if not isinstance(item_meta, dict):
        return False
    content_type = item_meta.get("contentType")
    content_id = item_meta.get("id")
    if not content_type or not content_id:
        return False
    with _io_lock:
        watchlist = load_watchlist()
        key = watchlist_key(content_type, content_id)
        if key in watchlist:
            watchlist.pop(key, None)
            _write_json(WATCHLIST_FILE, watchlist)
            return False
        entry = {field: item_meta.get(field) for field in WATCHLIST_FIELDS}
        entry["addedAt"] = time.time()
        watchlist[key] = entry
        _write_json(WATCHLIST_FILE, watchlist)
        return True


def list_watchlist():
    watchlist = load_watchlist()
    items = [entry for entry in watchlist.values() if isinstance(entry, dict)]
    items.sort(key=lambda e: float(e.get("addedAt") or 0), reverse=True)
    return items


# --- wishlist / To Watch aliases (backed by WATCHLIST_FILE) ------------------


def is_in_wishlist(content_type, content_id):
    return is_in_watchlist(content_type, content_id)


def toggle_wishlist(item_meta):
    return toggle_watchlist(item_meta)


def list_wishlist():
    return list_watchlist()


# --- recent watched history --------------------------------------------------


def record_watched(meta):
    if not isinstance(meta, dict):
        return None
    content_type = meta.get("contentType")
    slug = meta.get("slug")
    content_id = meta.get("id")
    if not content_type or not (slug or content_id):
        return None
    with _io_lock:
        data = _read_json(RECENT_WATCHED_FILE, {})
        if not isinstance(data, dict):
            data = {}
        key = f"{content_type}:{slug or content_id}"
        entry = {field: meta.get(field) for field in RECENT_WATCHED_FIELDS}
        entry["watchedAt"] = time.time()
        data[key] = entry
        if len(data) > MAX_RECENT_WATCHED:
            ordered = sorted(
                ((k, v) for k, v in data.items() if isinstance(v, dict)),
                key=lambda kv: float(kv[1].get("watchedAt") or 0),
                reverse=True,
            )
            data = dict(ordered[:MAX_RECENT_WATCHED])
        _write_json(RECENT_WATCHED_FILE, data)
    return entry


def remove_recent_watched(content_type, slug_or_id):
    if not content_type or slug_or_id is None or slug_or_id == "":
        return False
    target = str(slug_or_id)
    direct_key = f"{content_type}:{target}"
    removed = False
    with _io_lock:
        data = _read_json(RECENT_WATCHED_FILE, {})
        if not isinstance(data, dict):
            return False
        if direct_key in data:
            data.pop(direct_key, None)
            removed = True
        for k, entry in list(data.items()):
            if not isinstance(entry, dict):
                continue
            if entry.get("contentType") != content_type:
                continue
            if str(entry.get("slug") or "") == target or str(entry.get("id") or "") == target:
                data.pop(k, None)
                removed = True
        if removed:
            _write_json(RECENT_WATCHED_FILE, data)
    return removed


def list_recent_watched(limit=20):
    data = _read_json(RECENT_WATCHED_FILE, {})
    if not isinstance(data, dict):
        return []
    items = [entry for entry in data.values() if isinstance(entry, dict)]
    items.sort(key=lambda e: float(e.get("watchedAt") or 0), reverse=True)
    return items[:limit] if limit is not None else items


def clear_recent_watched():
    with _io_lock:
        _write_json(RECENT_WATCHED_FILE, {})


# --- watched set (completed movies & episodes) -------------------------------


def _load_watched_raw():
    data = _read_json(WATCHED_FILE, {})
    return data if isinstance(data, dict) else {}


def mark_watched(
    content_type,
    content_id,
    series_slug=None,
    season_number=None,
    episode_number=None,
):
    if not content_type or content_id is None or content_id == "":
        return None
    key = f"{content_type}:{content_id}"
    entry = {
        "contentType": str(content_type),
        "id": content_id,
        "seriesSlug": series_slug,
        "seasonNumber": season_number,
        "episodeNumber": episode_number,
        "watchedAt": time.time(),
    }
    with _io_lock:
        data = _load_watched_raw()
        data[key] = entry
        _write_json(WATCHED_FILE, data)
    return entry


def unmark_watched(content_type, content_id):
    if not content_type or content_id is None or content_id == "":
        return False
    key = f"{content_type}:{content_id}"
    with _io_lock:
        data = _load_watched_raw()
        if key in data:
            data.pop(key, None)
            _write_json(WATCHED_FILE, data)
            return True
    return False


def is_watched(content_type, content_id):
    if not content_type or content_id is None or content_id == "":
        return False
    return f"{content_type}:{content_id}" in _load_watched_raw()


def toggle_watched(
    content_type,
    content_id,
    series_slug=None,
    season_number=None,
    episode_number=None,
):
    if not content_type or content_id is None or content_id == "":
        return False
    if is_watched(content_type, content_id):
        unmark_watched(content_type, content_id)
        return False
    mark_watched(
        content_type,
        content_id,
        series_slug=series_slug,
        season_number=season_number,
        episode_number=episode_number,
    )
    return True


def list_watched_for_series(series_slug):
    if not series_slug:
        return set()
    target = str(series_slug)
    out = set()
    for entry in _load_watched_raw().values():
        if not isinstance(entry, dict):
            continue
        if str(entry.get("seriesSlug") or "") == target:
            eid = entry.get("id")
            if eid is not None:
                out.add(str(eid))
    return out


# --- personal bookmarks & custom folders -------------------------------------


def bookmark_key(content_type, content_id):
    return f"{content_type}:{content_id}"


def _load_bookmarks_raw():
    data = _read_json(BOOKMARKS_FILE, {})
    return data if isinstance(data, dict) else {}


def load_bookmarks():
    raw = _load_bookmarks_raw()
    return {
        k: v
        for k, v in raw.items()
        if k != _BOOKMARKS_FOLDERS_KEY and isinstance(v, dict)
    }


def is_bookmarked(content_type, content_id):
    if not content_type or not content_id:
        return False
    return bookmark_key(content_type, content_id) in load_bookmarks()


def get_bookmark(content_type, content_id):
    if not content_type or not content_id:
        return None
    return load_bookmarks().get(bookmark_key(content_type, content_id))


def toggle_bookmark(item_meta, folder="Favorites", note=""):
    if not isinstance(item_meta, dict):
        return False
    content_type = item_meta.get("contentType")
    content_id = item_meta.get("id")
    if not content_type or not content_id:
        return False
    with _io_lock:
        raw = _load_bookmarks_raw()
        key = bookmark_key(content_type, content_id)
        if key in raw and isinstance(raw[key], dict):
            raw.pop(key, None)
            _write_json(BOOKMARKS_FILE, raw)
            return False
        entry = {field: item_meta.get(field) for field in WATCHLIST_FIELDS}
        entry["folder"] = (
            str(folder).strip() if folder and str(folder).strip() else "Favorites"
        )
        entry["note"] = str(note or "")
        entry["bookmarkedAt"] = time.time()
        raw[key] = entry
        _write_json(BOOKMARKS_FILE, raw)
        return True


def set_bookmark_folder(item_meta, folder="Favorites", note=None):
    if not isinstance(item_meta, dict):
        return None
    content_type = item_meta.get("contentType")
    content_id = item_meta.get("id")
    if not content_type or not content_id:
        return None
    with _io_lock:
        raw = _load_bookmarks_raw()
        key = bookmark_key(content_type, content_id)
        existing = raw.get(key) if isinstance(raw.get(key), dict) else {}
        entry = {field: item_meta.get(field) for field in WATCHLIST_FIELDS}
        for field in WATCHLIST_FIELDS:
            if entry.get(field) is None and existing.get(field) is not None:
                entry[field] = existing[field]
        entry["folder"] = (
            str(folder).strip() if folder and str(folder).strip() else "Favorites"
        )
        if note is None:
            entry["note"] = str(existing.get("note") or "")
        else:
            entry["note"] = str(note)
        entry["bookmarkedAt"] = existing.get("bookmarkedAt") or time.time()
        raw[key] = entry
        _write_json(BOOKMARKS_FILE, raw)
        return entry


def remove_bookmark(content_type, content_id):
    if not content_type or not content_id:
        return
    with _io_lock:
        raw = _load_bookmarks_raw()
        key = bookmark_key(content_type, content_id)
        if key in raw and key != _BOOKMARKS_FOLDERS_KEY:
            raw.pop(key, None)
            _write_json(BOOKMARKS_FILE, raw)


def list_bookmarks(folder=None):
    bookmarks = load_bookmarks()
    items = [entry for entry in bookmarks.values() if isinstance(entry, dict)]
    if folder and folder != "All":
        target = str(folder).strip()
        items = [e for e in items if (e.get("folder") or "Favorites") == target]
    items.sort(key=lambda e: float(e.get("bookmarkedAt") or 0), reverse=True)
    return items


def list_bookmark_folders():
    raw = _load_bookmarks_raw()
    seen = set()
    folders = []

    def _push(name):
        if not name:
            return
        cleaned = str(name).strip()
        if cleaned and cleaned not in seen:
            seen.add(cleaned)
            folders.append(cleaned)

    for default_name in DEFAULT_BOOKMARK_FOLDERS:
        _push(default_name)
    stored_custom = raw.get(_BOOKMARKS_FOLDERS_KEY)
    if isinstance(stored_custom, list):
        for name in stored_custom:
            _push(name)
    for k, entry in raw.items():
        if k != _BOOKMARKS_FOLDERS_KEY and isinstance(entry, dict):
            _push(entry.get("folder"))
    return folders


def add_bookmark_folder(name):
    cleaned = str(name or "").strip()
    if not cleaned:
        return list_bookmark_folders()
    with _io_lock:
        raw = _load_bookmarks_raw()
        custom = raw.get(_BOOKMARKS_FOLDERS_KEY)
        if not isinstance(custom, list):
            custom = []
        if cleaned not in DEFAULT_BOOKMARK_FOLDERS and cleaned not in custom:
            custom.append(cleaned)
            raw[_BOOKMARKS_FOLDERS_KEY] = custom
            _write_json(BOOKMARKS_FILE, raw)
    return list_bookmark_folders()


# --- scene / timestamp bookmarks ---------------------------------------------


def add_scene_bookmark(meta, position, label=""):
    if not isinstance(meta, dict):
        return None
    content_type = meta.get("contentType")
    content_id = (
        meta.get("contentId") if meta.get("contentId") is not None else meta.get("id")
    )
    if not content_type or content_id is None:
        return None
    scene_id = uuid.uuid4().hex[:12]
    entry = {
        "sceneId": scene_id,
        "id": scene_id,
        "contentType": content_type,
        "contentId": content_id,
        "slug": meta.get("slug"),
        "seriesSlug": meta.get("seriesSlug"),
        "seriesTitle": meta.get("seriesTitle"),
        "seasonNumber": meta.get("seasonNumber"),
        "episodeNumber": meta.get("episodeNumber"),
        "title": meta.get("title"),
        "posterPath": meta.get("posterPath"),
        "stillPath": meta.get("stillPath"),
        "position": round(float(position), 1),
        "label": str(label or "").strip(),
        "createdAt": time.time(),
    }
    with _io_lock:
        items = _read_json(SCENES_FILE, [])
        if not isinstance(items, list):
            items = []
        items.append(entry)
        items.sort(key=lambda e: float(e.get("createdAt") or 0), reverse=True)
        if len(items) > MAX_SCENES:
            items = items[:MAX_SCENES]
        _write_json(SCENES_FILE, items)
    return entry


def scene_to_play_meta(scene):
    """Build a clean playback meta dict using the real contentId, never a scene UUID."""
    if not isinstance(scene, dict):
        return {}
    real_id = (
        scene.get("contentId")
        if scene.get("contentId") is not None
        else scene.get("id")
    )
    return {
        "contentType": scene.get("contentType"),
        "id": real_id,
        "slug": scene.get("slug"),
        "seriesSlug": scene.get("seriesSlug"),
        "seriesTitle": scene.get("seriesTitle"),
        "seasonNumber": scene.get("seasonNumber"),
        "episodeNumber": scene.get("episodeNumber"),
        "title": scene.get("title"),
        "posterPath": scene.get("posterPath"),
        "stillPath": scene.get("stillPath"),
    }


def list_scene_bookmarks(
    content_type=None,
    content_id=None,
    series_slug=None,
    limit=50,
):
    items = _read_json(SCENES_FILE, [])
    if not isinstance(items, list):
        return []
    filtered = []
    for entry in items:
        if not isinstance(entry, dict):
            continue
        if series_slug is not None:
            target = str(series_slug)
            matches_series = (
                str(entry.get("seriesSlug") or "") == target
                or (
                    entry.get("contentType") == "tv_series"
                    and str(entry.get("slug") or "") == target
                )
            )
            if not matches_series:
                continue
        if content_type is not None and entry.get("contentType") != content_type:
            continue
        if content_id is not None and str(entry.get("contentId")) != str(content_id):
            continue
        filtered.append(entry)
    filtered.sort(key=lambda e: float(e.get("createdAt") or 0), reverse=True)
    return filtered[:limit] if limit is not None else filtered


def remove_scene_bookmark(scene_id):
    if not scene_id:
        return
    with _io_lock:
        items = _read_json(SCENES_FILE, [])
        if not isinstance(items, list):
            return
        remaining = [
            entry
            for entry in items
            if isinstance(entry, dict)
            and entry.get("sceneId") != scene_id
            and entry.get("id") != scene_id
        ]
        if len(remaining) != len(items):
            _write_json(SCENES_FILE, remaining)


# --- missing / request movies tracker ----------------------------------------


def add_missing_request(title, content_type="movie", year="", note=""):
    cleaned_title = str(title or "").strip()
    if not cleaned_title:
        return None
    cleaned_type = str(content_type or "movie").strip().lower()
    with _io_lock:
        items = _read_json(REQUESTS_FILE, [])
        if not isinstance(items, list):
            items = []
        for existing in items:
            if not isinstance(existing, dict):
                continue
            if (
                str(existing.get("title") or "").strip().lower() == cleaned_title.lower()
                and str(existing.get("contentType") or "movie").strip().lower()
                == cleaned_type
            ):
                return existing
        entry = {
            "id": uuid.uuid4().hex[:12],
            "title": cleaned_title,
            "contentType": cleaned_type,
            "year": str(year or "").strip(),
            "note": str(note or "").strip(),
            "status": "waiting",
            "matchedSlug": None,
            "matchedTitle": None,
            "matchedType": None,
            "matchedPoster": None,
            "createdAt": time.time(),
            "checkedAt": None,
        }
        items.append(entry)
        _write_json(REQUESTS_FILE, items)
        return entry


def list_missing_requests():
    items = _read_json(REQUESTS_FILE, [])
    if not isinstance(items, list):
        return []
    valid = [entry for entry in items if isinstance(entry, dict)]
    valid.sort(
        key=lambda e: (
            1 if e.get("status") == "found" else 0,
            float(e.get("createdAt") or 0),
        ),
        reverse=True,
    )
    return valid


def remove_missing_request(req_id):
    if not req_id:
        return
    with _io_lock:
        items = _read_json(REQUESTS_FILE, [])
        if not isinstance(items, list):
            return
        remaining = [
            entry
            for entry in items
            if isinstance(entry, dict) and entry.get("id") != req_id
        ]
        if len(remaining) != len(items):
            _write_json(REQUESTS_FILE, remaining)


def update_missing_status(req_id, status, matched_item=None):
    if not req_id or status not in ("waiting", "found"):
        return None
    with _io_lock:
        items = _read_json(REQUESTS_FILE, [])
        if not isinstance(items, list):
            return None
        updated = None
        for entry in items:
            if isinstance(entry, dict) and entry.get("id") == req_id:
                entry["status"] = status
                if status == "found" and isinstance(matched_item, dict):
                    entry["matchedSlug"] = matched_item.get("slug")
                    entry["matchedTitle"] = matched_item.get("title")
                    entry["matchedType"] = matched_item.get("contentType")
                    entry["matchedPoster"] = matched_item.get("posterPath")
                elif status != "found":
                    entry["matchedSlug"] = None
                    entry["matchedTitle"] = None
                    entry["matchedType"] = None
                    entry["matchedPoster"] = None
                entry["checkedAt"] = time.time()
                updated = entry
                break
        if updated is not None:
            _write_json(REQUESTS_FILE, items)
        return updated


# --- search history ----------------------------------------------------------


def _load_search_history_raw():
    data = _read_json(SEARCH_HISTORY_FILE, [])
    return [str(x) for x in data if isinstance(x, str) and x.strip()] if isinstance(data, list) else []


def add_search_history(query):
    cleaned = " ".join(str(query or "").split())
    if not cleaned:
        return list_search_history()
    low = cleaned.lower()
    with _io_lock:
        items = _load_search_history_raw()
        items = [x for x in items if x.lower() != low]
        items.insert(0, cleaned)
        items = items[:MAX_SEARCH_HISTORY]
        _write_json(SEARCH_HISTORY_FILE, items)
    return items


def list_search_history(limit=8):
    items = _load_search_history_raw()
    return items[:limit] if limit is not None else items


def remove_search_history(query):
    cleaned = " ".join(str(query or "").split()).lower()
    if not cleaned:
        return list_search_history()
    with _io_lock:
        items = _load_search_history_raw()
        remaining = [x for x in items if x.lower() != cleaned]
        if len(remaining) != len(items):
            _write_json(SEARCH_HISTORY_FILE, remaining)
        return remaining


def clear_search_history():
    with _io_lock:
        _write_json(SEARCH_HISTORY_FILE, [])


# --- caption preferences -----------------------------------------------------


def load_caption_prefs():
    data = _read_json(PREFS_FILE, {})
    merged = dict(DEFAULT_CAPTIONS)
    if isinstance(data, dict) and isinstance(data.get("captions"), dict):
        merged.update(data["captions"])
    return merged


def update_caption_pref(field, value):
    with _io_lock:
        data = _read_json(PREFS_FILE, {})
        if not isinstance(data, dict):
            data = {}
        caps = dict(DEFAULT_CAPTIONS)
        if isinstance(data.get("captions"), dict):
            caps.update(data["captions"])

        if field == "reset":
            caps = dict(DEFAULT_CAPTIONS)
        elif field in ("scale", "opacity", "position", "latency"):
            try:
                num = int(float(value))
                if field == "scale":
                    num = max(50, min(200, num))
                elif field == "opacity":
                    num = max(0, min(100, num))
                elif field == "position":
                    num = max(0, min(9, num))
                elif field == "latency":
                    num = max(-5000, min(5000, num))
                caps[field] = num
            except Exception:
                pass
        elif field == "enabled":
            caps["enabled"] = str(value) not in ("0", "false", "False", "no")
        elif field in ("font", "text", "color", "language"):
            caps[field] = str(value)

        data["captions"] = caps
        _write_json(PREFS_FILE, data)
        return caps


# --- app settings ------------------------------------------------------------


def _coerce_setting(key, value):
    if key not in DEFAULT_SETTINGS:
        return value
    default = DEFAULT_SETTINGS[key]
    if isinstance(default, bool):
        if isinstance(value, bool):
            return value
        return str(value).strip().lower() not in ("0", "false", "no", "off", "")
    if isinstance(default, int):
        try:
            num = int(float(value))
        except Exception:
            return default
        if key == "max_quality":
            return max(0, min(2160, num))
        if key == "skip_intro_secs":
            return max(0, min(300, num))
        if key == "window_width":
            return max(640, min(7680, num))
        if key == "window_height":
            return max(480, min(4320, num))
        return num
    s = str(value).strip()
    if key == "sub_ass_override" and s not in ("no", "yes", "force", "scale", "strip"):
        return default
    return s or default


def load_settings():
    data = _read_json(PREFS_FILE, {})
    merged = dict(DEFAULT_SETTINGS)
    if isinstance(data, dict) and isinstance(data.get("settings"), dict):
        for k, v in data["settings"].items():
            if k in DEFAULT_SETTINGS:
                merged[k] = _coerce_setting(k, v)
    return merged


def update_setting(key, value):
    with _io_lock:
        data = _read_json(PREFS_FILE, {})
        if not isinstance(data, dict):
            data = {}
        settings = dict(DEFAULT_SETTINGS)
        if isinstance(data.get("settings"), dict):
            for k, v in data["settings"].items():
                if k in DEFAULT_SETTINGS:
                    settings[k] = _coerce_setting(k, v)
        if key in DEFAULT_SETTINGS:
            settings[key] = _coerce_setting(key, value)
        data["settings"] = settings
        _write_json(PREFS_FILE, data)
        return settings


def reset_settings():
    with _io_lock:
        data = _read_json(PREFS_FILE, {})
        if not isinstance(data, dict):
            data = {}
        settings = dict(DEFAULT_SETTINGS)
        data["settings"] = settings
        _write_json(PREFS_FILE, data)
        return settings


# --- library backup export / import ------------------------------------------


def export_library_bundle(path):
    """Export all user library stores into a single versioned JSON file."""
    flush_progress(2.0)
    raw_bookmarks = _load_bookmarks_raw()
    custom_folders = list_bookmark_folders()
    bookmarks_only = {
        k: v
        for k, v in raw_bookmarks.items()
        if k != _BOOKMARKS_FOLDERS_KEY and isinstance(v, dict)
    }
    watchlist = load_watchlist()
    scenes = _read_json(SCENES_FILE, [])
    if not isinstance(scenes, list):
        scenes = []
    recent = _read_json(RECENT_WATCHED_FILE, {})
    if not isinstance(recent, dict):
        recent = {}
    watched = _load_watched_raw()
    requests = _read_json(REQUESTS_FILE, [])
    if not isinstance(requests, list):
        requests = []
    history = load_history()
    prefs = _read_json(PREFS_FILE, {})
    if not isinstance(prefs, dict):
        prefs = {}

    bundle = {
        "version": 1,
        "exportedAt": time.time(),
        "wishlist": watchlist,
        "bookmarks": bookmarks_only,
        "bookmark_folders": custom_folders,
        "scenes": scenes,
        "recent_watched": recent,
        "watched": watched,
        "missing_requests": requests,
        "history": history,
        "prefs": prefs,
    }
    _write_json(path, bundle)
    return {
        "path": path,
        "version": 1,
        "wishlist": len(watchlist),
        "bookmarks": len(bookmarks_only),
        "bookmark_folders": len(custom_folders),
        "scenes": len(scenes),
        "recent_watched": len(recent),
        "watched": len(watched),
        "missing_requests": len(requests),
        "history": len(history),
    }


def import_library_bundle(path):
    """Safely merge a library backup JSON bundle into local stores."""
    with open(path, "r", encoding="utf-8") as f:
        bundle = json.load(f)
    if not isinstance(bundle, dict):
        raise ValueError("Backup file must contain a JSON object")

    counts = {
        "wishlist": 0,
        "bookmarks": 0,
        "bookmark_folders": 0,
        "scenes": 0,
        "recent_watched": 0,
        "watched": 0,
        "missing_requests": 0,
        "history": 0,
        "prefs": 0,
    }

    with _io_lock:
        # Wishlist / Watchlist
        src_wl = bundle.get("wishlist")
        if isinstance(src_wl, dict):
            cur = load_watchlist()
            for k, v in src_wl.items():
                if not isinstance(v, dict):
                    continue
                if k not in cur or float(v.get("addedAt") or 0) > float(
                    (cur[k] or {}).get("addedAt") or 0
                ):
                    cur[k] = v
                    counts["wishlist"] += 1
            _write_json(WATCHLIST_FILE, cur)

        # Bookmarks + folders
        src_bm = bundle.get("bookmarks")
        src_folders = bundle.get("bookmark_folders")
        if isinstance(src_bm, dict) or isinstance(src_folders, list):
            raw = _load_bookmarks_raw()
            custom = raw.get(_BOOKMARKS_FOLDERS_KEY)
            if not isinstance(custom, list):
                custom = []
            if isinstance(src_folders, list):
                for name in src_folders:
                    cleaned = str(name or "").strip()
                    if (
                        cleaned
                        and cleaned not in DEFAULT_BOOKMARK_FOLDERS
                        and cleaned not in custom
                    ):
                        custom.append(cleaned)
                        counts["bookmark_folders"] += 1
            if isinstance(src_bm, dict):
                for k, v in src_bm.items():
                    if k == _BOOKMARKS_FOLDERS_KEY or not isinstance(v, dict):
                        continue
                    if k not in raw or float(v.get("bookmarkedAt") or 0) > float(
                        (raw[k] or {}).get("bookmarkedAt") or 0
                    ):
                        raw[k] = v
                        counts["bookmarks"] += 1
            if custom:
                raw[_BOOKMARKS_FOLDERS_KEY] = custom
            _write_json(BOOKMARKS_FILE, raw)

        # Scenes
        src_scenes = bundle.get("scenes")
        if isinstance(src_scenes, list):
            cur = _read_json(SCENES_FILE, [])
            if not isinstance(cur, list):
                cur = []
            seen_ids = {
                str(e.get("sceneId") or e.get("id"))
                for e in cur
                if isinstance(e, dict) and (e.get("sceneId") or e.get("id"))
            }
            for e in src_scenes:
                if not isinstance(e, dict):
                    continue
                sid = str(e.get("sceneId") or e.get("id") or "")
                if sid and sid in seen_ids:
                    continue
                if sid:
                    seen_ids.add(sid)
                cur.append(e)
                counts["scenes"] += 1
            cur.sort(key=lambda e: float(e.get("createdAt") or 0), reverse=True)
            _write_json(SCENES_FILE, cur[:MAX_SCENES])

        # Recent watched
        src_recent = bundle.get("recent_watched")
        if isinstance(src_recent, dict):
            cur = _read_json(RECENT_WATCHED_FILE, {})
            if not isinstance(cur, dict):
                cur = {}
            for k, v in src_recent.items():
                if not isinstance(v, dict):
                    continue
                if k not in cur or float(v.get("watchedAt") or 0) > float(
                    (cur[k] or {}).get("watchedAt") or 0
                ):
                    cur[k] = v
                    counts["recent_watched"] += 1
            if len(cur) > MAX_RECENT_WATCHED:
                ordered = sorted(
                    ((k, v) for k, v in cur.items() if isinstance(v, dict)),
                    key=lambda kv: float(kv[1].get("watchedAt") or 0),
                    reverse=True,
                )
                cur = dict(ordered[:MAX_RECENT_WATCHED])
            _write_json(RECENT_WATCHED_FILE, cur)

        # Watched set
        src_watched = bundle.get("watched")
        if isinstance(src_watched, dict):
            cur = _load_watched_raw()
            for k, v in src_watched.items():
                if not isinstance(v, dict):
                    continue
                if k not in cur or float(v.get("watchedAt") or 0) > float(
                    (cur[k] or {}).get("watchedAt") or 0
                ):
                    cur[k] = v
                    counts["watched"] += 1
            _write_json(WATCHED_FILE, cur)

        # Missing requests
        src_reqs = bundle.get("missing_requests")
        if isinstance(src_reqs, list):
            cur = _read_json(REQUESTS_FILE, [])
            if not isinstance(cur, list):
                cur = []
            seen_keys = {
                (
                    str(e.get("title") or "").strip().lower(),
                    str(e.get("contentType") or "movie").strip().lower(),
                )
                for e in cur
                if isinstance(e, dict)
            }
            for e in src_reqs:
                if not isinstance(e, dict):
                    continue
                rk = (
                    str(e.get("title") or "").strip().lower(),
                    str(e.get("contentType") or "movie").strip().lower(),
                )
                if not rk[0] or rk in seen_keys:
                    continue
                seen_keys.add(rk)
                cur.append(e)
                counts["missing_requests"] += 1
            _write_json(REQUESTS_FILE, cur)

        # Watch history (continue watching)
        src_hist = bundle.get("history")
        if isinstance(src_hist, dict):
            cur = load_history()
            for k, v in src_hist.items():
                if not isinstance(v, dict):
                    continue
                if k not in cur or float(v.get("updatedAt") or 0) > float(
                    (cur[k] or {}).get("updatedAt") or 0
                ):
                    cur[k] = v
                    counts["history"] += 1
            if len(cur) > MAX_HISTORY:
                ordered = sorted(
                    cur.items(),
                    key=lambda kv: kv[1].get("updatedAt", 0)
                    if isinstance(kv[1], dict)
                    else 0,
                    reverse=True,
                )
                cur = dict(ordered[:MAX_HISTORY])
            _write_json(HISTORY_FILE, cur)

        # Prefs (captions + settings)
        src_prefs = bundle.get("prefs")
        if isinstance(src_prefs, dict):
            cur = _read_json(PREFS_FILE, {})
            if not isinstance(cur, dict):
                cur = {}
            if isinstance(src_prefs.get("captions"), dict):
                caps = dict(DEFAULT_CAPTIONS)
                if isinstance(cur.get("captions"), dict):
                    caps.update(cur["captions"])
                caps.update(src_prefs["captions"])
                cur["captions"] = caps
                counts["prefs"] += 1
            if isinstance(src_prefs.get("settings"), dict):
                settings = dict(DEFAULT_SETTINGS)
                if isinstance(cur.get("settings"), dict):
                    for k, v in cur["settings"].items():
                        if k in DEFAULT_SETTINGS:
                            settings[k] = _coerce_setting(k, v)
                for k, v in src_prefs["settings"].items():
                    if k in DEFAULT_SETTINGS:
                        settings[k] = _coerce_setting(k, v)
                cur["settings"] = settings
                counts["prefs"] += 1
            _write_json(PREFS_FILE, cur)

    return counts
