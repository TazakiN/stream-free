#![allow(dead_code)]

use std::collections::HashMap;

use idlix_windows::models::{
    BookmarkEntry, CatalogPage, CollectionDetail, CollectionSummary, EpisodeItem, FilterOptions,
    HomepageData, MediaItem, ProgressEntry, RecentWatchedEntry, SceneBookmark, SeasonInfo,
    TrendingSearch, WatchlistEntry,
};
use serde_json::{json, Value};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;

use super::player::PlaylistEntry;
use super::theme::D2DResources;

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

pub const TOP_BAR_H: f32 = 60.0;
pub const PLAYER_BAR_H: f32 = 44.0;
pub const WIN_BTN_W: f32 = 44.0;
pub const WIN_CONTROLS_W: f32 = WIN_BTN_W * 3.0;
pub const PAGE_PAD_X: f32 = 32.0;
pub const MAX_NAV_STACK: usize = 40;

pub const GPU_CACHE_MAX_ENTRIES: usize = 48;
pub const GPU_CACHE_MAX_BYTES: usize = 12 * 1024 * 1024; // 12 MiB pixel budget
pub const GPU_CACHE_MAX_ENTRIES_LOW: usize = 48;
pub const GPU_CACHE_MAX_BYTES_LOW: usize = 12 * 1024 * 1024; // 12 MiB pixel budget

pub const TABS: [&str; 6] = [
    "Home",
    "TV Shows",
    "Movies",
    "New & Popular",
    "Universes",
    "Library",
];

pub const MOOD_GENRES: [&str; 11] = [
    "Anime",
    "Action",
    "Sci-Fi",
    "Animation",
    "Thriller",
    "Horror",
    "Comedy",
    "Drama",
    "Fantasy",
    "Romance",
    "Crime",
];

pub const SORT_OPTIONS: [(&str, &str); 4] = [
    ("popular", "Popular"),
    ("latest", "Latest"),
    ("release", "Release"),
    ("rating", "Rating"),
];

pub const CATALOG_PRESETS: [&str; 12] = [
    "All",
    "Anime",
    "Korean",
    "Indonesian",
    "2026",
    "2025",
    "2024",
    "Action",
    "Sci-Fi",
    "Horror",
    "Comedy",
    "Romance",
];

pub const POPULAR_FILTERS: [&str; 6] = ["All", "Movies", "TV Shows", "Anime", "2026", "2025"];

// ---------------------------------------------------------------------------
// Navigation & View state
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tab {
    Home = 0,
    TvShows = 1,
    Movies = 2,
    NewPopular = 3,
    Universes = 4,
    Library = 5,
}

