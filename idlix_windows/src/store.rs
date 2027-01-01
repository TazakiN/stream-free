//! Local persistence: watch history, watchlist, recent watched, watched set,
//! bookmarks + folders, scene bookmarks, missing requests, search history,
//! caption prefs, app settings and versioned library backup.
//!
//! JSON schema matches `idlix_linux/store.py` so existing libraries carry over.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::models::{
    AppSettings, BookmarkEntry, CaptionPrefs, MissingRequest, ProgressEntry, RecentWatchedEntry,
    SceneBookmark, WatchlistEntry, WatchedEntry,
};

pub const MAX_HISTORY: usize = 40;
pub const MAX_RECENT_WATCHED: usize = 40;
pub const MAX_SCENES: usize = 100;
pub const MAX_SEARCH_HISTORY: usize = 12;

pub const DEFAULT_BOOKMARK_FOLDERS: [&str; 3] = ["Favorites", "Rewatch", "Weekend"];
const BOOKMARKS_FOLDERS_KEY: &str = "_folders";
const PROGRESS_DIRTY_DELTA_S: f64 = 3.0;

const WATCHLIST_FIELDS: [&str; 12] = [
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
];

const RECENT_WATCHED_FIELDS: [&str; 15] = [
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
];

static IO_LOCK: Mutex<()> = Mutex::new(());

fn lock_io() -> std::sync::MutexGuard<'static, ()> {
    IO_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn new_id_hex12() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let c = COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
    let mut x = t ^ c.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ ((std::process::id() as u64) << 32);
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^= x >> 33;
    format!("{:012x}", x & 0xFFFF_FFFF_FFFF)
}

fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(b) => {
            if *b {
                "True".into()
            } else {
                "False".into()
            }
        }
        Value::Number(n) => n.to_string(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

fn non_empty_str(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

fn fnum(v: Option<&Value>, key: &str) -> f64 {
    match v.and_then(|o| o.get(key)) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round_ties_even() / 10.0
}

fn parse_int_trunc(v: &Value) -> Option<i64> {
    match v {
        Value::Bool(b) => Some(if *b { 1 } else { 0 }),
        Value::Number(n) => n
            .as_f64()
            .filter(|f| f.is_finite())
            .map(|f| f.trunc() as i64),
        Value::String(s) => s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|f| f.is_finite())
            .map(|f| f.trunc() as i64),
        _ => None,
    }
}

fn typed_vec<T: DeserializeOwned>(vals: Vec<Value>) -> Vec<T> {
    vals.into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect()
}

fn sorted_desc(mut vals: Vec<Value>, key: &str) -> Vec<Value> {
    vals.sort_by(|a, b| {
        fnum(Some(b), key)
            .partial_cmp(&fnum(Some(a), key))
            .unwrap_or(Ordering::Equal)
    });
    vals
}

// ---------------------------------------------------------------------------
// atomic JSON IO
// ---------------------------------------------------------------------------

pub fn read_json(path: &Path, default: Value) -> Value {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or(default)
}

fn read_object(path: &Path) -> Map<String, Value> {
    match read_json(path, json!({})) {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

fn read_array(path: &Path) -> Vec<Value> {
    match read_json(path, json!([])) {
        Value::Array(a) => a,
        _ => Vec::new(),
    }
}

fn next_tid() -> u64 {
    static TID_COUNTER: AtomicU64 = AtomicU64::new(1);
    thread_local! {
        static TID: u64 = TID_COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
    }
    TID.with(|t| *t)
}

/// Write JSON atomically: temp file `<path>.<pid>.<tid>.tmp`, then rename with
/// retries (Windows AV/indexers can briefly hold the target).
pub fn write_json(path: &Path, value: &Value) -> Result<(), String> {
    write_json_in(path, value, None)
}

fn write_json_in(path: &Path, value: &Value, fallback_dir: Option<&Path>) -> Result<(), String> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => fallback_dir.map(|p| p.to_path_buf()).unwrap_or_default(),
    };
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(&parent).map_err(|e| format!("create_dir_all {}: {e}", parent.display()))?;
    }
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(format!(".{}.{}.tmp", std::process::id(), next_tid()));
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, &bytes).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    let mut last_err = None;
    for attempt in 0..25u64 {
        match fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                if attempt < 24 {
                    std::thread::sleep(Duration::from_millis(4 + attempt % 8));
                }
            }
        }
    }
    let _ = fs::remove_file(&tmp);
    Err(format!(
        "rename {} -> {}: {}",
        tmp.display(),
        path.display(),
        last_err.map(|e| e.to_string()).unwrap_or_default()
    ))
}

// ---------------------------------------------------------------------------
// progress worker (single background saver, idempotent start)
// ---------------------------------------------------------------------------

struct ProgressJob {
    data_dir: PathBuf,
    meta: Value,
    position: f64,
    duration: f64,
}

struct WorkerState {
    queue: VecDeque<ProgressJob>,
    active: usize,
}

struct ProgressWorker {
    state: Mutex<WorkerState>,
    work_cv: Condvar,
    idle_cv: Condvar,
}

fn dirty_key(data_dir: &Path, key: &str) -> String {
    format!("{}\u{1f}{key}", data_dir.display())
}

fn progress_worker() -> &'static ProgressWorker {
    static WORKER: OnceLock<&'static ProgressWorker> = OnceLock::new();
    *WORKER.get_or_init(|| {
        let w: &'static ProgressWorker = Box::leak(Box::new(ProgressWorker {
            state: Mutex::new(WorkerState {
                queue: VecDeque::new(),
                active: 0,
            }),
            work_cv: Condvar::new(),
            idle_cv: Condvar::new(),
        }));
        let _ = std::thread::Builder::new()
            .name("idlix-progress-writer".into())
            .stack_size(128 * 1024)
            .spawn(move || worker_loop(w));
        w
    })
}

fn worker_loop(w: &'static ProgressWorker) {
    loop {
        let job = {
            let mut st = w.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(job) = st.queue.pop_front() {
                    st.active += 1;
                    break job;
                }
                st = w.work_cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        };
        save_progress_at(&job.data_dir, &job.meta, job.position, job.duration);
        let mut st = w.state.lock().unwrap_or_else(|e| e.into_inner());
        st.active -= 1;
        if st.queue.is_empty() && st.active == 0 {
            w.idle_cv.notify_all();
        }
    }
}

fn last_written() -> &'static Mutex<HashMap<String, (f64, bool)>> {
    static MAP: OnceLock<Mutex<HashMap<String, (f64, bool)>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn history_key(content_type: &str, content_id: &str) -> String {
    format!("{content_type}:{content_id}")
}

fn is_finished(position: f64, duration: f64) -> bool {
    duration > 0.0 && (position / duration >= 0.94 || (duration - position) <= 45.0)
}

/// Block until queued async progress writes are flushed (3s timeout).
pub fn flush_progress() {
    flush_progress_timeout(Duration::from_secs(3));
}