impl Tab {
    pub fn from_index(i: usize) -> Self {
        match i {
            1 => Tab::TvShows,
            2 => Tab::Movies,
            3 => Tab::NewPopular,
            4 => Tab::Universes,
            5 => Tab::Library,
            _ => Tab::Home,
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Browse(Tab),
    Search(String),
    Movie(String),
    Series(String),
    Collection(String),
}

impl Route {
    pub fn is_detail(&self) -> bool {
        matches!(self, Route::Movie(_) | Route::Series(_) | Route::Collection(_))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibTab {
    ToWatch = 0,
    Bookmarks = 1,
    History = 2,
    Missing = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchFilter {
    All,
    Movies,
    TvShows,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogFilter {
    pub preset: String,
    pub sort: String,
    pub genre: String,
    pub country: String,
    pub year: String,
    pub quality: String,
}

impl Default for CatalogFilter {
    fn default() -> Self {
        Self {
            preset: "All".into(),
            sort: "popular".into(),
            genre: String::new(),
            country: String::new(),
            year: String::new(),
            quality: String::new(),
        }
    }
}

#[derive(Debug, Default)]
pub struct CatalogState {
    pub filter: CatalogFilter,
    pub options: Option<FilterOptions>,
    pub items: Vec<MediaItem>,
    pub page: u32,
    pub total_pages: u32,
    pub total: u32,
    pub loading: bool,
    pub loading_more: bool,
    pub error: Option<String>,
    pub generation: u64,
}

impl CatalogState {
    pub fn has_more(&self) -> bool {
        self.page > 0 && self.total_pages > 0 && self.page < self.total_pages
    }
}

#[derive(Debug, Clone, Default)]
pub struct PersonalizedRow {
    pub seed_title: String,
    pub items: Vec<MediaItem>,
}

#[derive(Debug, Default)]
pub struct HomeState {
    pub data: Option<HomepageData>,
    pub collections: Vec<CollectionSummary>,
    pub personalized: Vec<PersonalizedRow>,
    pub hero_items: Vec<MediaItem>,
    pub hero_index: usize,
    pub loading: bool,
    pub error: Option<String>,
    pub generation: u64,
}

#[derive(Debug, Default)]
pub struct DetailState {
    pub slug: String,
    pub is_series: bool,
    pub item: Option<MediaItem>,
    pub selected_season: i64,
    pub season_info: Option<SeasonInfo>,
    pub season_loading: bool,
    pub season_generation: u64,
    pub episode_grid_mode: Option<bool>,
    pub related: Vec<MediaItem>,
    pub loading: bool,
    pub error: Option<String>,
    pub generation: u64,
}

#[derive(Debug, Default)]
pub struct CollectionDetailState {
    pub slug: String,
    pub detail: Option<CollectionDetail>,
    pub loading: bool,
    pub error: Option<String>,
    pub generation: u64,
}

#[derive(Debug, Default)]
pub struct SearchState {
    pub query: String,
    pub filter: SearchFilter,
    pub results: Vec<MediaItem>,
    pub trending: Option<TrendingSearch>,
    pub loading: bool,
    pub error: Option<String>,
    pub generation: u64,
    // Dropdown autocomplete
    pub dropdown_open: bool,
    pub dropdown_query: String,
    pub dropdown_results: Vec<MediaItem>,
    pub dropdown_loading: bool,
    pub dropdown_generation: u64,
    pub dropdown_selected: Option<usize>,
}

impl Default for SearchFilter {
    fn default() -> Self {
        SearchFilter::All
    }
}

#[derive(Debug, Default)]
pub struct MissingCheckState {
    pub checking: bool,
    pub checking_id: Option<String>,
    pub generation: u64,
}

pub struct AppState {
    pub route: Route,
    pub nav_stack: Vec<Route>,
    pub scroll_y: f32,
    pub max_scroll_y: f32,
    pub carousel_offsets: HashMap<String, f32>,
    pub carousel_rects: Vec<(String, D2D_RECT_F)>,
    pub hovered_target: Option<HitAction>,
    pub mouse_x: f32,
    pub mouse_y: f32,

    pub home: HomeState,
    pub tv: CatalogState,
    pub movies: CatalogState,
    pub popular_filter: String,
    pub universes_loading: bool,
    pub universes_error: Option<String>,
    pub universes_generation: u64,
    pub collection_detail: CollectionDetailState,
    pub detail: DetailState,
    pub search: SearchState,
    pub lib_tab: LibTab,
    pub bookmark_folder: String,
    pub missing_check: MissingCheckState,

    // Cached library snapshot (refreshed on mutation / tab switch)
    pub continue_watching: Vec<ProgressEntry>,
    pub watchlist: Vec<WatchlistEntry>,
    pub bookmarks: Vec<BookmarkEntry>,
    pub bookmark_folders: Vec<String>,
    pub scenes: Vec<SceneBookmark>,
    pub recent_watched: Vec<RecentWatchedEntry>,
    pub missing_requests: Vec<idlix_windows::models::MissingRequest>,
    pub search_history: Vec<String>,

    // Player overlay state mirrored alongside PlayerController
    pub player_active: bool,
    pub player_title: String,
    pub player_meta: Option<Value>,
    pub is_fullscreen: bool,
    pub window_maximized: bool,

    // Toast notification
    pub toast: Option<String>,

    // Hit testing list populated on every paint
    pub hit_targets: Vec<HitTarget>,
    pub client_w: f32,
    pub client_h: f32,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            route: Route::Browse(Tab::Home),
            nav_stack: vec![Route::Browse(Tab::Home)],
            scroll_y: 0.0,
            max_scroll_y: 0.0,
            carousel_offsets: HashMap::new(),
            carousel_rects: Vec::new(),
            hovered_target: None,
            mouse_x: -1.0,
            mouse_y: -1.0,
            home: HomeState::default(),
            tv: CatalogState::default(),
            movies: CatalogState::default(),
            popular_filter: "All".into(),
            universes_loading: false,
            universes_error: None,
            universes_generation: 0,
            collection_detail: CollectionDetailState::default(),
            detail: DetailState::default(),
            search: SearchState::default(),
            lib_tab: LibTab::ToWatch,
            bookmark_folder: "All".into(),
            missing_check: MissingCheckState::default(),
            continue_watching: Vec::new(),
            watchlist: Vec::new(),
            bookmarks: Vec::new(),
            bookmark_folders: Vec::new(),
            scenes: Vec::new(),
            recent_watched: Vec::new(),
            missing_requests: Vec::new(),
            search_history: Vec::new(),
            player_active: false,
            player_title: String::new(),
            player_meta: None,
            is_fullscreen: false,
            window_maximized: false,
            toast: None,
            hit_targets: Vec::with_capacity(256),
            client_w: 1360.0,
            client_h: 860.0,
        }
    }

    pub fn active_tab(&self) -> Option<Tab> {
        match &self.route {
            Route::Browse(t) => Some(*t),
            _ => None,
        }
    }

    pub fn push_route(&mut self, route: Route) {
        if self.route == route {
            return;
        }
        self.nav_stack.push(route.clone());
        if self.nav_stack.len() > MAX_NAV_STACK {
            let excess = self.nav_stack.len() - MAX_NAV_STACK;
            self.nav_stack.drain(0..excess);
        }
        self.route = route;
        self.scroll_y = 0.0;
    }

    pub fn can_go_back(&self) -> bool {
        self.nav_stack.len() > 1
    }

    pub fn pop_route(&mut self) -> Option<Route> {
        if self.nav_stack.len() <= 1 {
            return None;
        }
        self.nav_stack.pop();
        let target = self.nav_stack.last()?.clone();
        self.route = target.clone();
        self.scroll_y = 0.0;
        Some(target)
    }

    pub fn reload_library(&mut self, store: &idlix_windows::store::Store) {
        self.continue_watching = store.list_continue_watching(12);
        self.watchlist = store.list_watchlist();
        self.bookmark_folders = store.list_bookmark_folders();
        let folder_filter = if self.bookmark_folder == "All" {
            None
        } else {
            Some(self.bookmark_folder.as_str())
        };
        self.bookmarks = store.list_bookmarks(folder_filter);
        self.scenes = store.list_scene_bookmarks(None, None, None, None);
        self.recent_watched = store.list_recent_watched(None);
        self.missing_requests = store.list_missing_requests();
        self.search_history = store.list_search_history();
    }

    pub fn hit_test(&self, x: f32, y: f32) -> Option<HitAction> {
        // Iterate in reverse so later-drawn overlays (dropdown, top bar, FAB) win.
        for target in self.hit_targets.iter().rev() {
            let r = target.rect;
            if x >= r.left && x <= r.right && y >= r.top && y <= r.bottom {
                return Some(target.action.clone());
            }
        }
        None
    }

    pub fn add_hit(&mut self, rect: D2D_RECT_F, action: HitAction) {
        self.hit_targets.push(HitTarget { rect, action });
    }

    pub fn carousel_offset(&self, key: &str) -> f32 {
        self.carousel_offsets.get(key).copied().unwrap_or(0.0)
    }

    pub fn scroll_carousel(&mut self, key: &str, delta: f32, max_offset: f32) {
        let cur = self.carousel_offset(key);
        let next = (cur + delta).clamp(0.0, max_offset.max(0.0));
        self.carousel_offsets.insert(key.to_string(), next);
    }

    pub fn carousel_at_point(&self, x: f32, y: f32) -> Option<String> {
        for (key, r) in self.carousel_rects.iter().rev() {
            if x >= r.left && x <= r.right && y >= r.top && y <= r.bottom {
                return Some(key.clone());
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Hit targets & Actions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct HitTarget {
    pub rect: D2D_RECT_F,
    pub action: HitAction,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HitAction {
    // Top bar
    GoHome,
    GoBack,
    SelectTab(Tab),
    FocusSearch,
    Refresh,
    ShowShortcuts,
    ShowSettings,
    ScrollToTop,

    // Custom integrated window controls
    WindowMinimize,
    WindowMaximize,
    WindowClose,

    // Search dropdown
    DropdownResult(MediaItem),
    DropdownRecent(String),
    DropdownRemoveRecent(String),
    DropdownClearRecent,
    DropdownViewAll(String),
    CloseDropdown,

    // Hero
    HeroPrev,
    HeroNext,
    HeroDot(usize),
    HeroPlay,
    HeroMoreInfo,
    HeroToggleWatchlist,
    HeroToggleBookmark,

    // Navigation / Cards
    OpenItem {
        content_type: String,
        slug: String,
        id: String,
    },
    OpenCollection(String),
    OpenMoodGenre(String),
    PlayEpisodeDirect {
        meta: Box<Value>,
        title: String,
        resume_pos: Option<f64>,
    },
    RemoveContinueWatching {
        content_type: String,
        content_id: String,
    },
    CarouselScroll {
        key: String,
        delta: f32,
        max_offset: f32,
    },

    // Catalog filters
    CatalogPreset(String),
    CatalogSort(String),
    CatalogReset,
    OpenFilterMenu {
        kind: FilterMenuKind,
        is_movie: bool,
        anchor_x: f32,
        anchor_y: f32,
    },

    // Popular
    PopularFilter(String),

    // Library
    SelectLibTab(LibTab),
    SelectBookmarkFolder(String),
    NewBookmarkFolder,
    RemoveWatchlist {
        content_type: String,
        content_id: String,
    },
    RemoveBookmark {
        content_type: String,
        content_id: String,
    },
    RemoveHistory {
        content_type: String,
        slug_or_id: String,
    },
    ClearHistory,
    PlayScene {
        meta: Box<Value>,
        title: String,
        position: f64,
    },
    RemoveScene(String),
    AddMissingRequest,
    CheckAllMissing,
    CheckOneMissing(String),
    RemoveMissing(String),

    // Search view
    SetSearchFilter(SearchFilter),
    RunSearchQuery(String),
    SaveMissingFromSearch(String),

    // Detail view
    DetailPlay {
        restart: bool,
    },
    DetailToggleWatchlist,
    DetailBookmarkPicker,
    SelectSeason(i64),
    ToggleEpisodeViewMode(bool),
    PlaySeasonEpisode {
        index: usize,
    },
    ToggleEpisodeWatched {
        episode_id: String,
        season_number: i64,
        episode_number: i64,
    },

    // Player overlay
    PlayerLeave,
    PlayerRetry,
    PlayerSkipIntro,
    PlayerSkipOutro,
    PlayerEpisodes,
    PlayerSeason(i64),
    PlayerEpisode(usize),
    PlayerToggleAutoNext,
    PlayerPlayUpNext,
    PlayerDismissUpNext,
    PlayerBookmarkScene,
    PlayerToggleFullscreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterMenuKind {
    Genre,
    Country,
    Year,
    Quality,
}

// ---------------------------------------------------------------------------
// Background worker messages
// ---------------------------------------------------------------------------

pub enum UiMessage {
    HomeLoaded {
        generation: u64,
        result: Result<HomepageData, String>,
        collections: Result<Vec<CollectionSummary>, String>,
    },
    PersonalizedLoaded {
        generation: u64,
        rows: Vec<PersonalizedRow>,
    },
    CatalogFiltersLoaded {
        is_movie: bool,
        result: Result<FilterOptions, String>,
    },
    CatalogLoaded {
        is_movie: bool,
        generation: u64,
        append: bool,
        result: Result<CatalogPage, String>,
    },
    UniversesLoaded {
        generation: u64,
        result: Result<Vec<CollectionSummary>, String>,
    },
    CollectionDetailLoaded {
        generation: u64,
        result: Result<CollectionDetail, String>,
    },
    DetailLoaded {
        generation: u64,
        is_series: bool,
        result: Result<MediaItem, String>,
    },
    DetailRelatedLoaded {
        generation: u64,
        items: Vec<MediaItem>,
    },
    SeasonLoaded {
        generation: u64,
        season_num: i64,
        result: Result<SeasonInfo, String>,
    },
    SearchLoaded {
        generation: u64,
        result: Result<Vec<MediaItem>, String>,
    },
    TrendingLoaded {
        result: Result<TrendingSearch, String>,
    },
    DropdownSearchLoaded {
        generation: u64,
        result: Result<Vec<MediaItem>, String>,
    },
    MissingCheckDone {
        generation: u64,
        updates: Vec<(String, Option<Value>)>,
    },
}

// ---------------------------------------------------------------------------
// GPU Bitmap LRU Cache (strictly <= 48 entries & <= 12 MiB pixel budget)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BitmapKey {
    pub url: String,
    pub target_w: u32,
    pub target_h: u32,
    pub cover_crop: bool,
}

struct BitmapEntry {
    bitmap: ID2D1Bitmap,
    bytes: usize,
    last_used: u64,
}

pub struct GpuBitmapCache {
    entries: HashMap<BitmapKey, BitmapEntry>,
    bytes: usize,
    max_entries: usize,
    max_bytes: usize,
    clock: u64,
}

impl Default for GpuBitmapCache {
    fn default() -> Self {
        Self::new(GPU_CACHE_MAX_ENTRIES, GPU_CACHE_MAX_BYTES)
    }
}

impl GpuBitmapCache {
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            bytes: 0,
            max_entries,
            max_bytes,
            clock: 0,
        }
    }

    pub fn for_mode(low_ram_mode: bool) -> Self {
        if low_ram_mode {
            Self::new(GPU_CACHE_MAX_ENTRIES_LOW, GPU_CACHE_MAX_BYTES_LOW)
        } else {
            Self::default()
        }
    }

    pub fn max_entries(&self) -> usize {
        self.max_entries
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    pub fn set_budget(&mut self, max_entries: usize, max_bytes: usize) {
        self.max_entries = max_entries.max(1);
        self.max_bytes = max_bytes;
        while self.entries.len() > self.max_entries || self.bytes > self.max_bytes {
            if !self.evict_oldest() {
                break;
            }
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }

    /// Evict oldest entries until cache is at or below half budget (used on tab/route switches).
    pub fn trim_to_half(&mut self) {
        let target_entries = self.max_entries / 2;
        let target_bytes = self.max_bytes / 2;
        while self.entries.len() > target_entries || self.bytes > target_bytes {
            if !self.evict_oldest() {
                break;
            }
        }
    }

    fn evict_oldest(&mut self) -> bool {
        let Some(oldest) = self
            .entries
            .iter()
            .min_by_key(|(_, e)| e.last_used)
            .map(|(k, _)| k.clone())
        else {
            return false;
        };
        if let Some(removed) = self.entries.remove(&oldest) {
            self.bytes = self.bytes.saturating_sub(removed.bytes);
        }
        true
    }

    /// Cache hit lookup that refreshes LRU recency without touching CPU pixels.
    pub fn get(&mut self, key: &BitmapKey) -> Option<ID2D1Bitmap> {
        let entry = self.entries.get_mut(key)?;
        self.clock = self.clock.wrapping_add(1);
        entry.last_used = self.clock;
        Some(entry.bitmap.clone())
    }

    pub fn get_or_upload(
        &mut self,
        key: &BitmapKey,
        d2d: &D2DResources,
        decoded: Option<&crate::imaging::DecodedImage>,
    ) -> Option<ID2D1Bitmap> {
        if let Some(entry) = self.entries.get_mut(key) {
            self.clock = self.clock.wrapping_add(1);
            entry.last_used = self.clock;
            return Some(entry.bitmap.clone());
        }
        let img = decoded?;
        let byte_size = (img.width as usize)
            .saturating_mul(img.height as usize)
            .saturating_mul(4);
        if byte_size > self.max_bytes {
            return None;
        }
        let bitmap = d2d
            .upload_bgra_bitmap(img.width, img.height, &img.pixels)
            .ok()?;
        while self.entries.len() >= self.max_entries || self.bytes + byte_size > self.max_bytes {
            if !self.evict_oldest() {
                break;
            }
        }
        self.clock = self.clock.wrapping_add(1);
        self.entries.insert(
            key.clone(),
            BitmapEntry {
                bitmap: bitmap.clone(),
                bytes: byte_size,
                last_used: self.clock,
            },
        );
        self.bytes += byte_size;
        Some(bitmap)
    }
}

// ---------------------------------------------------------------------------
// CLI & deep link parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Movie(String),
    Series(String),
    Search(String),
}

pub fn parse_deep_link(raw: &str) -> Option<CliCommand> {
    let trimmed = raw.trim().trim_matches('"');
    let rest = trimmed
        .strip_prefix("idlix://")
        .or_else(|| trimmed.strip_prefix("IDLIX://"))?;
    let rest = rest.trim_matches('/');
    if let Some(slug) = rest.strip_prefix("movie/") {
        let s = decode_uri_component(slug.trim_matches('/'));
        if !s.is_empty() {
            return Some(CliCommand::Movie(s));
        }
    } else if let Some(slug) = rest.strip_prefix("series/") {
        let s = decode_uri_component(slug.trim_matches('/'));
        if !s.is_empty() {
            return Some(CliCommand::Series(s));
        }
    } else if let Some(q) = rest.strip_prefix("search/") {
        let s = decode_uri_component(q.trim_matches('/'));
        if !s.is_empty() {
            return Some(CliCommand::Search(s));
        }
    }
    None
}

pub fn parse_cli_args(args: &[String]) -> Option<CliCommand> {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].trim();
        if let Some(cmd) = parse_deep_link(arg) {
            return Some(cmd);
        }
        if arg == "--movie" {
            if let Some(slug) = args.get(i + 1).filter(|s| !s.trim().is_empty()) {
                return Some(CliCommand::Movie(slug.trim().to_string()));
            }
            i += 1;
        } else if let Some(slug) = arg.strip_prefix("--movie=") {
            if !slug.trim().is_empty() {
                return Some(CliCommand::Movie(slug.trim().to_string()));
            }
        } else if arg == "--series" {
            if let Some(slug) = args.get(i + 1).filter(|s| !s.trim().is_empty()) {
                return Some(CliCommand::Series(slug.trim().to_string()));
            }
            i += 1;
        } else if let Some(slug) = arg.strip_prefix("--series=") {
            if !slug.trim().is_empty() {
                return Some(CliCommand::Series(slug.trim().to_string()));
            }
        } else if arg == "--search" {
            if let Some(q) = args.get(i + 1).filter(|s| !s.trim().is_empty()) {
                return Some(CliCommand::Search(q.trim().to_string()));
            }
            i += 1;
        } else if let Some(q) = arg.strip_prefix("--search=") {
            if !q.trim().is_empty() {
                return Some(CliCommand::Search(q.trim().to_string()));
            }
        }
        i += 1;
    }
    None
}

fn decode_uri_component(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                b'A'..=b'F' => Some(b - b'A' + 10),
                _ => None,
            };
            if let (Some(a), Some(b)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((a << 4) | b);
                i += 3;
            } else {
                out.push(b'%');
                i += 1;
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------------------------------------------------------------------
// Formatting & metadata helpers
// ---------------------------------------------------------------------------

pub fn year_of(item: &MediaItem) -> String {
    let raw = item
        .release_date
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| item.first_air_date.as_deref().filter(|s| !s.is_empty()));
    raw.map(|s| s.chars().take(4).collect()).unwrap_or_default()
}

pub fn year_from_opt(a: Option<&str>, b: Option<&str>) -> String {
    a.filter(|s| !s.is_empty())
        .or_else(|| b.filter(|s| !s.is_empty()))
        .map(|s| s.chars().take(4).collect())
        .unwrap_or_default()
}

pub fn format_runtime(minutes: Option<i64>) -> String {
    let Some(m) = minutes.filter(|&v| v > 0) else {
        return String::new();
    };
    let h = m / 60;
    let rem = m % 60;
    if h > 0 && rem > 0 {
        format!("{h}h {rem}m")
    } else if h > 0 {
        format!("{h}h")
    } else {
        format!("{rem}m")
    }
}

pub fn format_mmss(secs: f64) -> String {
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

pub fn item_meta_json(item: &MediaItem) -> Value {
    json!({
        "contentType": item.content_type,
        "id": item.id,
        "slug": item.slug,
        "title": item.display_title(),
        "seriesTitle": item.series_title,
        "seriesSlug": item.series_slug,
        "seasonNumber": item.season_number,
        "episodeNumber": item.episode_number,
        "posterPath": item.poster_path,
        "backdropPath": item.backdrop_path,
        "stillPath": item.still_path,
        "voteAverage": item.vote_average,
        "releaseDate": item.release_date,
        "firstAirDate": item.first_air_date,
        "quality": item.quality,
        "numberOfSeasons": item.number_of_seasons,
        "hasVideo": item.has_video,
    })
}

pub fn episode_meta_json(series: &MediaItem, season_num: i64, ep: &EpisodeItem) -> Value {
    let ep_num = ep.episode_number.unwrap_or(0);
    json!({
        "contentType": "episode",
        "id": ep.id,
        "slug": series.slug,
        "title": ep.name,
        "seriesTitle": series.display_title(),
        "seriesSlug": series.slug,
        "seasonNumber": season_num,
        "episodeNumber": ep_num,
        "episodeName": ep.name,
        "runtime": ep.runtime,
        "posterPath": series.poster_path,
        "backdropPath": series.backdrop_path,
        "stillPath": ep.still_path,
        "voteAverage": ep.vote_average,
        "releaseDate": ep.air_date,
        "firstAirDate": series.first_air_date,
        "quality": ep.quality.clone().or_else(|| series.quality.clone()),
        "hasVideo": ep.has_video,
    })
}

pub fn progress_meta_json(p: &ProgressEntry) -> Value {
    serde_json::to_value(p).unwrap_or_else(|_| json!({}))
}

pub fn build_season_playlist(series: &MediaItem, season_num: i64, episodes: &[EpisodeItem]) -> Vec<PlaylistEntry> {
    episodes
        .iter()
        .map(|ep| {
            let ep_num = ep.episode_number.unwrap_or(0);
            let title = format!("{} — S{season_num} E{ep_num} · {}", series.display_title(), ep.name);
            PlaylistEntry {
                content_type: "episode".into(),
                content_id: ep.id.clone(),
                title,
                meta: episode_meta_json(series, season_num, ep),
            }
        })
        .collect()
}

pub fn watchlist_to_media(w: &WatchlistEntry) -> MediaItem {
    MediaItem {
        content_type: w.content_type.clone(),
        id: w.id.clone(),
        slug: w.slug.clone(),
        title: w.title.clone().unwrap_or_default(),
        poster_path: w.poster_path.clone(),
        backdrop_path: w.backdrop_path.clone(),
        vote_average: w.vote_average,
        release_date: w.release_date.clone(),
        first_air_date: w.first_air_date.clone(),
        quality: w.quality.clone(),
        number_of_seasons: w.number_of_seasons,
        has_video: w.has_video,
        ..Default::default()
    }
}

pub fn bookmark_to_media(b: &BookmarkEntry) -> MediaItem {
    MediaItem {
        content_type: b.content_type.clone(),
        id: b.id.clone(),
        slug: b.slug.clone(),
        title: b.title.clone().unwrap_or_default(),
        poster_path: b.poster_path.clone(),
        backdrop_path: b.backdrop_path.clone(),
        vote_average: b.vote_average,
        release_date: b.release_date.clone(),
        first_air_date: b.first_air_date.clone(),
        quality: b.quality.clone(),
        number_of_seasons: b.number_of_seasons,
        has_video: b.has_video,
        ..Default::default()
    }
}

pub fn recent_to_media(r: &RecentWatchedEntry) -> MediaItem {
    MediaItem {
        content_type: r.content_type.clone(),
        id: r.id.clone(),
        slug: r.slug.clone(),
        title: r
            .series_title
            .clone()
            .filter(|s| !s.is_empty())
            .or_else(|| r.title.clone())
            .unwrap_or_default(),
        series_title: r.series_title.clone(),
        series_slug: r.series_slug.clone(),
        season_number: r.season_number,
        episode_number: r.episode_number,
        poster_path: r.poster_path.clone(),
        backdrop_path: r.backdrop_path.clone(),
        still_path: r.still_path.clone(),
        vote_average: r.vote_average,
        release_date: r.release_date.clone(),
        first_air_date: r.first_air_date.clone(),
        quality: r.quality.clone(),
        ..Default::default()
    }
}

/// Apply preset chip to a `CatalogFilter`.
pub fn apply_preset_to_filter(preset: &str, current_sort: String) -> CatalogFilter {
    let mut f = CatalogFilter {
        preset: preset.to_string(),
        sort: current_sort,
        ..Default::default()
    };
    match preset {
        "All" | "" => {
            f.preset = "All".into();
        }
        "Korean" => f.country = "KR".into(),
        "Indonesian" => f.country = "ID".into(),
        "2026" | "2025" | "2024" => f.year = preset.into(),
        other => f.genre = other.into(),
    }
    f
}

/// Map a genre label like `"Sci-Fi"` to its slug if present in `FilterOptions`,
/// falling back to a lowercase slugified string.
pub fn resolve_genre_param(label: &str, options: Option<&FilterOptions>) -> Option<String> {
    let t = label.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(opts) = options {
        if let Some(g) = opts.genres.iter().find(|g| {
            g.name.eq_ignore_ascii_case(t)
                || g.slug.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(t))
                || g.id.eq_ignore_ascii_case(t)
        }) {
            return Some(
                g.slug
                    .clone()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| g.id.clone()),
            );
        }
    }
    Some(t.to_lowercase().replace(' ', "-"))
}

/// Friendly label for a country code or genre value.
pub fn display_filter_label(kind: FilterMenuKind, val: &str, options: Option<&FilterOptions>) -> String {
    if val.is_empty() {
        return match kind {
            FilterMenuKind::Genre => "Genre".into(),
            FilterMenuKind::Country => "Country".into(),
            FilterMenuKind::Year => "Year".into(),
            FilterMenuKind::Quality => "Quality".into(),
        };
    }
    if let Some(opts) = options {
        match kind {
            FilterMenuKind::Genre => {
                if let Some(g) = opts.genres.iter().find(|g| {
                    g.slug.as_deref() == Some(val) || g.id == val || g.name.eq_ignore_ascii_case(val)
                }) {
                    return g.name.clone();
                }
            }
            FilterMenuKind::Country => {
                if let Some(c) = opts
                    .countries
                    .iter()
                    .find(|c| c.code.eq_ignore_ascii_case(val))
                {
                    return c.name.clone();
                }
            }
            _ => {}
        }
    }
    val.to_string()
}

pub fn format_section_title(section_type: &str, title: &str) -> String {
    let t = title.trim();
    if !t.is_empty() {
        return t.to_string();
    }
    match section_type {
        "tmdb_trending" => "Trending Now".into(),
        "top_10" | "top10" => "Top 10 Today".into(),
        "latest_episodes" => "Latest Episodes".into(),
        "latest_movies" => "Latest Movies".into(),
        "latest_series" => "Latest TV Shows".into(),
        "featured" => "Featured".into(),
        other => other.replace('_', " "),
    }
}

pub fn is_item_playable(item: &MediaItem) -> bool {
    item.has_video
}

pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub fn collection_item_label(c: &CollectionSummary) -> String {
    if let Some(n) = c.item_count.filter(|&v| v > 0) {
        format!("{n} title{}", if n == 1 { "" } else { "s" })
    } else if let Some(n) = c.child_count.filter(|&v| v > 0) {
        format!("{n} part{}", if n == 1 { "" } else { "s" })
    } else if let Some(k) = c.kind.as_deref().filter(|s| !s.is_empty()) {
        k.to_string()
    } else {
        "Collection".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_and_deep_link_parsing() {
        assert_eq!(
            parse_deep_link("idlix://movie/inception-2010"),
            Some(CliCommand::Movie("inception-2010".into()))
        );
        assert_eq!(
            parse_deep_link("idlix://series/dark-2017/"),
            Some(CliCommand::Series("dark-2017".into()))
        );
        assert_eq!(
            parse_deep_link("idlix://search/spider%20man"),
            Some(CliCommand::Search("spider man".into()))
        );
        assert_eq!(
            parse_cli_args(&["--movie".into(), "dune".into()]),
            Some(CliCommand::Movie("dune".into()))
        );
        assert_eq!(
            parse_cli_args(&["--series=severance".into()]),
            Some(CliCommand::Series("severance".into()))
        );
        assert_eq!(
            parse_cli_args(&["--search".into(), "oppenheimer".into()]),
            Some(CliCommand::Search("oppenheimer".into()))
        );
        assert!(parse_cli_args(&["--unknown".into()]).is_none());
    }

    #[test]
    fn nav_stack_caps_and_back() {
        let mut st = AppState::new();
        assert!(!st.can_go_back());
        for i in 0..50 {
            st.push_route(Route::Movie(format!("m-{i}")));
        }
        assert_eq!(st.nav_stack.len(), MAX_NAV_STACK);
        assert!(st.can_go_back());
        let prev = st.pop_route();
        assert_eq!(prev, Some(Route::Movie("m-48".into())));
    }

    #[test]
    fn formatting_helpers() {
        assert_eq!(format_runtime(Some(135)), "2h 15m");
        assert_eq!(format_runtime(Some(60)), "1h");
        assert_eq!(format_runtime(Some(42)), "42m");
        assert_eq!(format_runtime(None), "");
        assert_eq!(format_mmss(65.0), "01:05");
        assert_eq!(format_mmss(3665.0), "1:01:05");
        assert_eq!(truncate_chars("Hello World", 8), "Hello W…");
    }

    #[test]
    fn gpu_cache_budget_trim_and_clear() {
        let mut cache = GpuBitmapCache::new(4, 1024);
        assert!(cache.is_empty());
        cache.trim_to_half();
        cache.clear();
        assert_eq!(cache.bytes(), 0);
        assert_eq!(cache.len(), 0);
    }
}