/// Block until queued async progress writes are flushed or `timeout` passes.
/// Returns `true` when idle.
pub fn flush_progress_timeout(timeout: Duration) -> bool {
    let w = progress_worker();
    let deadline = Instant::now() + timeout;
    let mut st = w.state.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if st.queue.is_empty() && st.active == 0 {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let wait = (deadline - now).min(Duration::from_millis(100));
        let (g, _) = w
            .idle_cv
            .wait_timeout(st, wait)
            .unwrap_or_else(|e| e.into_inner());
        st = g;
    }
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Store {
    data_dir: PathBuf,
    cache_dir: PathBuf,
}

impl Store {
    /// `%APPDATA%\idlix-windows` + `%LOCALAPPDATA%\idlix-windows\cache`.
    pub fn new() -> Self {
        let appdata = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::env::temp_dir());
        let local = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| appdata.clone());
        Self {
            data_dir: appdata.join("idlix-windows"),
            cache_dir: local.join("idlix-windows").join("cache"),
        }
    }

    pub fn with_dirs(data_dir: impl Into<PathBuf>, cache_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            cache_dir: cache_dir.into(),
        }
    }

    pub fn global() -> &'static Store {
        static GLOBAL: OnceLock<Store> = OnceLock::new();
        GLOBAL.get_or_init(Store::new)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    fn history_path(&self) -> PathBuf {
        self.data_dir.join("history.json")
    }
    fn watchlist_path(&self) -> PathBuf {
        self.data_dir.join("watchlist.json")
    }
    fn recent_path(&self) -> PathBuf {
        self.data_dir.join("recent_watched.json")
    }
    fn watched_path(&self) -> PathBuf {
        self.data_dir.join("watched.json")
    }
    fn bookmarks_path(&self) -> PathBuf {
        self.data_dir.join("bookmarks.json")
    }
    fn scenes_path(&self) -> PathBuf {
        self.data_dir.join("scenes.json")
    }
    fn requests_path(&self) -> PathBuf {
        self.data_dir.join("missing_requests.json")
    }
    fn search_history_path(&self) -> PathBuf {
        self.data_dir.join("search_history.json")
    }
    fn prefs_path(&self) -> PathBuf {
        self.data_dir.join("prefs.json")
    }

    fn write_at(&self, path: &Path, value: &Value) -> Result<(), String> {
        write_json_in(path, value, Some(&self.data_dir))
    }

    pub fn flush_progress(&self) {
        self.flush_progress_timeout(Duration::from_secs(3));
    }

    pub fn flush_progress_timeout(&self, timeout: Duration) -> bool {
        flush_progress_timeout(timeout)
    }

    // --- watch history / continue watching ---------------------------------

    pub fn load_history(&self) -> Map<String, Value> {
        read_object(&self.history_path())
    }

    pub fn get_progress(&self, content_type: &str, content_id: &str) -> Option<ProgressEntry> {
        let history = self.load_history();
        let entry = history.get(&history_key(content_type, content_id))?;
        if !entry.is_object() {
            return None;
        }
        let pos = fnum(Some(entry), "position");
        let dur = fnum(Some(entry), "duration");
        if dur <= 0.0 || pos < 15.0 {
            return None;
        }
        if pos / dur >= 0.94 || (dur - pos) <= 45.0 {
            return None;
        }
        serde_json::from_value(entry.clone()).ok()
    }

    pub fn save_progress(&self, meta: &Value, position: f64, duration: f64) {
        save_progress_at(&self.data_dir, meta, position, duration);
    }

    pub fn save_progress_async(&self, meta: &Value, position: f64, duration: f64) -> bool {
        let Some((ct, cid)) = meta_key(meta) else {
            return false;
        };
        if duration <= 60.0 {
            return false;
        }
        let key = history_key(&ct, &cid);
        let finished = is_finished(position, duration);
        if !finished && position < 15.0 {
            return false;
        }
        let dk = dirty_key(&self.data_dir, &key);
        {
            let mut dirty = last_written().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(&(last_pos, last_fin)) = dirty.get(&dk) {
                if finished == last_fin
                    && (finished || (position - last_pos).abs() < PROGRESS_DIRTY_DELTA_S)
                {
                    return false;
                }
            }
            dirty.insert(dk, (position, finished));
        }
        let w = progress_worker();
        {
            let mut st = w.state.lock().unwrap_or_else(|e| e.into_inner());
            st.queue.push_back(ProgressJob {
                data_dir: self.data_dir.clone(),
                meta: meta.clone(),
                position,
                duration,
            });
        }
        w.work_cv.notify_one();
        true
    }

    pub fn remove_history(&self, content_type: &str, content_id: &str) {
        let key = history_key(content_type, content_id);
        {
            let _guard = lock_io();
            let mut history = self.load_history();
            if history.remove(&key).is_some() {
                let _ = self.write_at(&self.history_path(), &Value::Object(history));
            }
        }
        let dk = dirty_key(&self.data_dir, &key);
        last_written()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&dk);
    }

    pub fn list_continue_watching(&self, limit: usize) -> Vec<ProgressEntry> {
        let history = self.load_history();
        let items: Vec<Value> = history
            .into_values()
            .filter(|entry| {
                if !entry.is_object() {
                    return false;
                }
                let pos = fnum(Some(entry), "position");
                let dur = fnum(Some(entry), "duration");
                if dur <= 60.0 || pos < 15.0 {
                    return false;
                }
                !(pos / dur >= 0.94 || (dur - pos) <= 45.0)
            })
            .collect();
        let sorted = sorted_desc(items, "updatedAt");
        typed_vec(sorted.into_iter().take(limit).collect())
    }

    // --- watchlist (My List) / wishlist aliases -----------------------------

    pub fn load_watchlist(&self) -> Map<String, Value> {
        read_object(&self.watchlist_path())
    }

    pub fn is_in_watchlist(&self, content_type: &str, content_id: &str) -> bool {
        if content_type.is_empty() || content_id.is_empty() {
            return false;
        }
        self.load_watchlist()
            .contains_key(&watchlist_key(content_type, content_id))
    }

    pub fn toggle_watchlist(&self, item_meta: &Value) -> bool {
        let Some((content_type, content_id)) = meta_key(item_meta) else {
            return false;
        };
        let _guard = lock_io();
        let mut watchlist = self.load_watchlist();
        let key = watchlist_key(&content_type, &content_id);
        if watchlist.remove(&key).is_some() {
            let _ = self.write_at(&self.watchlist_path(), &Value::Object(watchlist));
            return false;
        }
        let entry = watchlist_entry(item_meta);
        watchlist.insert(key, entry);
        let _ = self.write_at(&self.watchlist_path(), &Value::Object(watchlist));
        true
    }

    pub fn list_watchlist(&self) -> Vec<WatchlistEntry> {
        let items: Vec<Value> = self.load_watchlist().into_values().collect();
        typed_vec(sorted_desc(items, "addedAt"))
    }

    pub fn is_in_wishlist(&self, content_type: &str, content_id: &str) -> bool {
        self.is_in_watchlist(content_type, content_id)
    }
    pub fn toggle_wishlist(&self, item_meta: &Value) -> bool {
        self.toggle_watchlist(item_meta)
    }
    pub fn list_wishlist(&self) -> Vec<WatchlistEntry> {
        self.list_watchlist()
    }

    // --- recent watched ------------------------------------------------------

    pub fn record_watched(&self, meta: &Value) -> Option<RecentWatchedEntry> {
        if !meta.is_object() {
            return None;
        }
        let content_type = non_empty_str(meta.get("contentType"))?;
        let slug = non_empty_str(meta.get("slug"));
        let content_id = non_empty_str(meta.get("id"));
        let key_tail = match (&slug, &content_id) {
            (Some(s), _) => s.clone(),
            (None, Some(i)) => i.clone(),
            (None, None) => return None,
        };
        let key = format!("{content_type}:{key_tail}");
        let mut entry = Map::new();
        for field in RECENT_WATCHED_FIELDS {
            entry.insert(
                field.to_string(),
                meta.get(field).cloned().unwrap_or(Value::Null),
            );
        }
        entry.insert("watchedAt".into(), json!(now_f64()));
        let entry = Value::Object(entry);
        let _guard = lock_io();
        let mut data = self.recent_raw();
        data.insert(key, entry.clone());
        if data.len() > MAX_RECENT_WATCHED {
            let mut vals: Vec<(String, Value)> = data.into_iter().collect();
            vals.sort_by(|a, b| {
                fnum(Some(&b.1), "watchedAt")
                    .partial_cmp(&fnum(Some(&a.1), "watchedAt"))
                    .unwrap_or(Ordering::Equal)
            });
            vals.truncate(MAX_RECENT_WATCHED);
            data = vals.into_iter().collect();
        }
        let _ = self.write_at(&self.recent_path(), &Value::Object(data));
        serde_json::from_value(entry).ok()
    }

    pub fn remove_recent_watched(&self, content_type: &str, slug_or_id: &str) -> bool {
        if content_type.is_empty() || slug_or_id.is_empty() {
            return false;
        }
        let target = slug_or_id;
        let _guard = lock_io();
        let mut data = self.recent_raw();
        let mut removed = false;
        let direct_key = format!("{content_type}:{target}");
        if data.remove(&direct_key).is_some() {
            removed = true;
        }
        let keys: Vec<String> = data.keys().cloned().collect();
        for k in keys {
            let Some(entry) = data.get(&k) else { continue };
            if !entry.is_object() {
                continue;
            }
            if entry.get("contentType").and_then(|v| v.as_str()) != Some(content_type) {
                continue;
            }
            let slug = py_str(entry.get("slug").unwrap_or(&Value::Null));
            let id = py_str(entry.get("id").unwrap_or(&Value::Null));
            if slug == target || id == target {
                data.remove(&k);
                removed = true;
            }
        }
        if removed {
            let _ = self.write_at(&self.recent_path(), &Value::Object(data));
        }
        removed
    }

    pub fn list_recent_watched(&self, limit: Option<usize>) -> Vec<RecentWatchedEntry> {
        let items: Vec<Value> = self
            .recent_raw()
            .into_values()
            .filter(|v| v.is_object())
            .collect();
        let sorted = sorted_desc(items, "watchedAt");
        let take: Vec<Value> = match limit {
            Some(l) => sorted.into_iter().take(l).collect(),
            None => sorted,
        };
        typed_vec(take)
    }

    pub fn clear_recent_watched(&self) {
        let _guard = lock_io();
        let _ = self.write_at(&self.recent_path(), &json!({}));
    }

    fn recent_raw(&self) -> Map<String, Value> {
        read_object(&self.recent_path())
    }

    // --- watched set (completed movies & episodes) ---------------------------

    fn watched_raw(&self) -> Map<String, Value> {
        read_object(&self.watched_path())
    }

    pub fn mark_watched(
        &self,
        content_type: &str,
        content_id: &str,
        series_slug: Option<&str>,
        season_number: Option<i64>,
        episode_number: Option<i64>,
    ) -> Option<WatchedEntry> {
        if content_type.is_empty() || content_id.is_empty() {
            return None;
        }
        let key = format!("{content_type}:{content_id}");
        let entry = json!({
            "contentType": content_type,
            "id": content_id,
            "seriesSlug": series_slug,
            "seasonNumber": season_number,
            "episodeNumber": episode_number,
            "watchedAt": now_f64(),
        });
        let _guard = lock_io();
        let mut data = self.watched_raw();
        data.insert(key, entry.clone());
        let _ = self.write_at(&self.watched_path(), &Value::Object(data));
        serde_json::from_value(entry).ok()
    }

    pub fn unmark_watched(&self, content_type: &str, content_id: &str) -> bool {
        if content_type.is_empty() || content_id.is_empty() {
            return false;
        }
        let key = format!("{content_type}:{content_id}");
        let _guard = lock_io();
        let mut data = self.watched_raw();
        if data.remove(&key).is_some() {
            let _ = self.write_at(&self.watched_path(), &Value::Object(data));
            return true;
        }
        false
    }

    pub fn is_watched(&self, content_type: &str, content_id: &str) -> bool {
        if content_type.is_empty() || content_id.is_empty() {
            return false;
        }
        self.watched_raw()
            .contains_key(&format!("{content_type}:{content_id}"))
    }

    pub fn toggle_watched(
        &self,
        content_type: &str,
        content_id: &str,
        series_slug: Option<&str>,
        season_number: Option<i64>,
        episode_number: Option<i64>,
    ) -> bool {
        if content_type.is_empty() || content_id.is_empty() {
            return false;
        }
        if self.is_watched(content_type, content_id) {
            self.unmark_watched(content_type, content_id);
            return false;
        }
        self.mark_watched(
            content_type,
            content_id,
            series_slug,
            season_number,
            episode_number,
        );
        true
    }

    pub fn list_watched_for_series(&self, series_slug: &str) -> HashSet<String> {
        let mut out = HashSet::new();
        if series_slug.is_empty() {
            return out;
        }
        for entry in self.watched_raw().values() {
            if !entry.is_object() {
                continue;
            }
            let slug = py_str(entry.get("seriesSlug").unwrap_or(&Value::Null));
            if slug == series_slug {
                if let Some(eid) = entry.get("id") {
                    if !eid.is_null() {
                        out.insert(py_str(eid));
                    }
                }
            }
        }
        out
    }
}

fn watchlist_key(content_type: &str, content_id: &str) -> String {
    format!("{content_type}:{content_id}")
}

fn meta_key(meta: &Value) -> Option<(String, String)> {
    if !meta.is_object() {
        return None;
    }
    let ct = non_empty_str(meta.get("contentType"))?;
    let id = non_empty_str(meta.get("id"))?;
    Some((ct, id))
}

fn watchlist_entry(meta: &Value) -> Value {
    let mut entry = Map::new();
    for field in WATCHLIST_FIELDS {
        entry.insert(
            field.to_string(),
            meta.get(field).cloned().unwrap_or(Value::Null),
        );
    }
    entry.insert("addedAt".into(), json!(now_f64()));
    Value::Object(entry)
}

fn save_progress_at(data_dir: &Path, meta: &Value, position: f64, duration: f64) {
    let Some((ct, cid)) = meta_key(meta) else {
        return;
    };
    if duration <= 60.0 {
        return;
    }
    let key = history_key(&ct, &cid);
    let finished = is_finished(position, duration);
    let history_path = data_dir.join("history.json");
    let dk = dirty_key(data_dir, &key);
    {
        let _guard = lock_io();
        let mut history = read_object(&history_path);
        if finished {
            if history.remove(&key).is_some() {
                let _ = write_json_in(&history_path, &Value::Object(history), Some(data_dir));
            }
            last_written()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(dk, (position, true));
            return;
        }
        if position < 15.0 {
            return;
        }
        let mut entry = match meta {
            Value::Object(m) => m.clone(),
            _ => Map::new(),
        };
        entry.insert("position".into(), json!(round1(position)));
        entry.insert("duration".into(), json!(round1(duration)));
        entry.insert("updatedAt".into(), json!(now_f64() as i64));
        history.insert(key, Value::Object(entry));
        if history.len() > MAX_HISTORY {
            let mut vals: Vec<(String, Value)> = history.into_iter().collect();
            vals.sort_by(|a, b| {
                let av = if a.1.is_object() {
                    fnum(Some(&a.1), "updatedAt")
                } else {
                    0.0
                };
                let bv = if b.1.is_object() {
                    fnum(Some(&b.1), "updatedAt")
                } else {
                    0.0
                };
                bv.partial_cmp(&av).unwrap_or(Ordering::Equal)
            });
            vals.truncate(MAX_HISTORY);
            history = vals.into_iter().collect();
        }
        let _ = write_json_in(&history_path, &Value::Object(history), Some(data_dir));
    }
    last_written()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(dk, (position, false));
}

// ---------------------------------------------------------------------------
// bookmarks + folders
// ---------------------------------------------------------------------------

impl Store {
    fn bookmarks_raw(&self) -> Map<String, Value> {
        read_object(&self.bookmarks_path())
    }

    /// Bookmark entries only (without the `_folders` key).
    pub fn load_bookmarks(&self) -> Map<String, Value> {
        self.bookmarks_raw()
            .into_iter()
            .filter(|(k, v)| k != BOOKMARKS_FOLDERS_KEY && v.is_object())
            .collect()
    }

    pub fn is_bookmarked(&self, content_type: &str, content_id: &str) -> bool {
        if content_type.is_empty() || content_id.is_empty() {
            return false;
        }
        self.load_bookmarks()
            .contains_key(&format!("{content_type}:{content_id}"))
    }

    pub fn get_bookmark(&self, content_type: &str, content_id: &str) -> Option<BookmarkEntry> {
        if content_type.is_empty() || content_id.is_empty() {
            return None;
        }
        let entry = self
            .load_bookmarks()
            .get(&format!("{content_type}:{content_id}"))?
            .clone();
        serde_json::from_value(entry).ok()
    }

    pub fn toggle_bookmark(&self, item_meta: &Value, folder: &str, note: &str) -> bool {
        let Some((content_type, content_id)) = meta_key(item_meta) else {
            return false;
        };
        let key = format!("{content_type}:{content_id}");
        let _guard = lock_io();
        let mut raw = self.bookmarks_raw();
        if raw.get(&key).map(|v| v.is_object()).unwrap_or(false) {
            raw.remove(&key);
            let _ = self.write_at(&self.bookmarks_path(), &Value::Object(raw));
            return false;
        }
        let mut entry = match watchlist_entry(item_meta) {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        entry.insert("folder".into(), json!(clean_folder(folder)));
        entry.insert("note".into(), json!(note));
        entry.insert("bookmarkedAt".into(), json!(now_f64()));
        raw.insert(key, Value::Object(entry));
        let _ = self.write_at(&self.bookmarks_path(), &Value::Object(raw));
        true
    }

    pub fn set_bookmark_folder(
        &self,
        item_meta: &Value,
        folder: &str,
        note: Option<&str>,
    ) -> Option<BookmarkEntry> {
        let (content_type, content_id) = meta_key(item_meta)?;
        let key = format!("{content_type}:{content_id}");
        let _guard = lock_io();
        let mut raw = self.bookmarks_raw();
        let existing = raw
            .get(&key)
            .filter(|v| v.is_object())
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let mut entry = match watchlist_entry(item_meta) {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        for field in WATCHLIST_FIELDS {
            let missing = entry.get(field).map(|v| v.is_null()).unwrap_or(true);
            if missing {
                if let Some(v) = existing.get(field) {
                    if !v.is_null() {
                        entry.insert(field.to_string(), v.clone());
                    }
                }
            }
        }
        entry.insert("folder".into(), json!(clean_folder(folder)));
        let note_val = match note {
            Some(n) => n.to_string(),
            None => py_str(existing.get("note").unwrap_or(&Value::Null)),
        };
        entry.insert("note".into(), json!(note_val));
        let existing_at = existing.get("bookmarkedAt").cloned().unwrap_or(Value::Null);
        let ts = if is_truthy(&existing_at) {
            existing_at
        } else {
            json!(now_f64())
        };
        entry.insert("bookmarkedAt".into(), ts);
        let value = Value::Object(entry);
        raw.insert(key, value.clone());
        let _ = self.write_at(&self.bookmarks_path(), &Value::Object(raw));
        serde_json::from_value(value).ok()
    }

    pub fn remove_bookmark(&self, content_type: &str, content_id: &str) {
        if content_type.is_empty() || content_id.is_empty() {
            return;
        }
        let key = format!("{content_type}:{content_id}");
        let _guard = lock_io();
        let mut raw = self.bookmarks_raw();
        if key != BOOKMARKS_FOLDERS_KEY && raw.remove(&key).is_some() {
            let _ = self.write_at(&self.bookmarks_path(), &Value::Object(raw));
        }
    }

    pub fn list_bookmarks(&self, folder: Option<&str>) -> Vec<BookmarkEntry> {
        let filter = folder
            .map(|f| f.trim())
            .filter(|f| !f.is_empty() && *f != "All");
        let items: Vec<Value> = self
            .load_bookmarks()
            .into_values()
            .filter(|entry| match filter {
                None => true,
                Some(target) => {
                    let ef = entry.get("folder").and_then(|v| v.as_str());
                    let ef = ef.filter(|s| !s.is_empty()).unwrap_or("Favorites");
                    ef == target
                }
            })
            .collect();
        typed_vec(sorted_desc(items, "bookmarkedAt"))
    }

    pub fn list_bookmark_folders(&self) -> Vec<String> {
        let raw = self.bookmarks_raw();
        let mut seen = HashSet::new();
        let mut folders = Vec::new();
        let mut push = |name: &str| {
            let cleaned = name.trim();
            if !cleaned.is_empty() && seen.insert(cleaned.to_string()) {
                folders.push(cleaned.to_string());
            }
        };
        for d in DEFAULT_BOOKMARK_FOLDERS {
            push(d);
        }
        if let Some(Value::Array(custom)) = raw.get(BOOKMARKS_FOLDERS_KEY) {
            for name in custom {
                if !name.is_null() {
                    push(&py_str(name));
                }
            }
        }
        for (k, entry) in &raw {
            if k == BOOKMARKS_FOLDERS_KEY || !entry.is_object() {
                continue;
            }
            if let Some(f) = entry.get("folder") {
                if !f.is_null() {
                    push(&py_str(f));
                }
            }
        }
        folders
    }

    pub fn add_bookmark_folder(&self, name: &str) -> Vec<String> {
        let cleaned = name.trim();
        if cleaned.is_empty() {
            return self.list_bookmark_folders();
        }
        let _guard = lock_io();
        let mut raw = self.bookmarks_raw();
        let mut custom: Vec<Value> = match raw.get(BOOKMARKS_FOLDERS_KEY) {
            Some(Value::Array(a)) => a.clone(),
            _ => Vec::new(),
        };
        let is_default = DEFAULT_BOOKMARK_FOLDERS.contains(&cleaned);
        let already = custom.iter().any(|v| py_str(v) == cleaned);
        if !is_default && !already {
            custom.push(json!(cleaned));
            raw.insert(BOOKMARKS_FOLDERS_KEY.into(), Value::Array(custom));
            let _ = self.write_at(&self.bookmarks_path(), &Value::Object(raw));
        }
        drop(_guard);
        self.list_bookmark_folders()
    }

    // --- scene / timestamp bookmarks ----------------------------------------

    pub fn add_scene_bookmark(
        &self,
        meta: &Value,
        position: f64,
        label: &str,
    ) -> Option<SceneBookmark> {
        if !meta.is_object() {
            return None;
        }
        let content_type = non_empty_str(meta.get("contentType"))?;
        let content_id = match meta.get("contentId") {
            Some(v) if !v.is_null() => v.clone(),
            _ => meta.get("id").cloned().unwrap_or(Value::Null),
        };
        if content_id.is_null() {
            return None;
        }
        let scene_id = new_id_hex12();
        let get = |k: &str| meta.get(k).cloned().unwrap_or(Value::Null);
        let entry = json!({
            "sceneId": scene_id,
            "id": scene_id,
            "contentType": content_type,
            "contentId": content_id,
            "slug": get("slug"),
            "seriesSlug": get("seriesSlug"),
            "seriesTitle": get("seriesTitle"),
            "seasonNumber": get("seasonNumber"),
            "episodeNumber": get("episodeNumber"),
            "title": get("title"),
            "posterPath": get("posterPath"),
            "stillPath": get("stillPath"),
            "position": round1(position),
            "label": label.trim(),
            "createdAt": now_f64(),
        });
        let _guard = lock_io();
        let mut items = read_array(&self.scenes_path());
        items.push(entry.clone());
        let mut sorted = sorted_desc(items, "createdAt");
        sorted.truncate(MAX_SCENES);
        let _ = self.write_at(&self.scenes_path(), &Value::Array(sorted));
        serde_json::from_value(entry).ok()
    }

    pub fn list_scene_bookmarks(
        &self,
        content_type: Option<&str>,
        content_id: Option<&str>,
        series_slug: Option<&str>,
        limit: Option<usize>,
    ) -> Vec<SceneBookmark> {
        let mut filtered = Vec::new();
        for entry in read_array(&self.scenes_path()) {
            if !entry.is_object() {
                continue;
            }
            if let Some(target) = series_slug {
                let entry_series = py_str(entry.get("seriesSlug").unwrap_or(&Value::Null));
                let is_series_entry =
                    entry.get("contentType").and_then(|v| v.as_str()) == Some("tv_series");
                let entry_slug = py_str(entry.get("slug").unwrap_or(&Value::Null));
                let matches = entry_series == target || (is_series_entry && entry_slug == target);
                if !matches {
                    continue;
                }
            }
            if let Some(ct) = content_type {
                if entry.get("contentType").and_then(|v| v.as_str()) != Some(ct) {
                    continue;
                }
            }
            if let Some(cid) = content_id {
                if py_str(entry.get("contentId").unwrap_or(&Value::Null)) != cid {
                    continue;
                }
            }
            filtered.push(entry);
        }
        let sorted = sorted_desc(filtered, "createdAt");
        let take = match limit {
            Some(l) => sorted.into_iter().take(l).collect(),
            None => sorted,
        };
        typed_vec(take)
    }

    pub fn remove_scene_bookmark(&self, scene_id: &str) {
        if scene_id.is_empty() {
            return;
        }
        let _guard = lock_io();
        let items = read_array(&self.scenes_path());
        let (remaining, changed): (Vec<Value>, bool) =
            items
                .iter()
                .cloned()
                .fold((Vec::new(), false), |(mut acc, mut changed), entry| {
                    if entry.is_object()
                        && entry.get("sceneId").and_then(|v| v.as_str()) != Some(scene_id)
                        && entry.get("id").and_then(|v| v.as_str()) != Some(scene_id)
                    {
                        acc.push(entry);
                    } else {
                        changed = true;
                    }
                    (acc, changed)
                });
        if changed {
            let _ = self.write_at(&self.scenes_path(), &Value::Array(remaining));
        }
    }

    // --- missing / request movies tracker ------------------------------------

    pub fn add_missing_request(
        &self,
        title: &str,
        content_type: &str,
        year: &str,
        note: &str,
    ) -> Option<MissingRequest> {
        let cleaned_title = title.trim();
        if cleaned_title.is_empty() {
            return None;
        }
        let raw_ct = content_type.trim();
        let cleaned_type = if raw_ct.is_empty() {
            "movie".to_string()
        } else {
            raw_ct.to_ascii_lowercase()
        };
        let _guard = lock_io();
        let mut items = read_array(&self.requests_path());
        for existing in &items {
            if !existing.is_object() {
                continue;
            }
            let et = existing
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let ect_raw = existing.get("contentType").and_then(|v| v.as_str()).unwrap_or("movie");
            let ect = if ect_raw.trim().is_empty() {
                "movie".to_string()
            } else {
                ect_raw.trim().to_ascii_lowercase()
            };
            if et == cleaned_title.to_ascii_lowercase() && ect == cleaned_type {
                return serde_json::from_value(existing.clone()).ok();
            }
        }
        let entry = json!({
            "id": new_id_hex12(),
            "title": cleaned_title,
            "contentType": cleaned_type,
            "year": year.trim(),
            "note": note.trim(),
            "status": "waiting",
            "matchedSlug": Value::Null,
            "matchedTitle": Value::Null,
            "matchedType": Value::Null,
            "matchedPoster": Value::Null,
            "createdAt": now_f64(),
            "checkedAt": Value::Null,
        });
        items.push(entry.clone());
        let _ = self.write_at(&self.requests_path(), &Value::Array(items));
        serde_json::from_value(entry).ok()
    }

    pub fn list_missing_requests(&self) -> Vec<MissingRequest> {
        let mut valid: Vec<Value> = read_array(&self.requests_path())
            .into_iter()
            .filter(|v| v.is_object())
            .collect();
        valid.sort_by(|a, b| {
            let af = (a.get("status").and_then(|v| v.as_str()) == Some("found")) as u8;
            let bf = (b.get("status").and_then(|v| v.as_str()) == Some("found")) as u8;
            let ka = (af, fnum(Some(a), "createdAt"));
            let kb = (bf, fnum(Some(b), "createdAt"));
            kb.partial_cmp(&ka).unwrap_or(Ordering::Equal)
        });
        typed_vec(valid)
    }

    pub fn remove_missing_request(&self, req_id: &str) {
        if req_id.is_empty() {
            return;
        }
        let _guard = lock_io();
        let items = read_array(&self.requests_path());
        let (remaining, changed): (Vec<Value>, bool) =
            items
                .iter()
                .cloned()
                .fold((Vec::new(), false), |(mut acc, mut changed), entry| {
                    if entry.is_object() && entry.get("id").and_then(|v| v.as_str()) != Some(req_id)
                    {
                        acc.push(entry);
                    } else {
                        changed = true;
                    }
                    (acc, changed)
                });
        if changed {
            let _ = self.write_at(&self.requests_path(), &Value::Array(remaining));
        }
    }

    pub fn update_missing_status(
        &self,
        req_id: &str,
        status: &str,
        matched_item: Option<&Value>,
    ) -> Option<MissingRequest> {
        if req_id.is_empty() || !matches!(status, "waiting" | "found") {
            return None;
        }
        let _guard = lock_io();
        let mut items = read_array(&self.requests_path());
        let mut updated = None;
        for entry in items.iter_mut() {
            if !entry.is_object() {
                continue;
            }
            if entry.get("id").and_then(|v| v.as_str()) != Some(req_id) {
                continue;
            }
            let Some(obj) = entry.as_object_mut() else {
                continue;
            };
            obj.insert("status".into(), json!(status));
            if status == "found" {
                if let Some(meta) = matched_item.filter(|m| m.is_object()) {
                    obj.insert(
                        "matchedSlug".into(),
                        meta.get("slug").cloned().unwrap_or(Value::Null),
                    );
                    obj.insert(
                        "matchedTitle".into(),
                        meta.get("title").cloned().unwrap_or(Value::Null),
                    );
                    obj.insert(
                        "matchedType".into(),
                        meta.get("contentType").cloned().unwrap_or(Value::Null),
                    );
                    obj.insert(
                        "matchedPoster".into(),
                        meta.get("posterPath").cloned().unwrap_or(Value::Null),
                    );
                }
            } else {
                for k in ["matchedSlug", "matchedTitle", "matchedType", "matchedPoster"] {
                    obj.insert(k.into(), Value::Null);
                }
            }
            obj.insert("checkedAt".into(), json!(now_f64()));
            updated = Some(entry.clone());
            break;
        }
        if let Some(v) = &updated {
            let _ = self.write_at(&self.requests_path(), &Value::Array(items));
            return serde_json::from_value(v.clone()).ok();
        }
        None
    }

    // --- search history -------------------------------------------------------

    fn search_history_raw(&self) -> Vec<String> {
        read_array(&self.search_history_path())
            .into_iter()
            .filter_map(|v| match v {
                Value::String(s) if !s.trim().is_empty() => Some(s),
                _ => None,
            })
            .collect()
    }

    pub fn add_search_history(&self, query: &str) -> Vec<String> {
        let cleaned = collapse_ws(query);
        if cleaned.is_empty() {
            return self.list_search_history();
        }
        let low = cleaned.to_lowercase();
        let _guard = lock_io();
        let mut items = self.search_history_raw();
        items.retain(|x| x.to_lowercase() != low);
        items.insert(0, cleaned);
        items.truncate(MAX_SEARCH_HISTORY);
        let _ = self.write_at(&self.search_history_path(), &json!(items));
        items
    }

    /// Most recent 8 searches.
    pub fn list_search_history(&self) -> Vec<String> {
        self.search_history_raw().into_iter().take(8).collect()
    }

    /// `None` = all; `Some(n)` = first `n`.
    pub fn list_search_history_limit(&self, limit: Option<usize>) -> Vec<String> {
        let items = self.search_history_raw();
        match limit {
            Some(l) => items.into_iter().take(l).collect(),
            None => items,
        }
    }

    pub fn remove_search_history(&self, query: &str) -> Vec<String> {
        let cleaned = collapse_ws(query).to_lowercase();
        if cleaned.is_empty() {
            return self.list_search_history();
        }
        let _guard = lock_io();
        let items = self.search_history_raw();
        let old_len = items.len();
        let remaining: Vec<String> = items
            .into_iter()
            .filter(|x| x.to_lowercase() != cleaned)
            .collect();
        if remaining.len() != old_len {
            let _ = self.write_at(&self.search_history_path(), &json!(remaining));
        }
        remaining
    }

    pub fn clear_search_history(&self) {
        let _guard = lock_io();
        let _ = self.write_at(&self.search_history_path(), &json!([]));
    }
}

fn is_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn clean_folder(folder: &str) -> String {
    let t = folder.trim();
    if t.is_empty() {
        "Favorites".to_string()
    } else {
        t.to_string()
    }
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Clean playback meta from a scene bookmark: uses the real content id, never
/// the scene UUID.
pub fn scene_to_play_meta(scene: &Value) -> Value {
    if !scene.is_object() {
        return json!({});
    }
    let real_id = match scene.get("contentId") {
        Some(v) if !v.is_null() => v.clone(),
        _ => scene.get("id").cloned().unwrap_or(Value::Null),
    };
    let get = |k: &str| scene.get(k).cloned().unwrap_or(Value::Null);
    json!({
        "contentType": get("contentType"),
        "id": real_id,
        "slug": get("slug"),
        "seriesSlug": get("seriesSlug"),
        "seriesTitle": get("seriesTitle"),
        "seasonNumber": get("seasonNumber"),
        "episodeNumber": get("episodeNumber"),
        "title": get("title"),
        "posterPath": get("posterPath"),
        "stillPath": get("stillPath"),
    })
}

// ---------------------------------------------------------------------------
// caption prefs + app settings
// ---------------------------------------------------------------------------

fn defaults_map<T: Serialize>(v: &T) -> Map<String, Value> {
    match serde_json::to_value(v) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

fn prefs_raw(store: &Store) -> Map<String, Value> {
    read_object(&store.prefs_path())
}

impl Store {
    pub fn load_caption_prefs(&self) -> CaptionPrefs {
        let prefs = prefs_raw(self);
        let mut merged = defaults_map(&CaptionPrefs::default());
        if let Some(Value::Object(stored)) = prefs.get("captions") {
            for (k, v) in stored {
                merged.insert(k.clone(), v.clone());
            }
        }
        serde_json::from_value(Value::Object(merged)).unwrap_or_default()
    }

    pub fn update_caption_pref(&self, field: &str, value: &Value) -> CaptionPrefs {
        let _guard = lock_io();
        let mut prefs = prefs_raw(self);
        let mut caps = defaults_map(&CaptionPrefs::default());
        if let Some(Value::Object(stored)) = prefs.get("captions") {
            for (k, v) in stored {
                caps.insert(k.clone(), v.clone());
            }
        }
        match field {
            "reset" => caps = defaults_map(&CaptionPrefs::default()),
            "scale" | "opacity" | "position" | "latency" => {
                if let Some(num) = parse_int_trunc(value) {
                    let clamped = match field {
                        "scale" => num.clamp(50, 200),
                        "opacity" => num.clamp(0, 100),
                        "position" => num.clamp(0, 9),
                        _ => num.clamp(-5000, 5000),
                    };
                    caps.insert(field.to_string(), json!(clamped));
                }
            }
            "enabled" => {
                let s = py_str(value);
                let enabled = !matches!(s.as_str(), "0" | "false" | "False" | "no");
                caps.insert("enabled".into(), json!(enabled));
            }
            "font" | "text" | "color" | "language" => {
                caps.insert(field.to_string(), json!(py_str(value)));
            }
            _ => {}
        }
        prefs.insert("captions".into(), Value::Object(caps.clone()));
        let _ = self.write_at(&self.prefs_path(), &Value::Object(prefs));
        serde_json::from_value(Value::Object(caps)).unwrap_or_default()
    }

    pub fn load_settings(&self) -> AppSettings {
        let prefs = prefs_raw(self);
        let defaults = defaults_map(&AppSettings::default());
        let mut merged = defaults.clone();
        if let Some(Value::Object(stored)) = prefs.get("settings") {
            for (k, v) in stored {
                if defaults.contains_key(k) {
                    merged.insert(k.clone(), coerce_setting(k, v));
                }
            }
        }
        serde_json::from_value(Value::Object(merged)).unwrap_or_default()
    }

    pub fn update_setting(&self, key: &str, value: &Value) -> AppSettings {
        let _guard = lock_io();
        let mut prefs = prefs_raw(self);
        let defaults = defaults_map(&AppSettings::default());
        let mut settings = defaults.clone();
        if let Some(Value::Object(stored)) = prefs.get("settings") {
            for (k, v) in stored {
                if defaults.contains_key(k) {
                    settings.insert(k.clone(), coerce_setting(k, v));
                }
            }
        }
        if defaults.contains_key(key) {
            settings.insert(key.to_string(), coerce_setting(key, value));
        }
        prefs.insert("settings".into(), Value::Object(settings.clone()));
        let _ = self.write_at(&self.prefs_path(), &Value::Object(prefs));
        serde_json::from_value(Value::Object(settings)).unwrap_or_default()
    }

    pub fn reset_settings(&self) -> AppSettings {
        let _guard = lock_io();
        let mut prefs = prefs_raw(self);
        let settings = defaults_map(&AppSettings::default());
        prefs.insert("settings".into(), Value::Object(settings.clone()));
        let _ = self.write_at(&self.prefs_path(), &Value::Object(prefs));
        serde_json::from_value(Value::Object(settings)).unwrap_or_default()
    }
}

fn coerce_setting(key: &str, value: &Value) -> Value {
    let defaults = defaults_map(&AppSettings::default());
    let Some(default) = defaults.get(key) else {
        return value.clone();
    };
    match default {
        Value::Bool(_) => {
            if let Value::Bool(b) = value {
                return json!(b);
            }
            let s = py_str(value).trim().to_ascii_lowercase();
            json!(!matches!(s.as_str(), "0" | "false" | "no" | "off" | ""))
        }
        Value::Number(_) => {
            let Some(num) = parse_int_trunc(value) else {
                return default.clone();
            };
            let clamped = match key {
                "max_quality" => num.clamp(0, 2160),
                "skip_intro_secs" => num.clamp(0, 300),
                "skip_outro_secs" => num.clamp(0, 300),
                "window_width" => num.clamp(640, 7680),
                "window_height" => num.clamp(480, 4320),
                _ => num,
            };
            json!(clamped)
        }
        _ => {
            let s = py_str(value).trim().to_string();
            let fallback = default.as_str().unwrap_or("");
            match key {
                "hwdec" => {
                    let lower = s.to_ascii_lowercase();
                    let mapped = match lower.as_str() {
                        "auto" | "d3d11va" | "d3d11va-copy" | "auto-safe" | "no" => lower.as_str(),
                        "vaapi" | "vaapi-copy" => "auto",
                        _ => "",
                    };
                    json!(if mapped.is_empty() { fallback } else { mapped })
                }
                "sub_ass_override" => {
                    if matches!(s.as_str(), "no" | "yes" | "force" | "scale" | "strip") {
                        json!(s)
                    } else {
                        json!(fallback)
                    }
                }
                _ => json!(if s.is_empty() { fallback.to_string() } else { s }),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// missing-request fuzzy matcher (port of browse_view._find_best_search_match)
// ---------------------------------------------------------------------------

fn norm_title(text: &str) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for ch in text.to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(ch);
        } else {
            pending_space = true;
        }
    }
    out
}

fn format_year(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) if !s.is_empty() => s.chars().take(4).collect(),
        Some(Value::Number(n)) => n.to_string().chars().take(4).collect(),
        _ => String::new(),
    }
}

/// Find a close/exact search result for a missing request. Returns item meta
/// (camelCase, MediaItem-compatible) when the score reaches 70.
pub fn score_missing_match(req: &Value, results: &[Value]) -> Option<Value> {
    let target = norm_title(req.get("title").and_then(|v| v.as_str()).unwrap_or(""));
    if target.is_empty() || results.is_empty() {
        return None;
    }
    let req_ct = req
        .get("contentType")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let req_year = match req.get("year") {
        Some(Value::Null) | None => String::new(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(other) => py_str(other).trim().to_string(),
    };
    let target_tokens: HashSet<&str> = target.split_whitespace().collect();
    let target_len = target.chars().count();

    let mut best_score: i64 = 0;
    let mut best_item: Option<Value> = None;
    for item in results {
        let Some(m) = crate::models::unwrap_media_item(item) else {
            continue;
        };
        let cand = norm_title(&m.title);
        if cand.is_empty() {
            continue;
        }
        let mut score: i64 = 0;
        if cand == target {
            score = 100;
        } else if cand.starts_with(&target) || target.starts_with(&cand) {
            let cand_len = cand.chars().count();
            let min_len = cand_len.min(target_len);
            let max_len = cand_len.max(target_len);
            if max_len > 0 && (min_len as f64) / (max_len as f64) >= 0.72 {
                score = 82;
            }
        } else {
            let cand_tokens: HashSet<&str> = cand.split_whitespace().collect();
            if !target_tokens.is_empty() && !cand_tokens.is_empty() {
                let overlap = target_tokens.intersection(&cand_tokens).count();
                let union = target_tokens.union(&cand_tokens).count();
                let jaccard = if union == 0 { 0.0 } else { overlap as f64 / union as f64 };
                if jaccard >= 0.75 {
                    score = (70.0 * jaccard).round_ties_even() as i64;
                }
            }
        }
        if score == 0 {
            continue;
        }
        if !req_ct.is_empty() && m.content_type == req_ct {
            score += 8;
        }
        if !req_year.is_empty() {
            let cand_year = if m
                .release_date
                .as_deref()
                .map(|s| !s.is_empty())
                .unwrap_or(false)
            {
                format_year(Some(&Value::String(m.release_date.clone().unwrap_or_default())))
            } else {
                format_year(Some(&Value::String(m.first_air_date.clone().unwrap_or_default())))
            };
            if cand_year == req_year {
                score += 12;
            }
        }
        if score > best_score {
            best_score = score;
            best_item = serde_json::to_value(&m).ok();
        }
    }
    if best_score >= 70 {
        best_item
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// library backup export / import (bundle version 1)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupCounts {
    pub wishlist: usize,
    pub bookmarks: usize,
    pub bookmark_folders: usize,
    pub scenes: usize,
    pub recent_watched: usize,
    pub watched: usize,
    pub missing_requests: usize,
    pub history: usize,
    pub prefs: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportSummary {
    pub path: String,
    pub version: u32,
    #[serde(flatten)]
    pub counts: BackupCounts,
}

impl Store {
    /// Export all user library stores into one versioned JSON file (v1).
    pub fn export_library_bundle(&self, path: &Path) -> Result<ExportSummary, String> {
        self.flush_progress_timeout(Duration::from_secs(2));
        let raw_bookmarks = self.bookmarks_raw();
        let custom_folders = self.list_bookmark_folders();
        let bookmarks_only: Map<String, Value> = raw_bookmarks
            .into_iter()
            .filter(|(k, v)| k != BOOKMARKS_FOLDERS_KEY && v.is_object())
            .collect();
        let watchlist = self.load_watchlist();
        let scenes = read_array(&self.scenes_path());
        let recent = self.recent_raw();
        let watched = self.watched_raw();
        let requests = read_array(&self.requests_path());
        let history = self.load_history();
        let prefs = prefs_raw(self);

        let bundle = json!({
            "version": 1,
            "exportedAt": now_f64(),
            "wishlist": watchlist,
            "bookmarks": bookmarks_only,
            "bookmark_folders": custom_folders,
            "scenes": scenes,
            "recent_watched": recent,
            "watched": watched,
            "missing_requests": requests,
            "history": history,
            "prefs": prefs,
        });
        write_json_in(path, &bundle, Some(&self.data_dir))?;
        Ok(ExportSummary {
            path: path.to_string_lossy().to_string(),
            version: 1,
            counts: BackupCounts {
                wishlist: watchlist.len(),
                bookmarks: bookmarks_only.len(),
                bookmark_folders: custom_folders.len(),
                scenes: scenes.len(),
                recent_watched: recent.len(),
                watched: watched.len(),
                missing_requests: requests.len(),
                history: history.len(),
                prefs: 0,
            },
        })
    }

    /// Safely merge a library backup JSON bundle into local stores. Newer
    /// timestamps win; scenes and requests dedupe by id / (title, type).
    pub fn import_library_bundle(&self, path: &Path) -> Result<BackupCounts, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let bundle: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let Some(bundle) = bundle.as_object() else {
            return Err("Backup file must contain a JSON object".into());
        };
        let mut counts = BackupCounts::default();
        let _guard = lock_io();

        // Wishlist / watchlist
        if let Some(Value::Object(src_wl)) = bundle.get("wishlist") {
            let mut cur = self.load_watchlist();
            for (k, v) in src_wl {
                if !v.is_object() {
                    continue;
                }
                let newer = match cur.get(k) {
                    None => true,
                    Some(existing) => fnum(Some(v), "addedAt") > fnum(Some(existing), "addedAt"),
                };
                if newer {
                    cur.insert(k.clone(), v.clone());
                    counts.wishlist += 1;
                }
            }
            let _ = self.write_at(&self.watchlist_path(), &Value::Object(cur));
        }

        // Bookmarks + folders
        let src_bm = bundle.get("bookmarks").and_then(|v| v.as_object());
        let src_folders = bundle.get("bookmark_folders").and_then(|v| v.as_array());
        if src_bm.is_some() || src_folders.is_some() {
            let mut raw = self.bookmarks_raw();
            let mut custom: Vec<Value> = match raw.get(BOOKMARKS_FOLDERS_KEY) {
                Some(Value::Array(a)) => a.clone(),
                _ => Vec::new(),
            };
            if let Some(folders) = src_folders {
                for name in folders {
                    let cleaned = if name.is_null() { String::new() } else { py_str(name).trim().to_string() };
                    if cleaned.is_empty() || DEFAULT_BOOKMARK_FOLDERS.contains(&cleaned.as_str()) {
                        continue;
                    }
                    if !custom.iter().any(|c| py_str(c) == cleaned) {
                        custom.push(json!(cleaned));
                        counts.bookmark_folders += 1;
                    }
                }
            }
            if let Some(bm) = src_bm {
                for (k, v) in bm {
                    if k == BOOKMARKS_FOLDERS_KEY || !v.is_object() {
                        continue;
                    }
                    let newer = match raw.get(k) {
                        None => true,
                        Some(existing) => {
                            fnum(Some(v), "bookmarkedAt") > fnum(Some(existing), "bookmarkedAt")
                        }
                    };
                    if newer {
                        raw.insert(k.clone(), v.clone());
                        counts.bookmarks += 1;
                    }
                }
            }
            if !custom.is_empty() {
                raw.insert(BOOKMARKS_FOLDERS_KEY.into(), Value::Array(custom));
            }
            let _ = self.write_at(&self.bookmarks_path(), &Value::Object(raw));
        }

        // Scenes
        if let Some(Value::Array(src_scenes)) = bundle.get("scenes") {
            let mut cur = read_array(&self.scenes_path());
            let mut seen_ids: HashSet<String> = cur
                .iter()
                .filter_map(scene_id_of)
                .collect();
            for e in src_scenes {
                if !e.is_object() {
                    continue;
                }
                let sid = scene_id_of(e);
                if let Some(sid) = &sid {
                    if seen_ids.contains(sid) {
                        continue;
                    }
                    seen_ids.insert(sid.clone());
                }
                cur.push(e.clone());
                counts.scenes += 1;
            }
            let mut sorted = sorted_desc(cur, "createdAt");
            sorted.truncate(MAX_SCENES);
            let _ = self.write_at(&self.scenes_path(), &Value::Array(sorted));
        }

        // Recent watched
        if let Some(Value::Object(src_recent)) = bundle.get("recent_watched") {
            let mut cur = self.recent_raw();
            for (k, v) in src_recent {
                if !v.is_object() {
                    continue;
                }
                let newer = match cur.get(k) {
                    None => true,
                    Some(existing) => {
                        fnum(Some(v), "watchedAt") > fnum(Some(existing), "watchedAt")
                    }
                };
                if newer {
                    cur.insert(k.clone(), v.clone());
                    counts.recent_watched += 1;
                }
            }
            if cur.len() > MAX_RECENT_WATCHED {
                let mut vals: Vec<(String, Value)> = cur.into_iter().collect();
                vals.sort_by(|a, b| {
                    fnum(Some(&b.1), "watchedAt")
                        .partial_cmp(&fnum(Some(&a.1), "watchedAt"))
                        .unwrap_or(Ordering::Equal)
                });
                vals.truncate(MAX_RECENT_WATCHED);
                cur = vals.into_iter().collect();
            }
            let _ = self.write_at(&self.recent_path(), &Value::Object(cur));
        }

        // Watched set
        if let Some(Value::Object(src_watched)) = bundle.get("watched") {
            let mut cur = self.watched_raw();
            for (k, v) in src_watched {
                if !v.is_object() {
                    continue;
                }
                let newer = match cur.get(k) {
                    None => true,
                    Some(existing) => {
                        fnum(Some(v), "watchedAt") > fnum(Some(existing), "watchedAt")
                    }
                };
                if newer {
                    cur.insert(k.clone(), v.clone());
                    counts.watched += 1;
                }
            }
            let _ = self.write_at(&self.watched_path(), &Value::Object(cur));
        }

        // Missing requests
        if let Some(Value::Array(src_reqs)) = bundle.get("missing_requests") {
            let mut cur = read_array(&self.requests_path());
            let mut seen_keys: HashSet<(String, String)> = cur
                .iter()
                .filter(|e| e.is_object())
                .map(request_key)
                .collect();
            for e in src_reqs {
                if !e.is_object() {
                    continue;
                }
                let rk = request_key(e);
                if rk.0.is_empty() || seen_keys.contains(&rk) {
                    continue;
                }
                seen_keys.insert(rk);
                cur.push(e.clone());
                counts.missing_requests += 1;
            }
            let _ = self.write_at(&self.requests_path(), &Value::Array(cur));
        }

        // Watch history (continue watching)
        if let Some(Value::Object(src_hist)) = bundle.get("history") {
            let mut cur = self.load_history();
            for (k, v) in src_hist {
                if !v.is_object() {
                    continue;
                }
                let newer = match cur.get(k) {
                    None => true,
                    Some(existing) => {
                        fnum(Some(v), "updatedAt") > fnum(Some(existing), "updatedAt")
                    }
                };
                if newer {
                    cur.insert(k.clone(), v.clone());
                    counts.history += 1;
                }
            }
            if cur.len() > MAX_HISTORY {
                let mut vals: Vec<(String, Value)> = cur.into_iter().collect();
                vals.sort_by(|a, b| {
                    let av = if a.1.is_object() { fnum(Some(&a.1), "updatedAt") } else { 0.0 };
                    let bv = if b.1.is_object() { fnum(Some(&b.1), "updatedAt") } else { 0.0 };
                    bv.partial_cmp(&av).unwrap_or(Ordering::Equal)
                });
                vals.truncate(MAX_HISTORY);
                cur = vals.into_iter().collect();
            }
            let _ = self.write_at(&self.history_path(), &Value::Object(cur));
        }

        // Prefs (captions + settings)
        if let Some(Value::Object(src_prefs)) = bundle.get("prefs") {
            let mut cur = prefs_raw(self);
            let caps_defaults = defaults_map(&CaptionPrefs::default());
            if let Some(Value::Object(src_caps)) = src_prefs.get("captions") {
                let mut caps = caps_defaults.clone();
                if let Some(Value::Object(cur_caps)) = cur.get("captions") {
                    for (k, v) in cur_caps {
                        caps.insert(k.clone(), v.clone());
                    }
                }
                for (k, v) in src_caps {
                    caps.insert(k.clone(), v.clone());
                }
                cur.insert("captions".into(), Value::Object(caps));
                counts.prefs += 1;
            }
            let settings_defaults = defaults_map(&AppSettings::default());
            if let Some(Value::Object(src_settings)) = src_prefs.get("settings") {
                let mut settings = settings_defaults.clone();
                if let Some(Value::Object(cur_settings)) = cur.get("settings") {
                    for (k, v) in cur_settings {
                        if settings_defaults.contains_key(k) {
                            settings.insert(k.clone(), coerce_setting(k, v));
                        }
                    }
                }
                for (k, v) in src_settings {
                    if settings_defaults.contains_key(k) {
                        settings.insert(k.clone(), coerce_setting(k, v));
                    }
                }
                cur.insert("settings".into(), Value::Object(settings));
                counts.prefs += 1;
            }
            let _ = self.write_at(&self.prefs_path(), &Value::Object(cur));
        }

        Ok(counts)
    }
}

fn scene_id_of(e: &Value) -> Option<String> {
    for key in ["sceneId", "id"] {
        match e.get(key) {
            Some(Value::String(s)) if !s.is_empty() => return Some(s.clone()),
            Some(Value::Number(n)) => return Some(n.to_string()),
            _ => {}
        }
    }
    None
}

fn request_key(e: &Value) -> (String, String) {
    let title = match e.get("title") {
        Some(Value::String(s)) => s.trim().to_ascii_lowercase(),
        Some(Value::Null) | None => String::new(),
        Some(v) => py_str(v).trim().to_ascii_lowercase(),
    };
    let ct_raw = e.get("contentType").and_then(|v| v.as_str()).unwrap_or("movie");
    let ct = if ct_raw.trim().is_empty() {
        "movie".to_string()
    } else {
        ct_raw.trim().to_ascii_lowercase()
    };
    (title, ct)
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempStore {
        store: Store,
        root: PathBuf,
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn temp_store() -> TempStore {
        let n = TEST_DIR_COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "idlix_store_test_{}_{}_{}",
            std::process::id(),
            n,
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let store = Store::with_dirs(root.join("data"), root.join("cache"));
        TempStore { store, root }
    }

    fn movie_meta(ct: &str, id: &str, title: &str) -> Value {
        json!({
            "contentType": ct,
            "id": id,
            "slug": format!("slug-{id}"),
            "title": title,
            "posterPath": "/p.jpg",
            "backdropPath": "/b.jpg",
            "voteAverage": 7.5,
            "releaseDate": "2020-01-01",
            "quality": "HD",
            "numberOfSeasons": 2,
            "hasVideo": true
        })
    }

    #[test]
    fn progress_roundtrip_thresholds_and_prune() {
        let ts = temp_store();
        let s = &ts.store;
        let meta = movie_meta("movie", "m1", "Movie One");

        // duration <= 60 ignored, position < 15 ignored
        s.save_progress(&meta, 30.0, 60.0);
        assert!(s.get_progress("movie", "m1").is_none());
        s.save_progress(&meta, 10.0, 1000.0);
        assert!(s.get_progress("movie", "m1").is_none());

        s.save_progress(&meta, 30.26, 1000.0);
        let p = s.get_progress("movie", "m1").expect("progress saved");
        assert_eq!(p.position, 30.3);
        assert_eq!(p.duration, 1000.0);
        assert_eq!(p.title.as_deref(), Some("Movie One"));
        assert!(p.updated_at > 0.0);
        assert_eq!(s.list_continue_watching(10).len(), 1);

        // near the end (<= 45s left) counts as finished and is removed
        s.save_progress(&meta, 960.0, 1000.0);
        assert!(s.get_progress("movie", "m1").is_none());
        assert!(!s.load_history().contains_key("movie:m1"));
        assert!(s.list_continue_watching(10).is_empty());

        // 0.94 ratio also counts as finished
        s.save_progress(&meta, 100.0, 1000.0);
        assert!(s.get_progress("movie", "m1").is_some());
        s.save_progress(&meta, 940.0, 1000.0);
        assert!(s.load_history().is_empty());

        // prune keeps newest MAX_HISTORY entries
        let mut hist = Map::new();
        for i in 0..45 {
            hist.insert(
                format!("movie:old{i}"),
                json!({"contentType": "movie", "id": format!("old{i}"), "position": 20.0, "duration": 1000.0, "updatedAt": i + 1}),
            );
        }
        s.write_at(&s.history_path(), &Value::Object(hist)).unwrap();
        s.save_progress(&movie_meta("movie", "newest", "Newest"), 20.0, 1000.0);
        let h = s.load_history();
        assert_eq!(h.len(), MAX_HISTORY);
        assert!(h.contains_key("movie:newest"));
        assert!(!h.contains_key("movie:old0"));
        assert!(!h.contains_key("movie:old5"));
        assert!(h.contains_key("movie:old6"));

        // no temp files left behind
        let leftovers: Vec<_> = fs::read_dir(s.data_dir())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
    }

    #[test]
    fn async_progress_dirty_check_and_flush() {
        let ts = temp_store();
        let s = &ts.store;
        let meta = movie_meta("movie", "async1", "Async");
        assert!(!s.save_progress_async(&meta, 30.0, 60.0)); // too short
        assert!(!s.save_progress_async(&meta, 10.0, 1000.0)); // too early

        assert!(s.save_progress_async(&meta, 30.0, 1000.0));
        assert!(!s.save_progress_async(&meta, 31.5, 1000.0)); // under 3s delta
        s.flush_progress();
        let p = s.get_progress("movie", "async1").expect("flushed");
        assert_eq!(p.position, 30.0);

        assert!(s.save_progress_async(&meta, 34.0, 1000.0)); // >= 3s delta
        assert!(!s.save_progress_async(&meta, 35.0, 1000.0));
        s.flush_progress();
        assert_eq!(s.get_progress("movie", "async1").unwrap().position, 34.0);

        assert!(s.save_progress_async(&meta, 990.0, 1000.0)); // finished
        assert!(!s.save_progress_async(&meta, 995.0, 1000.0)); // finished already recorded
        s.flush_progress();
        assert!(s.get_progress("movie", "async1").is_none());
        assert!(!s.load_history().contains_key("movie:async1"));
        assert!(flush_progress_timeout(Duration::from_secs(1)));
    }

    #[test]
    fn watchlist_recent_watched_and_watched_set() {
        let ts = temp_store();
        let s = &ts.store;
        let meta = movie_meta("movie", "m1", "Movie One");

        assert!(s.toggle_watchlist(&meta));
        assert!(s.is_in_watchlist("movie", "m1"));
        assert!(s.is_in_wishlist("movie", "m1"));
        let wl = s.list_watchlist();
        assert_eq!(wl.len(), 1);
        assert_eq!(wl[0].title.as_deref(), Some("Movie One"));
        assert_eq!(wl[0].id, "m1");
        assert_eq!(wl[0].vote_average, 7.5);
        assert!(wl[0].added_at > 0.0);
        assert!(!s.toggle_watchlist(&meta));
        assert!(!s.is_in_watchlist("movie", "m1"));

        // recent watched: keyed by slug when present, updated in place
        let r1 = s
            .record_watched(&json!({"contentType": "tv_series", "id": "e1", "slug": "show-a", "title": "Ep 1", "seriesTitle": "Show", "seasonNumber": 1, "episodeNumber": 1}))
            .unwrap();
        assert_eq!(r1.series_title.as_deref(), Some("Show"));
        let r2 = s
            .record_watched(&json!({"contentType": "tv_series", "id": "e1", "slug": "show-a", "title": "Ep 1b", "seriesTitle": "Show", "seasonNumber": 1, "episodeNumber": 1}))
            .unwrap();
        assert!(r2.watched_at >= r1.watched_at);
        assert_eq!(s.list_recent_watched(None).len(), 1);
        assert_eq!(s.list_recent_watched(None)[0].title.as_deref(), Some("Ep 1b"));
        assert!(s.remove_recent_watched("tv_series", "show-a"));
        assert!(s.list_recent_watched(None).is_empty());
        s.record_watched(&json!({"contentType": "movie", "id": "m9", "title": "No Slug"})).unwrap();
        assert_eq!(s.list_recent_watched(Some(5)).len(), 1);
        assert!(s.remove_recent_watched("movie", "m9")); // matched by id
        assert!(!s.remove_recent_watched("movie", "m9"));
        s.record_watched(&json!({"contentType": "movie", "id": "m10"})).unwrap();
        s.clear_recent_watched();
        assert!(s.list_recent_watched(None).is_empty());

        // watched set
        assert!(s.toggle_watched("episode", "ep1", Some("show-a"), Some(1), Some(2)));
        assert!(s.is_watched("episode", "ep1"));
        let entry = s.watched_raw();
        let e = &entry["episode:ep1"];
        assert_eq!(e["seriesSlug"], "show-a");
        assert_eq!(e["seasonNumber"], 1);
        assert_eq!(e["episodeNumber"], 2);
        let ids = s.list_watched_for_series("show-a");
        assert!(ids.contains("ep1"));
        assert!(s.list_watched_for_series("other").is_empty());
        assert!(!s.toggle_watched("episode", "ep1", None, None, None));
        assert!(!s.is_watched("episode", "ep1"));
        // only the series id (not slug) is matched: key format keeps the raw id
        assert!(!s.unmark_watched("episode", "nope"));
    }

    #[test]
    fn bookmarks_folders_notes_and_removal() {
        let ts = temp_store();
        let s = &ts.store;
        let meta = movie_meta("movie", "bm1", "Bookmarked");
        assert!(!s.is_bookmarked("movie", "bm1"));
        assert!(s.toggle_bookmark(&meta, "", ""));
        assert!(s.is_bookmarked("movie", "bm1"));
        let b = s.get_bookmark("movie", "bm1").unwrap();
        assert_eq!(b.folder, "Favorites");
        assert_eq!(b.note, "");
        assert_eq!(b.title.as_deref(), Some("Bookmarked"));
        assert!(b.bookmarked_at > 0.0);
        assert!(!s.toggle_bookmark(&meta, "Favorites", ""));
        assert!(!s.is_bookmarked("movie", "bm1"));

        assert_eq!(
            s.list_bookmark_folders(),
            vec!["Favorites".to_string(), "Rewatch".into(), "Weekend".into()]
        );
        let folders = s.add_bookmark_folder("  Anime  ");
        assert_eq!(folders.last().map(String::as_str), Some("Anime"));
        // duplicates and defaults are ignored
        assert_eq!(s.add_bookmark_folder("Anime"), folders);
        assert_eq!(s.add_bookmark_folder("Favorites"), folders);

        let meta2 = movie_meta("movie", "bm2", "Second");
        assert!(s.toggle_bookmark(&meta2, "Anime", "first note"));
        let upd = s.set_bookmark_folder(&meta2, "Rewatch", None).unwrap();
        assert_eq!(upd.folder, "Rewatch");
        assert_eq!(upd.note, "first note");
        assert_eq!(s.list_bookmarks(Some("Rewatch")).len(), 1);
        assert_eq!(s.list_bookmarks(Some("Anime")).len(), 0);
        assert_eq!(s.list_bookmarks(Some("All")).len(), 1);
        assert_eq!(s.list_bookmarks(None).len(), 1);

        // folder-only meta keeps previous fields + timestamp
        let meta2_sparse = json!({"contentType": "movie", "id": "bm2"});
        let upd2 = s.set_bookmark_folder(&meta2_sparse, "Weekend", Some("new note")).unwrap();
        assert_eq!(upd2.title.as_deref(), Some("Second"));
        assert_eq!(upd2.note, "new note");
        assert_eq!(upd2.bookmarked_at, upd.bookmarked_at);
        assert!(s.list_bookmark_folders().contains(&"Weekend".to_string()));
        // custom folder list survives
        let raw = s.bookmarks_raw();
        assert!(raw[BOOKMARKS_FOLDERS_KEY].as_array().unwrap().iter().any(|v| v == "Anime"));

        // set_bookmark_folder also creates when missing
        let m3 = movie_meta("tv_series", "bm3", "Third");
        let created = s.set_bookmark_folder(&m3, "Anime", Some("x")).unwrap();
        assert_eq!(created.content_type, "tv_series");
        assert_eq!(s.list_bookmarks(Some("Anime")).len(), 1);
        s.remove_bookmark("movie", "bm2");
        assert_eq!(s.list_bookmarks(None).len(), 1);
        s.remove_bookmark("tv_series", "bm3");
        assert!(s.list_bookmarks(None).is_empty());
    }

    #[test]
    fn scene_bookmarks_filters_and_play_meta() {
        let ts = temp_store();
        let s = &ts.store;
        let ep = json!({
            "contentType": "episode",
            "id": "ep1",
            "slug": "show-a",
            "seriesSlug": "show-a",
            "seriesTitle": "Show A",
            "seasonNumber": 1,
            "episodeNumber": 2,
            "title": "Ep Two",
            "posterPath": "/p.jpg",
            "stillPath": "/s.jpg"
        });
        let sc = s.add_scene_bookmark(&ep, 12.345, "  Best part  ").unwrap();
        assert_eq!(sc.position, 12.3);
        assert_eq!(sc.label, "Best part");
        assert_eq!(sc.scene_id.len(), 12);
        assert_eq!(sc.content_id, "ep1");
        assert!(!sc.scene_id.is_empty());
        let movie_sc = s
            .add_scene_bookmark(&json!({"contentType": "movie", "id": "m1", "title": "Film"}), 5.0, "")
            .unwrap();
        assert_eq!(movie_sc.label, "");
        let tv_sc = s
            .add_scene_bookmark(&json!({"contentType": "tv_series", "id": "t1", "slug": "tv-slug"}), 6.0, "")
            .unwrap();
        assert_eq!(tv_sc.content_id, "t1");

        assert_eq!(s.list_scene_bookmarks(None, None, None, None).len(), 3);
        assert_eq!(s.list_scene_bookmarks(Some("episode"), None, None, None).len(), 1);
        assert_eq!(s.list_scene_bookmarks(None, Some("m1"), None, None).len(), 1);
        assert_eq!(s.list_scene_bookmarks(None, None, Some("show-a"), None).len(), 1);
        assert_eq!(s.list_scene_bookmarks(None, None, Some("tv-slug"), None).len(), 1);
        assert_eq!(s.list_scene_bookmarks(None, None, Some("nope"), None).len(), 0);
        assert_eq!(s.list_scene_bookmarks(None, None, None, Some(2)).len(), 2);

        let play = scene_to_play_meta(&serde_json::to_value(&sc).unwrap());
        assert_eq!(play["id"], "ep1");
        assert_eq!(play["contentType"], "episode");
        assert_eq!(play["seriesSlug"], "show-a");
        assert_eq!(play["seasonNumber"], 1);
        assert!(scene_to_play_meta(&json!("x")).as_object().unwrap().is_empty());

        s.remove_scene_bookmark(&sc.scene_id);
        assert_eq!(s.list_scene_bookmarks(None, None, None, None).len(), 2);
        s.remove_scene_bookmark("does-not-exist");
        assert_eq!(s.list_scene_bookmarks(None, None, None, None).len(), 2);
    }

    #[test]
    fn missing_requests_lifecycle_and_fuzzy_match() {
        let ts = temp_store();
        let s = &ts.store;
        assert!(s.add_missing_request("   ", "movie", "", "").is_none());
        let r = s.add_missing_request("  The Matrix  ", "", "1999", "  note ").unwrap();
        assert_eq!(r.title, "The Matrix");
        assert_eq!(r.content_type, "movie");
        assert_eq!(r.year, "1999");
        assert_eq!(r.status, "waiting");
        assert!(r.checked_at.is_none());
        let dup = s.add_missing_request("the matrix", "movie", "2000", "").unwrap();
        assert_eq!(dup.id, r.id);
        assert_eq!(s.list_missing_requests().len(), 1);
        let r2 = s.add_missing_request("Other Show", "TV_SERIES", "", "").unwrap();
        assert_eq!(r2.content_type, "tv_series");

        // update to found (with matched meta), then back to waiting clears fields
        let matched = json!({"slug": "the-matrix", "title": "The Matrix", "contentType": "movie", "posterPath": "/matrix.jpg"});
        let found = s.update_missing_status(&r.id, "found", Some(&matched)).unwrap();
        assert_eq!(found.status, "found");
        assert_eq!(found.matched_slug.as_deref(), Some("the-matrix"));
        assert_eq!(found.matched_poster.as_deref(), Some("/matrix.jpg"));
        assert!(found.checked_at.is_some());
        // found rows sort first
        assert_eq!(s.list_missing_requests()[0].status, "found");
        let waiting = s.update_missing_status(&r.id, "waiting", None).unwrap();
        assert_eq!(waiting.status, "waiting");
        assert!(waiting.matched_slug.is_none());
        assert!(s.update_missing_status(&r.id, "bogus", None).is_none());
        assert!(s.update_missing_status("missing-id", "found", None).is_none());

        s.remove_missing_request(&r2.id);
        assert_eq!(s.list_missing_requests().len(), 1);
        assert!(s.update_missing_status(&r.id, "found", Some(&matched)).is_some());

        // fuzzy matcher
        let exact = json!({"id": 1, "title": "The Matrix", "releaseDate": "1999-03-31", "contentType": "movie"});
        let prefix_ok = json!({"id": 2, "title": "The Matrixes", "releaseDate": "2003-05-15", "contentType": "movie"});
        let tokens = json!({"id": 3, "title": "Matrix The", "releaseDate": "1999-01-01", "contentType": "movie"});
        let far = json!({"id": 4, "title": "Completely Different", "contentType": "movie"});
        let req = json!({"title": "The Matrix", "contentType": "movie", "year": "1999"});

        let m = score_missing_match(&req, &[far.clone(), prefix_ok.clone(), exact.clone()]).unwrap();
        assert_eq!(m["id"], "1");
        assert_eq!(m["title"], "The Matrix");
        assert_eq!(m["contentType"], "movie");
        // only prefix candidate: 82 + 8 (same type) = 90 -> match, year mismatch doesn't matter
        let m2 = score_missing_match(&req, &[prefix_ok]).unwrap();
        assert_eq!(m2["id"], "2");
        // token jaccard = 2/2 = 1 -> 70; +8 same type -> 78; year +12 = 90 -> match
        let m3 = score_missing_match(&json!({"title": "The Matrix", "contentType": "movie"}), &[tokens]).unwrap();
        assert_eq!(m3["id"], "3");
        // token jaccard without type bonus: 70 >= 70
        let m4 = score_missing_match(&json!({"title": "The Matrix", "contentType": "tv_series"}), &[json!({"id": 5, "title": "Matrix The"})]).unwrap();
        assert_eq!(m4["id"], "5");
        assert!(score_missing_match(&req, &[far.clone()]).is_none());
        // prefix too short: "the mat" (7) vs "the matrix" (10) -> 0.7 < 0.72, no tokens match
        assert!(score_missing_match(&json!({"title": "The Mat"}), &[exact.clone()]).is_none());
        // short prefix that passes 0.72: "the matri" (9/10 = 0.9) -> 82 + 8 = 90
        assert!(score_missing_match(&json!({"title": "The Matri", "contentType": "movie"}), &[exact]).is_some());
        assert!(score_missing_match(&req, &[]).is_none());
        assert!(score_missing_match(&json!({"title": "!!!"}), &[far]).is_none());
    }

    #[test]
    fn search_history_rules() {
        let ts = temp_store();
        let s = &ts.store;
        let first = s.add_search_history("  Dune   Part   Two ");
        assert_eq!(first, vec!["Dune Part Two"]);
        for i in 0..15 {
            s.add_search_history(&format!("query {i}"));
        }
        let all = s.list_search_history_limit(None);
        assert_eq!(all.len(), MAX_SEARCH_HISTORY);
        assert_eq!(all[0], "query 14");
        assert!(!all.contains(&"Dune Part Two".to_string()));
        let deduped = s.add_search_history("QUERY 10");
        assert_eq!(deduped.len(), MAX_SEARCH_HISTORY);
        assert_eq!(deduped[0], "QUERY 10");
        assert_eq!(deduped.iter().filter(|x| x.eq_ignore_ascii_case("query 10")).count(), 1);
        assert_eq!(s.list_search_history().len(), 8);
        let after_remove = s.remove_search_history("  query   10 ");
        assert_eq!(after_remove.len(), MAX_SEARCH_HISTORY - 1);
        assert!(!after_remove.iter().any(|x| x.eq_ignore_ascii_case("query 10")));
        assert_eq!(s.add_search_history("   "), s.list_search_history());
        s.clear_search_history();
        assert!(s.list_search_history_limit(None).is_empty());
    }

    #[test]
    fn captions_and_settings_coercion() {
        let ts = temp_store();
        let s = &ts.store;
        let c = s.load_caption_prefs();
        assert_eq!(c, CaptionPrefs::default());
        assert_eq!(c.language, "id");
        assert!(c.enabled);

        assert_eq!(s.update_caption_pref("scale", &json!("120.9")).scale, 120);
        assert_eq!(s.update_caption_pref("scale", &json!(1000)).scale, 200);
        assert_eq!(s.update_caption_pref("scale", &json!(1)).scale, 50);
        assert_eq!(s.update_caption_pref("opacity", &json!(-5)).opacity, 0);
        assert_eq!(s.update_caption_pref("position", &json!(12)).position, 9);
        assert_eq!(s.update_caption_pref("latency", &json!(-9000)).latency, -5000);
        assert_eq!(s.update_caption_pref("latency", &json!(250)).latency, 250);
        // invalid numeric leaves prior value untouched
        assert_eq!(s.update_caption_pref("latency", &json!("abc")).latency, 250);
        assert_eq!(s.update_caption_pref("font", &json!("Inter")).font, "Inter");
        assert_eq!(s.update_caption_pref("text", &json!("#00FF00")).text, "#00FF00");
        assert_eq!(s.update_caption_pref("language", &json!("en")).language, "en");

        assert!(!s.update_caption_pref("enabled", &json!("false")).enabled);
        assert!(s.update_caption_pref("enabled", &json!(true)).enabled);
        assert!(!s.update_caption_pref("enabled", &json!("0")).enabled);
        assert!(!s.update_caption_pref("enabled", &json!("False")).enabled);
        assert!(!s.update_caption_pref("enabled", &json!("no")).enabled);
        assert!(s.update_caption_pref("enabled", &json!("yes")).enabled);
        assert!(s.update_caption_pref("enabled", &json!(1)).enabled);
        let reset = s.update_caption_pref("reset", &json!(""));
        assert_eq!(reset, CaptionPrefs::default());

        // settings defaults + coercion
        let d = s.load_settings();
        assert_eq!(d, AppSettings::default());
        assert_eq!(d.hwdec, "auto");
        assert_eq!(d.max_quality, 720);
        assert!(d.low_ram_mode);
        assert!(d.sub_enabled);
        assert!(d.autoplay_next);
        assert_eq!(d.skip_intro_secs, 85);
        assert_eq!(d.skip_outro_secs, 90);

        assert_eq!(s.update_setting("hwdec", &json!("vaapi")).hwdec, "auto");
        assert_eq!(s.update_setting("hwdec", &json!("vaapi-copy")).hwdec, "auto");
        assert_eq!(s.update_setting("hwdec", &json!("d3d11va")).hwdec, "d3d11va");
        assert_eq!(s.update_setting("hwdec", &json!("d3d11va-copy")).hwdec, "d3d11va-copy");
        assert_eq!(s.update_setting("hwdec", &json!("auto-safe")).hwdec, "auto-safe");
        assert_eq!(s.update_setting("hwdec", &json!("no")).hwdec, "no");
        assert_eq!(s.update_setting("hwdec", &json!("bogus")).hwdec, "auto");

        assert_eq!(s.update_setting("max_quality", &json!("1080")).max_quality, 1080);
        assert_eq!(s.update_setting("max_quality", &json!(9999)).max_quality, 2160);
        assert_eq!(s.update_setting("max_quality", &json!(-5)).max_quality, 0);
        assert_eq!(s.update_setting("skip_intro_secs", &json!(999)).skip_intro_secs, 300);
        assert_eq!(s.update_setting("skip_outro_secs", &json!(999)).skip_outro_secs, 300);
        assert_eq!(s.update_setting("skip_outro_secs", &json!(-2)).skip_outro_secs, 0);
        assert_eq!(s.update_setting("window_width", &json!(10)).window_width, 640);
        assert_eq!(s.update_setting("window_width", &json!(99999)).window_width, 7680);
        assert_eq!(s.update_setting("window_height", &json!(10)).window_height, 480);
        assert_eq!(s.update_setting("window_height", &json!(99999)).window_height, 4320);

        assert_eq!(s.update_setting("sub_ass_override", &json!("bogus")).sub_ass_override, "strip");
        assert_eq!(s.update_setting("sub_ass_override", &json!("scale")).sub_ass_override, "scale");
        assert_eq!(s.update_setting("audio_lang", &json!("  ")).audio_lang, "en");
        assert_eq!(s.update_setting("sub_lang", &json!("en")).sub_lang, "en");

        assert!(!s.update_setting("volume_boost", &json!("off")).volume_boost);
        assert!(!s.update_setting("volume_boost", &json!("0")).volume_boost);
        assert!(s.update_setting("volume_boost", &json!("yes")).volume_boost);
        assert!(!s.update_setting("autoplay_next", &json!(false)).autoplay_next);
        assert!(!s.update_setting("low_ram_mode", &json!("false")).low_ram_mode);
        assert!(s.update_setting("window_maximized", &json!(true)).window_maximized);
        assert!(!s.update_setting("sub_enabled", &json!("")).sub_enabled);

        // unknown key leaves settings intact
        let before = s.load_settings();
        assert_eq!(s.update_setting("not_a_key", &json!("x")), before);

        // hand-corrupted prefs.json is coerced on load and unknown keys ignored
        let mut prefs = prefs_raw(s);
        prefs.insert(
            "settings".into(),
            json!({
                "hwdec": "vaapi-copy",
                "max_quality": "500.7",
                "skip_intro_secs": "abc",
                "window_width": 1,
                "volume_boost": "off",
                "unknown_future": 1
            }),
        );
        s.write_at(&s.prefs_path(), &Value::Object(prefs)).unwrap();
        let loaded = s.load_settings();
        assert_eq!(loaded.hwdec, "auto");
        assert_eq!(loaded.max_quality, 500);
        assert_eq!(loaded.skip_intro_secs, 85);
        assert_eq!(loaded.window_width, 640);
        assert!(!loaded.volume_boost);
        assert_eq!(loaded.audio_lang, "en");

        // reset fixes everything; captions preserved
        s.update_setting("max_quality", &json!(1080));
        s.update_caption_pref("font", &json!("Inter"));
        let reset_s = s.reset_settings();
        assert_eq!(reset_s, AppSettings::default());
        assert_eq!(s.load_caption_prefs().font, "Inter");
    }

    #[test]
    fn backup_export_import_merge_v1() {
        let a = temp_store();
        let sa = &a.store;
        sa.toggle_watchlist(&movie_meta("movie", "m1", "Movie One"));
        sa.toggle_bookmark(&movie_meta("movie", "b1", "Book One"), "Anime", "note");
        sa.add_bookmark_folder("Anime");
        sa.add_scene_bookmark(&json!({"contentType": "movie", "id": "m1", "title": "Movie One"}), 42.0, "scene").unwrap();
        sa.record_watched(&json!({"contentType": "movie", "id": "m1", "slug": "slug-m1", "title": "Movie One"})).unwrap();
        sa.mark_watched("movie", "m1", None, None, None);
        sa.add_missing_request("Desired Film", "movie", "2021", "").unwrap();
        sa.save_progress(&movie_meta("movie", "m1", "Movie One"), 100.0, 1000.0);
        sa.update_caption_pref("font", &json!("Inter"));
        sa.update_setting("max_quality", &json!(1080));

        let path = a.root.join("out").join("backup.json");
        let summary = sa.export_library_bundle(&path).unwrap();
        assert_eq!(summary.version, 1);
        assert_eq!(summary.counts.wishlist, 1);
        assert_eq!(summary.counts.bookmarks, 1);
        assert_eq!(summary.counts.bookmark_folders, 4); // 3 defaults + Anime
        assert_eq!(summary.counts.scenes, 1);
        assert_eq!(summary.counts.recent_watched, 1);
        assert_eq!(summary.counts.watched, 1);
        assert_eq!(summary.counts.missing_requests, 1);
        assert_eq!(summary.counts.history, 1);

        let bundle = read_json(&path, Value::Null);
        assert_eq!(bundle["version"], 1);
        assert!(bundle["exportedAt"].as_f64().unwrap() > 0.0);
        assert!(bundle["bookmarks"].get(BOOKMARKS_FOLDERS_KEY).is_none());
        assert_eq!(bundle["prefs"]["settings"]["max_quality"], 1080);
        assert_eq!(bundle["prefs"]["captions"]["font"], "Inter");
        assert!(bundle["scenes"].is_array());
        assert!(bundle["missing_requests"].is_array());

        // import into a fresh store
        let b = temp_store();
        let sb = &b.store;
        let counts = sb.import_library_bundle(&path).unwrap();
        assert_eq!(counts.wishlist, 1);
        assert_eq!(counts.bookmarks, 1);
        assert_eq!(counts.bookmark_folders, 1); // only the custom folder is counted
        assert_eq!(counts.scenes, 1);
        assert_eq!(counts.recent_watched, 1);
        assert_eq!(counts.watched, 1);
        assert_eq!(counts.missing_requests, 1);
        assert_eq!(counts.history, 1);
        assert_eq!(counts.prefs, 2);

        assert!(sb.is_in_watchlist("movie", "m1"));
        assert_eq!(sb.get_bookmark("movie", "b1").unwrap().note, "note");
        assert!(sb.list_bookmark_folders().contains(&"Anime".to_string()));
        assert_eq!(sb.list_scene_bookmarks(None, None, None, None)[0].label, "scene");
        assert_eq!(sb.list_recent_watched(None).len(), 1);
        assert!(sb.is_watched("movie", "m1"));
        assert_eq!(sb.list_missing_requests().len(), 1);
        assert_eq!(sb.get_progress("movie", "m1").unwrap().position, 100.0);
        assert_eq!(sb.load_caption_prefs().font, "Inter");
        assert_eq!(sb.load_settings().max_quality, 1080);

        // second import is a no-op apart from prefs, which always merge (as on Linux)
        let counts2 = sb.import_library_bundle(&path).unwrap();
        assert_eq!(counts2, BackupCounts { prefs: 2, ..BackupCounts::default() });

        // newer entries win, older ones don't overwrite; caps preserved
        let mut newer = bundle.clone();
        let bm = newer["wishlist"]["movie:m1"].as_object_mut().unwrap();
        let old_at = bm["addedAt"].as_f64().unwrap();
        bm["title"] = json!("Newer Title");
        bm["addedAt"] = json!(old_at + 100.0);
        sb.remove_recent_watched("movie", "slug-m1");
        sb.remove_bookmark("movie", "b1");
        sb.remove_scene_bookmark(&sb.list_scene_bookmarks(None, None, None, None)[0].scene_id);
        sb.remove_missing_request(&sb.list_missing_requests()[0].id);
        sb.unmark_watched("movie", "m1");
        sb.remove_history("movie", "m1");
        let p2 = b.root.join("newer.json");
        write_json(&p2, &newer).unwrap();
        let c3 = sb.import_library_bundle(&p2).unwrap();
        assert_eq!(c3.wishlist, 1);
        assert_eq!(sb.list_watchlist()[0].title.as_deref(), Some("Newer Title"));
        assert_eq!(c3.bookmarks, 1);
        assert_eq!(c3.scenes, 1);
        assert_eq!(c3.recent_watched, 1);
        assert_eq!(c3.missing_requests, 1);
        assert_eq!(c3.history, 1);
        assert_eq!(c3.watched, 1); // re-added after local unmark
        let same = sb.import_library_bundle(&p2).unwrap();
        assert_eq!(same.watched, 0); // same timestamp -> not newer
        assert_eq!(same.wishlist, 0);

        // old timestamp must not overwrite
        let mut older = bundle.clone();
        older["wishlist"]["movie:m1"]["title"] = json!("Older Title");
        older["wishlist"]["movie:m1"]["addedAt"] = json!(old_at - 100.0);
        let p3 = b.root.join("older.json");
        write_json(&p3, &older).unwrap();
        let c4 = sb.import_library_bundle(&p3).unwrap();
        assert_eq!(c4.wishlist, 0);
        assert_eq!(sb.list_watchlist()[0].title.as_deref(), Some("Newer Title"));

        // invalid bundles error out
        let bad = b.root.join("bad.json");
        fs::write(&bad, "[1,2,3]").unwrap();
        assert!(sb.import_library_bundle(&bad).is_err());
        assert!(sb.import_library_bundle(&b.root.join("absent.json")).is_err());
    }
}



