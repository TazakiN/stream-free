use std::ffi::c_void;
use std::sync::Arc;

use crate::imaging::ImageManager;
use idlix_windows::api::GuestClient;
use idlix_windows::models::MediaItem;
use idlix_windows::store::{score_missing_match, Store};
use serde_json::json;
use windows::core::{w, PCWSTR, Result};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HINSTANCE, HWND, LPARAM,
    LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint,
    InvalidateRect, MonitorFromWindow, ScreenToClient, SetBkColor, SetTextColor, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, GetMonitorInfoW, HBRUSH, HDC, HFONT, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, SetFocus, TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT,
    VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallWindowProcW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, FindWindowW, GetClientRect, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, IsIconic, IsZoomed,
    KillTimer, LoadCursorW, LoadIconW, MoveWindow, PostMessageW, PostQuitMessage, RegisterClassW,
    SendMessageW, SetCursor, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos,
    SetWindowTextW, ShowWindow, TrackPopupMenu, TranslateMessage, CS_HREDRAW, CS_VREDRAW,
    CW_USEDEFAULT, EN_CHANGE, EN_KILLFOCUS, EN_SETFOCUS, ES_AUTOHSCROLL, GWLP_USERDATA,
    GWLP_WNDPROC, GWL_STYLE, HMENU, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT,
    HTLEFT, HTMAXBUTTON, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, HWND_TOP, IDC_ARROW, IDC_HAND,
    IDI_APPLICATION, MF_CHECKED, MF_STRING, MINMAXINFO, MSG, NCCALCSIZE_PARAMS, SIZE_MINIMIZED,
    SM_CXFRAME, SM_CXPADDEDBORDER, SM_CYFRAME, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOOWNERZORDER,
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE,
    SW_SHOW, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_TOPALIGN, WM_APP, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLOREDIT, WM_DESTROY, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE, WM_NCHITTEST, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP,
    WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_PAINT, WM_SETFONT, WM_SIZE, WM_TIMER, WNDCLASSW, WNDPROC,
    WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
};

pub mod dialogs;
pub mod player;
pub mod settings_dialog;
pub mod state;
pub mod theme;
pub mod views;

use self::player::{PlayRequest, PlayerAction, PlayerController, WM_APP_FEEDER_AUTH_EXPIRED, WM_APP_STREAM_RESOLVED};
use self::state::{
    apply_preset_to_filter, build_season_playlist, episode_meta_json, item_meta_json,
    parse_cli_args, parse_deep_link, resolve_genre_param, AppState, CliCommand, FilterMenuKind,
    GpuBitmapCache, HitAction, PersonalizedRow, Route, Tab, UiMessage,
    GPU_CACHE_MAX_BYTES_LOW, GPU_CACHE_MAX_ENTRIES_LOW, PLAYER_BAR_H, TOP_BAR_H,
};
use self::theme::{
    colorref, enable_dark_titlebar, extend_frame_into_client, D2DResources, FontRegistrar, BG,
    TEXT_PRIMARY,
};
use self::views::{
    render_frame, search_edit_rect, window_maximize_rect, RenderCtx, WM_IMAGE_READY,
};

const WND_CLASS: PCWSTR = w!("IdlixWindowsMainWnd");
const MUTEX_NAME: PCWSTR = w!("Local\\IDLIX_Windows_SingleInstance");

const WM_UI_MSG: u32 = WM_APP + 31;
const WM_COPYDATA_MSG: u32 = 0x004A;
const WM_MOUSEHWHEEL_MSG: u32 = 0x020E;
const WM_XBUTTONDOWN_MSG: u32 = 0x020B;
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const EM_SETCUEBANNER: u32 = 0x1501;

const ID_SEARCH_EDIT: usize = 1001;

const TIMER_SAVE_GEOM: usize = 1;
const TIMER_SEARCH_DEBOUNCE: usize = 2;
const TIMER_TOAST_CLEAR: usize = 3;
const TIMER_PLAYER_EVENTS: usize = 4;
const TIMER_PLAYER_PROGRESS: usize = 5;
const TIMER_PLAYER_CLAIM: usize = 6;
const TIMER_IDLE_TRIM: usize = 7;

const EDIT_BG_COLOR: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0x17 as f32 / 255.0,
    g: 0x17 as f32 / 255.0,
    b: 0x1b as f32 / 255.0,
    a: 1.0,
};

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(
        lp_mutex_attributes: *const c_void,
        b_initial_owner: i32,
        lp_name: *const u16,
    ) -> *mut c_void;
    fn GetProcessHeap() -> *mut c_void;
    fn HeapCompact(heap: *mut c_void, flags: u32) -> usize;
}

/// Return freed heap pages to the OS and trim the working set once.
fn trim_process_memory() {
    unsafe {
        let heap = GetProcessHeap();
        if !heap.is_null() {
            let _ = HeapCompact(heap, 0);
        }
        let _ = EmptyWorkingSet(GetCurrentProcess());
    }
}

#[repr(C)]
struct CopyDataStruct {
    dw_data: usize,
    cb_data: u32,
    lp_data: *mut c_void,
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn spawn_worker<F>(name: &str, f: F)
where
    F: FnOnce() + Send + 'static,
{
    let _ = std::thread::Builder::new()
        .name(name.into())
        .stack_size(256 * 1024)
        .spawn(f);
}

fn post_ui(hwnd_raw: isize, msg: UiMessage) {
    if hwnd_raw == 0 {
        return;
    }
    let boxed = Box::new(msg);
    unsafe {
        let _ = PostMessageW(
            Some(HWND(hwnd_raw as *mut c_void)),
            WM_UI_MSG,
            WPARAM(0),
            LPARAM(Box::into_raw(boxed) as isize),
        );
    }
}

fn forward_to_existing_instance(args: &[String]) {
    let payload = args.join("\n");
    if payload.trim().is_empty() {
        return;
    }
    unsafe {
        let Ok(existing) = FindWindowW(WND_CLASS, None) else {
            return;
        };
        if existing.0.is_null() {
            return;
        }
        let _ = ShowWindow(existing, SW_RESTORE);
        let _ = SetForegroundWindow(existing);
        let mut bytes = payload.into_bytes();
        bytes.push(0);
        let mut cds = CopyDataStruct {
            dw_data: 1,
            cb_data: bytes.len() as u32,
            lp_data: bytes.as_mut_ptr() as *mut c_void,
        };
        let _ = SendMessageW(
            existing,
            WM_COPYDATA_MSG,
            Some(WPARAM(0)),
            Some(LPARAM(&mut cds as *mut _ as isize)),
        );
    }
}

fn get_edit_text(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return String::new();
    }
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let copied = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..copied.max(0) as usize])
    }
}

fn set_edit_text(hwnd: HWND, text: &str) {
    if hwnd.0.is_null() {
        return;
    }
    let w = wide_null(text);
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(w.as_ptr()));
    }
}

fn key_down(vk: u16) -> bool {
    unsafe { (GetKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

struct App {
    hwnd: HWND,
    search_edit: HWND,
    edit_bg_brush: HBRUSH,
    edit_font: HFONT,
    orig_edit_proc: WNDPROC,
    store: &'static Store,
    api: Arc<GuestClient>,
    d2d: D2DResources,
    images: ImageManager,
    gpu: GpuBitmapCache,
    state: AppState,
    player: PlayerController<'static>,
    saved_placement_rect: Option<RECT>,
    saved_style: isize,
    tracking_mouse: bool,
    tracking_nc_mouse: bool,
    suppress_edit_change: bool,
    in_minimize: bool,
    hand_cursor: bool,
}

impl Drop for App {
    fn drop(&mut self) {
        self.player.stop();
        self.store.flush_progress();
        self.gpu.clear();
        self.images.shutdown();
        unsafe {
            if !self.edit_bg_brush.0.is_null() {
                let _ = DeleteObject(self.edit_bg_brush.into());
            }
            if !self.edit_font.0.is_null() {
                let _ = DeleteObject(self.edit_font.into());
            }
        }
    }
}

impl App {
    fn hwnd_raw(&self) -> isize {
        self.hwnd.0 as isize
    }

    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.state.toast = Some(msg.into());
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_TOAST_CLEAR, 2800, None);
        }
        self.invalidate();
    }

    fn layout_search_edit(&self) {
        if self.search_edit.0.is_null() {
            return;
        }
        unsafe {
            if self.state.player_active {
                let _ = ShowWindow(self.search_edit, SW_HIDE);
                return;
            }
            let (x, y, w, h) = search_edit_rect(self.state.client_w, self.state.is_fullscreen);
            let _ = MoveWindow(self.search_edit, x, y, w, h, true);
            let _ = ShowWindow(self.search_edit, SW_SHOW);
        }
    }

    fn trim_gpu_for_route_switch(&mut self) {
        if self.gpu.len() * 2 > self.gpu.max_entries() || self.gpu.bytes() * 2 > self.gpu.max_bytes() {
            self.gpu.trim_to_half();
        }
    }

    fn clear_all_image_caches(&mut self) {
        self.gpu.clear();
        self.images.clear_memory_cache();
    }

    fn set_route(&mut self, route: Route, push: bool) {
        if self.state.player_active {
            self.leave_player();
        }
        self.close_search_dropdown();
        self.trim_gpu_for_route_switch();
        if push {
            self.state.push_route(route.clone());
        } else {
            self.state.route = route.clone();
            self.state.scroll_y = 0.0;
        }
        self.on_route_entered(&route);
        self.invalidate();
    }

    fn go_back(&mut self) {
        if self.state.player_active {
            self.leave_player();
            return;
        }
        if let Some(prev) = self.state.pop_route() {
            self.trim_gpu_for_route_switch();
            self.on_route_entered(&prev);
            self.invalidate();
        }
    }

    fn on_route_entered(&mut self, route: &Route) {
        self.state.reload_library(self.store);
        match route {
            Route::Browse(Tab::Home) => {
                if self.state.home.data.is_none() && !self.state.home.loading {
                    self.fetch_home();
                }
            }
            Route::Browse(Tab::TvShows) => {
                if self.state.tv.options.is_none() {
                    self.fetch_catalog_filters(false);
                }
                if self.state.tv.items.is_empty() && !self.state.tv.loading {
                    self.fetch_catalog(false, false);
                }
            }
            Route::Browse(Tab::Movies) => {
                if self.state.movies.options.is_none() {
                    self.fetch_catalog_filters(true);
                }
                if self.state.movies.items.is_empty() && !self.state.movies.loading {
                    self.fetch_catalog(true, false);
                }
            }
            Route::Browse(Tab::NewPopular) => {
                if self.state.home.data.is_none() && !self.state.home.loading {
                    self.fetch_home();
                }
            }
            Route::Browse(Tab::Universes) => {
                if self.state.home.collections.is_empty() && !self.state.universes_loading {
                    self.fetch_universes();
                }
            }
            Route::Browse(Tab::Library) => {
                self.state.reload_library(self.store);
            }
            Route::Collection(slug) => {
                self.fetch_collection_detail(slug.clone());
            }
            Route::Movie(slug) => {
                self.fetch_detail(slug.clone(), false);
            }
            Route::Series(slug) => {
                self.fetch_detail(slug.clone(), true);
            }
            Route::Search(q) => {
                self.suppress_edit_change = true;
                set_edit_text(self.search_edit, q);
                self.suppress_edit_change = false;
                if self.state.search.trending.is_none() {
                    self.fetch_trending();
                }
                if !q.trim().is_empty() {
                    self.store.add_search_history(q);
                    self.state.search_history = self.store.list_search_history();
                    self.fetch_search_results(q.clone());
                } else {
                    self.state.search.results.clear();
                    self.state.search.query.clear();
                }
            }
        }
    }

    fn refresh_current_view(&mut self) {
        self.state.reload_library(self.store);
        let route = self.state.route.clone();
        match route {
            Route::Browse(Tab::Home) | Route::Browse(Tab::NewPopular) => self.fetch_home(),
            Route::Browse(Tab::TvShows) => self.fetch_catalog(false, false),
            Route::Browse(Tab::Movies) => self.fetch_catalog(true, false),
            Route::Browse(Tab::Universes) => self.fetch_universes(),
            Route::Browse(Tab::Library) => self.state.reload_library(self.store),
            Route::Collection(slug) => self.fetch_collection_detail(slug),
            Route::Movie(slug) => self.fetch_detail(slug, false),
            Route::Series(slug) => self.fetch_detail(slug, true),
            Route::Search(q) => self.fetch_search_results(q),
        }
        self.show_toast("Refreshing…");
    }

    fn close_search_dropdown(&mut self) {
        self.state.search.dropdown_open = false;
        self.state.search.dropdown_selected = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_SEARCH_DEBOUNCE);
        }
    }

    fn apply_cli_command(&mut self, cmd: CliCommand) {
        match cmd {
            CliCommand::Movie(slug) => self.set_route(Route::Movie(slug), true),
            CliCommand::Series(slug) => self.set_route(Route::Series(slug), true),
            CliCommand::Search(q) => self.set_route(Route::Search(q), true),
        }
    }

    // --- Background API fetches (256 KiB stack + generation guard) ----------

    fn fetch_home(&mut self) {
        self.state.home.generation = self.state.home.generation.wrapping_add(1);
        let gen = self.state.home.generation;
        self.state.home.loading = true;
        self.state.home.error = None;
        let hwnd = self.hwnd_raw();
        let api = self.api.clone();
        spawn_worker("idlix-home", move || {
            let home_res = api.homepage().map_err(|e| e.to_string());
            let col_res = api.collections().map_err(|e| e.to_string());
            post_ui(
                hwnd,
                UiMessage::HomeLoaded {
                    generation: gen,
                    result: home_res,
                    collections: col_res,
                },
            );
        });
    }

    fn fetch_personalized_rows(&mut self, gen: u64) {
        let mut seeds: Vec<(String, String, bool)> = Vec::new();
        let mut push_seed = |slug: Option<&str>, title: Option<&str>, is_series: bool| {
            let Some(s) = slug.filter(|v| !v.trim().is_empty()) else {
                return;
            };
            let t = title.unwrap_or(s).trim();
            if t.is_empty() || seeds.iter().any(|x| x.0 == s) {
                return;
            }
            seeds.push((s.to_string(), t.to_string(), is_series));
        };
        for r in self.state.recent_watched.iter().take(4) {
            let is_s = r.content_type == "tv_series" || r.series_slug.is_some();
            let slug = r.series_slug.as_deref().or(r.slug.as_deref());
            let title = r.series_title.as_deref().or(r.title.as_deref());
            push_seed(slug, title, is_s);
        }
        for b in self.state.bookmarks.iter().take(4) {
            push_seed(b.slug.as_deref(), b.title.as_deref(), b.content_type == "tv_series");
        }
        for w in self.state.watchlist.iter().take(4) {
            push_seed(w.slug.as_deref(), w.title.as_deref(), w.content_type == "tv_series");
        }
        seeds.truncate(2);
        if seeds.is_empty() {
            return;
        }
        let hwnd = self.hwnd_raw();
        let api = self.api.clone();
        spawn_worker("idlix-personalized", move || {
            let mut rows = Vec::new();
            for (slug, title, is_series) in seeds {
                let res = if is_series {
                    api.series_related(&slug)
                } else {
                    api.movie_related(&slug)
                };
                if let Ok(items) = res {
                    if !items.is_empty() {
                        rows.push(PersonalizedRow {
                            seed_title: title,
                            items: items.into_iter().take(16).collect(),
                        });
                    }
                }
            }
            post_ui(hwnd, UiMessage::PersonalizedLoaded { generation: gen, rows });
        });
    }

    fn fetch_catalog_filters(&self, is_movie: bool) {
        let hwnd = self.hwnd_raw();
        let api = self.api.clone();
        spawn_worker("idlix-filters", move || {
            let res = if is_movie {
                api.movie_filter_options()
            } else {
                api.series_filter_options()
            }
            .map_err(|e| e.to_string());
            post_ui(hwnd, UiMessage::CatalogFiltersLoaded { is_movie, result: res });
        });
    }

    fn fetch_catalog(&mut self, is_movie: bool, append: bool) {
        let cat = if is_movie { &mut self.state.movies } else { &mut self.state.tv };
        if append && (cat.loading || cat.loading_more || !cat.has_more()) {
            return;
        }
        cat.generation = cat.generation.wrapping_add(1);
        let gen = cat.generation;
        let next_page = if append { cat.page + 1 } else { 1 };
        if append {
            cat.loading_more = true;
        } else {
            cat.loading = true;
            cat.error = None;
        }
        let f = cat.filter.clone();
        let opts = cat.options.clone();
        let genre_param = resolve_genre_param(&f.genre, opts.as_ref());
        let country_param = (!f.country.is_empty()).then_some(f.country.clone());
        let year_param = (!f.year.is_empty()).then_some(f.year.clone());
        let quality_param = (!f.quality.is_empty()).then_some(f.quality.clone());
        let hwnd = self.hwnd_raw();
        let api = self.api.clone();
        spawn_worker("idlix-catalog", move || {
            let res = if is_movie {
                api.movies(
                    next_page,
                    24,
                    &f.sort,
                    genre_param.as_deref(),
                    country_param.as_deref(),
                    year_param.as_deref(),
                    quality_param.as_deref(),
                )
            } else {
                api.series(
                    next_page,
                    24,
                    &f.sort,
                    genre_param.as_deref(),
                    country_param.as_deref(),
                    year_param.as_deref(),
                )
            }
            .map_err(|e| e.to_string());
            post_ui(
                hwnd,
                UiMessage::CatalogLoaded {
                    is_movie,
                    generation: gen,
                    append,
                    result: res,
                },
            );
        });
    }

    fn fetch_universes(&mut self) {
        self.state.universes_generation = self.state.universes_generation.wrapping_add(1);
        let gen = self.state.universes_generation;
        self.state.universes_loading = true;
        self.state.universes_error = None;
        let hwnd = self.hwnd_raw();
        let api = self.api.clone();
        spawn_worker("idlix-universes", move || {
            let res = api.collections().map_err(|e| e.to_string());
            post_ui(hwnd, UiMessage::UniversesLoaded { generation: gen, result: res });
        });
    }

    fn fetch_collection_detail(&mut self, slug: String) {
        self.state.collection_detail.generation = self.state.collection_detail.generation.wrapping_add(1);
        let gen = self.state.collection_detail.generation;
        self.state.collection_detail.slug = slug.clone();
        self.state.collection_detail.detail = None;
        self.state.collection_detail.loading = true;
        self.state.collection_detail.error = None;
        let hwnd = self.hwnd_raw();
        let api = self.api.clone();
        spawn_worker("idlix-collection", move || {
            let res = api.collection_detail(&slug).map_err(|e| e.to_string());
            post_ui(hwnd, UiMessage::CollectionDetailLoaded { generation: gen, result: res });
        });
    }

    fn fetch_detail(&mut self, slug: String, is_series: bool) {
        self.state.detail.generation = self.state.detail.generation.wrapping_add(1);
        let gen = self.state.detail.generation;
        self.state.detail.slug = slug.clone();
        self.state.detail.is_series = is_series;
        self.state.detail.item = None;
        self.state.detail.season_info = None;
        self.state.detail.episode_grid_mode = None;
        self.state.detail.related.clear();
        self.state.detail.loading = true;
        self.state.detail.error = None;
        let hwnd = self.hwnd_raw();
        let api = self.api.clone();
        spawn_worker("idlix-detail", move || {
            let res = if is_series {
                api.series_detail(&slug)
            } else {
                api.movie_detail(&slug)
            }
            .map_err(|e| e.to_string());
            post_ui(
                hwnd,
                UiMessage::DetailLoaded {
                    generation: gen,
                    is_series,
                    result: res,
                },
            );
            let rel = if is_series {
                api.series_related(&slug)
            } else {
                api.movie_related(&slug)
            }
            .unwrap_or_default();
            post_ui(
                hwnd,
                UiMessage::DetailRelatedLoaded {
                    generation: gen,
                    items: rel,
                },
            );
        });
    }

    fn fetch_season(&mut self, slug: String, season_num: i64) {
        self.state.detail.season_generation = self.state.detail.season_generation.wrapping_add(1);
        let gen = self.state.detail.season_generation;
        self.state.detail.selected_season = season_num;
        self.state.detail.season_loading = true;
        let hwnd = self.hwnd_raw();
        let api = self.api.clone();
        spawn_worker("idlix-season", move || {
            let res = api.season_episodes(&slug, season_num).map_err(|e| e.to_string());
            post_ui(
                hwnd,
                UiMessage::SeasonLoaded {
                    generation: gen,
                    season_num,
                    result: res,
                },
            );
        });
    }

    fn fetch_search_results(&mut self, query: String) {
        self.state.search.generation = self.state.search.generation.wrapping_add(1);
        let gen = self.state.search.generation;
        self.state.search.query = query.clone();
        self.state.search.loading = true;
        self.state.search.error = None;
        let hwnd = self.hwnd_raw();
        let api = self.api.clone();
        spawn_worker("idlix-search", move || {
            let res = api.search(&query).map_err(|e| e.to_string());
            post_ui(hwnd, UiMessage::SearchLoaded { generation: gen, result: res });
        });
    }

    fn fetch_trending(&self) {
        let hwnd = self.hwnd_raw();
        let api = self.api.clone();
        spawn_worker("idlix-trending", move || {
            let res = api.search_trending().map_err(|e| e.to_string());
            post_ui(hwnd, UiMessage::TrendingLoaded { result: res });
        });
    }

    fn fetch_dropdown_search(&mut self, query: String) {
        self.state.search.dropdown_generation = self.state.search.dropdown_generation.wrapping_add(1);
        let gen = self.state.search.dropdown_generation;
        self.state.search.dropdown_query = query.clone();
        self.state.search.dropdown_loading = true;
        self.state.search.dropdown_selected = None;
        let hwnd = self.hwnd_raw();
        let api = self.api.clone();
        spawn_worker("idlix-search-drop", move || {
            let res = api.search(&query).map_err(|e| e.to_string());
            post_ui(hwnd, UiMessage::DropdownSearchLoaded { generation: gen, result: res });
        });
    }

    fn check_missing_requests(&mut self, only_id: Option<String>) {
        if self.state.missing_check.checking {
            return;
        }
        let targets: Vec<_> = self
            .state
            .missing_requests
            .iter()
            .filter(|r| only_id.as_deref().map_or(true, |id| r.id == id))
            .cloned()
            .collect();
        if targets.is_empty() {
            return;
        }
        self.state.missing_check.generation = self.state.missing_check.generation.wrapping_add(1);
        let gen = self.state.missing_check.generation;
        self.state.missing_check.checking = true;
        self.state.missing_check.checking_id = only_id;
        let hwnd = self.hwnd_raw();
        let api = self.api.clone();
        spawn_worker("idlix-missing-check", move || {
            let mut updates = Vec::new();
            for req in targets {
                let req_val = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
                let results: Vec<serde_json::Value> = api
                    .search(&req.title)
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|m| serde_json::to_value(m).ok())
                    .collect();
                let matched = score_missing_match(&req_val, &results);
                updates.push((req.id, matched));
            }
            post_ui(hwnd, UiMessage::MissingCheckDone { generation: gen, updates });
        });
    }

    fn handle_ui_message(&mut self, msg: UiMessage) {
        match msg {
            UiMessage::HomeLoaded {
                generation,
                result,
                collections,
            } => {
                if generation != self.state.home.generation {
                    return;
                }
                self.state.home.loading = false;
                if let Ok(cols) = collections {
                    self.state.home.collections = cols;
                }
                match result {
                    Ok(home) => {
                        let mut heroes = Vec::new();
                        for sec in home.sections() {
                            let st = sec.section_type.to_ascii_lowercase();
                            if st == "featured" || st == "hero" || st == "tmdb_trending" {
                                for it in &sec.data {
                                    if heroes.len() < 8
                                        && !heroes.iter().any(|h: &MediaItem| h.id == it.id && h.content_type == it.content_type)
                                    {
                                        heroes.push(it.clone());
                                    }
                                }
                            }
                            if heroes.len() >= 8 {
                                break;
                            }
                        }
                        if heroes.is_empty() {
                            if let Some(sec) = home.sections().find(|s| !s.data.is_empty()) {
                                heroes = sec.data.iter().take(6).cloned().collect();
                            }
                        }
                        self.state.home.hero_items = heroes;
                        self.state.home.hero_index = 0;
                        self.state.home.data = Some(home);
                        self.state.home.error = None;
                        self.fetch_personalized_rows(generation);
                    }
                    Err(e) => {
                        self.state.home.error = Some(e);
                    }
                }
                self.invalidate();
            }
            UiMessage::PersonalizedLoaded { generation, rows } => {
                if generation == self.state.home.generation {
                    self.state.home.personalized = rows;
                    self.invalidate();
                }
            }
            UiMessage::CatalogFiltersLoaded { is_movie, result } => {
                if let Ok(opts) = result {
                    if is_movie {
                        self.state.movies.options = Some(opts);
                    } else {
                        self.state.tv.options = Some(opts);
                    }
                    self.invalidate();
                }
            }
            UiMessage::CatalogLoaded {
                is_movie,
                generation,
                append,
                result,
            } => {
                let cat = if is_movie { &mut self.state.movies } else { &mut self.state.tv };
                if generation != cat.generation {
                    return;
                }
                cat.loading = false;
                cat.loading_more = false;
                match result {
                    Ok(page) => {
                        if append {
                            for it in page.data {
                                if !cat.items.iter().any(|x| x.id == it.id && x.content_type == it.content_type) {
                                    cat.items.push(it);
                                }
                            }
                        } else {
                            cat.items = page.data;
                        }
                        cat.page = page.pagination.page.max(if append { cat.page + 1 } else { 1 });
                        cat.total_pages = page.pagination.total_pages;
                        cat.total = page.pagination.total;
                        cat.error = None;
                    }
                    Err(e) => {
                        cat.error = Some(e);
                    }
                }
                self.invalidate();
            }
            UiMessage::UniversesLoaded { generation, result } => {
                if generation != self.state.universes_generation {
                    return;
                }
                self.state.universes_loading = false;
                match result {
                    Ok(cols) => {
                        self.state.home.collections = cols;
                        self.state.universes_error = None;
                    }
                    Err(e) => self.state.universes_error = Some(e),
                }
                self.invalidate();
            }
            UiMessage::CollectionDetailLoaded { generation, result } => {
                if generation != self.state.collection_detail.generation {
                    return;
                }
                self.state.collection_detail.loading = false;
                match result {
                    Ok(d) => {
                        self.state.collection_detail.detail = Some(d);
                        self.state.collection_detail.error = None;
                    }
                    Err(e) => self.state.collection_detail.error = Some(e),
                }
                self.invalidate();
            }
            UiMessage::DetailLoaded {
                generation,
                is_series,
                result,
            } => {
                if generation != self.state.detail.generation {
                    return;
                }
                self.state.detail.loading = false;
                match result {
                    Ok(item) => {
                        let first_season = if is_series {
                            item.seasons
                                .iter()
                                .find(|s| s.number() > 0)
                                .or_else(|| item.seasons.first())
                                .map(|s| s.number())
                        } else {
                            None
                        };
                        let slug = item.slug.clone().unwrap_or_else(|| self.state.detail.slug.clone());
                        self.state.detail.item = Some(item);
                        self.state.detail.error = None;
                        if let Some(s_num) = first_season {
                            self.fetch_season(slug, s_num);
                        }
                    }
                    Err(e) => {
                        self.state.detail.error = Some(e);
                    }
                }
                self.invalidate();
            }
            UiMessage::DetailRelatedLoaded { generation, items } => {
                if generation == self.state.detail.generation {
                    self.state.detail.related = items;
                    self.invalidate();
                }
            }
            UiMessage::SeasonLoaded {
                generation,
                season_num,
                result,
            } => {
                if generation != self.state.detail.season_generation {
                    return;
                }
                self.state.detail.season_loading = false;
                if let Ok(info) = result {
                    self.state.detail.selected_season = season_num;
                    self.state.detail.season_info = Some(info);
                }
                self.invalidate();
            }
            UiMessage::SearchLoaded { generation, result } => {
                if generation != self.state.search.generation {
                    return;
                }
                self.state.search.loading = false;
                match result {
                    Ok(items) => {
                        self.state.search.results = items;
                        self.state.search.error = None;
                    }
                    Err(e) => self.state.search.error = Some(e),
                }
                self.invalidate();
            }
            UiMessage::TrendingLoaded { result } => {
                if let Ok(tr) = result {
                    self.state.search.trending = Some(tr);
                    self.invalidate();
                }
            }
            UiMessage::DropdownSearchLoaded { generation, result } => {
                if generation != self.state.search.dropdown_generation {
                    return;
                }
                self.state.search.dropdown_loading = false;
                if let Ok(items) = result {
                    self.state.search.dropdown_results = items;
                }
                self.invalidate();
            }
            UiMessage::MissingCheckDone { generation, updates } => {
                if generation != self.state.missing_check.generation {
                    return;
                }
                self.state.missing_check.checking = false;
                self.state.missing_check.checking_id = None;
                let mut found_count = 0usize;
                for (id, matched) in updates {
                    if let Some(m) = matched {
                        self.store.update_missing_status(&id, "found", Some(&m));
                        found_count += 1;
                    } else {
                        self.store.update_missing_status(&id, "waiting", None);
                    }
                }
                self.state.reload_library(self.store);
                if found_count > 0 {
                    self.show_toast(format!("Found {found_count} available title(s)!"));
                } else {
                    self.show_toast("Availability check complete — no new matches yet.");
                }
                self.invalidate();
            }
        }
    }

    // --- Player lifecycle ---------------------------------------------------

    fn player_target_rect(&self) -> RECT {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        let show_overlay = self.player.overlay.loading || !self.player.overlay.error_text.is_empty();
        if show_overlay {
            return RECT { left: 0, top: 0, right: 1, bottom: 1 };
        }
        let top = if self.state.is_fullscreen { 0 } else { PLAYER_BAR_H as i32 };
        RECT {
            left: 0,
            top,
            right: (rc.right - rc.left).max(1),
            bottom: (rc.bottom - rc.top).max(top + 1),
        }
    }

    fn start_player(&mut self, req: PlayRequest) {
        // Low-RAM requirement: IMMEDIATELY clear GPU + CPU image caches & hide Search EDIT!
        self.close_search_dropdown();
        self.clear_all_image_caches();
        self.state.player_active = true;
        self.state.player_title = req.title.clone();
        self.state.player_meta = Some(req.meta.clone());
        self.layout_search_edit();

        let settings = self.store.load_settings();
        let captions = self.store.load_caption_prefs();
        let rect = RECT { left: 0, top: 0, right: 1, bottom: 1 };
        if let Err(err) = self
            .player
            .start(self.hwnd, rect, req, &self.api, self.store, &settings, &captions)
        {
            self.player.overlay.loading = false;
            self.player.overlay.error_text = err;
        }
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_PLAYER_EVENTS, 80, None);
            let _ = SetTimer(Some(self.hwnd), TIMER_PLAYER_PROGRESS, 5000, None);
            let _ = SetTimer(Some(self.hwnd), TIMER_PLAYER_CLAIM, 180_000, None);
            let _ = SetFocus(Some(self.hwnd));
        }
        trim_process_memory();
        self.invalidate();
    }

    fn leave_player(&mut self) {
        if !self.state.player_active {
            return;
        }
        if self.state.is_fullscreen {
            self.toggle_fullscreen();
        }
        self.player.stop();
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_PLAYER_EVENTS);
            let _ = KillTimer(Some(self.hwnd), TIMER_PLAYER_PROGRESS);
            let _ = KillTimer(Some(self.hwnd), TIMER_PLAYER_CLAIM);
        }
        self.state.player_active = false;
        self.state.player_title.clear();
        self.state.player_meta = None;
        trim_process_memory();
        self.layout_search_edit();
        self.state.reload_library(self.store);
        self.invalidate();
    }

    fn apply_player_action(&mut self, action: PlayerAction) {
        match action {
            PlayerAction::None => {}
            PlayerAction::LeavePlayer => self.leave_player(),
            PlayerAction::ToggleFullscreen => {
                self.toggle_fullscreen();
                self.player.resize(self.player_target_rect());
                self.invalidate();
            }
            PlayerAction::StatusChanged => {
                self.player.resize(self.player_target_rect());
                self.invalidate();
            }
            PlayerAction::TitleChanged(t) => {
                self.state.player_title = t;
                self.player.resize(self.player_target_rect());
                self.invalidate();
            }
        }
    }

    fn toggle_fullscreen(&mut self) {
        unsafe {
            if !self.state.is_fullscreen {
                let mut rc = RECT::default();
                let _ = GetWindowRect(self.hwnd, &mut rc);
                self.saved_placement_rect = Some(rc);
                self.saved_style = GetWindowLongPtrW(self.hwnd, GWL_STYLE);
                let mon = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(mon, &mut mi).as_bool() {
                    let style = (self.saved_style as u32) & !WS_OVERLAPPEDWINDOW.0;
                    SetWindowLongPtrW(self.hwnd, GWL_STYLE, (style | WS_POPUP.0) as isize);
                    let r = mi.rcMonitor;
                    let _ = SetWindowPos(
                        self.hwnd,
                        Some(HWND_TOP),
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOOWNERZORDER | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                    );
                }
                self.state.is_fullscreen = true;
            } else {
                SetWindowLongPtrW(self.hwnd, GWL_STYLE, self.saved_style);
                let r = self.saved_placement_rect.unwrap_or(RECT {
                    left: 80,
                    top: 60,
                    right: 1440,
                    bottom: 920,
                });
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    r.left,
                    r.top,
                    (r.right - r.left).max(760),
                    (r.bottom - r.top).max(480),
                    SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                );
                extend_frame_into_client(self.hwnd);
                self.state.is_fullscreen = false;
                self.state.window_maximized = IsZoomed(self.hwnd).as_bool();
            }
            self.player.overlay.is_fullscreen = self.state.is_fullscreen;
            self.layout_search_edit();
        }
    }

    // --- Actions dispatch ---------------------------------------------------

    fn handle_action(&mut self, action: HitAction) {
        match action {
            HitAction::GoHome => self.set_route(Route::Browse(Tab::Home), true),
            HitAction::GoBack => self.go_back(),
            HitAction::SelectTab(tab) => self.set_route(Route::Browse(tab), true),
            HitAction::FocusSearch => self.focus_search(),
            HitAction::Refresh => self.refresh_current_view(),
            HitAction::ShowShortcuts => dialogs::show_shortcuts_dialog(self.hwnd),
            HitAction::ShowSettings => {
                let stats = crate::imaging::cache_stats();
                let images = self.images.clone();
                let gpu = &mut self.gpu;
                let mut clear_fn = || {
                    gpu.clear();
                    images.clear_memory_cache();
                    let _ = crate::imaging::clear_disk_cache();
                    crate::imaging::cache_stats()
                };
                if let Some(updated) = dialogs::show_settings_dialog(self.hwnd, self.store, stats, &mut clear_fn) {
                    self.player.refresh_settings(&updated);
                    let budget = if updated.low_ram_mode { 2 * 1024 * 1024 } else { 24 * 1024 * 1024 };
                    self.images.set_budget_bytes(budget);
                    if updated.low_ram_mode {
                        self.gpu.set_budget(GPU_CACHE_MAX_ENTRIES_LOW, GPU_CACHE_MAX_BYTES_LOW);
                    } else {
                        self.gpu.set_budget(self::state::GPU_CACHE_MAX_ENTRIES, self::state::GPU_CACHE_MAX_BYTES);
                    }
                    self.d2d.set_low_ram_mode(updated.low_ram_mode);
                    self.show_toast("Settings saved.");
                }
                self.invalidate();
            }
            HitAction::ScrollToTop => {
                self.state.scroll_y = 0.0;
                self.invalidate();
            }

            // Search dropdown
            HitAction::DropdownResult(item) => {
                self.close_search_dropdown();
                let slug = item.slug.clone().unwrap_or_default();
                if !slug.is_empty() {
                    if item.is_series() {
                        self.set_route(Route::Series(slug), true);
                    } else {
                        self.set_route(Route::Movie(slug), true);
                    }
                }
            }
            HitAction::DropdownRecent(q) => {
                self.close_search_dropdown();
                self.set_route(Route::Search(q), true);
            }
            HitAction::DropdownRemoveRecent(q) => {
                self.store.remove_search_history(&q);
                self.state.search_history = self.store.list_search_history();
                self.invalidate();
            }
            HitAction::DropdownClearRecent => {
                self.store.clear_search_history();
                self.state.search_history.clear();
                self.invalidate();
            }
            HitAction::DropdownViewAll(q) => {
                self.close_search_dropdown();
                self.set_route(Route::Search(q), true);
            }
            HitAction::CloseDropdown => {
                self.close_search_dropdown();
                self.invalidate();
            }

            // Hero
            HitAction::HeroPrev => {
                let n = self.state.home.hero_items.len();
                if n > 0 {
                    self.state.home.hero_index = (self.state.home.hero_index + n - 1) % n;
                    self.invalidate();
                }
            }
            HitAction::HeroNext => {
                let n = self.state.home.hero_items.len();
                if n > 0 {
                    self.state.home.hero_index = (self.state.home.hero_index + 1) % n;
                    self.invalidate();
                }
            }
            HitAction::HeroDot(i) => {
                if i < self.state.home.hero_items.len() {
                    self.state.home.hero_index = i;
                    self.invalidate();
                }
            }
            HitAction::HeroPlay => {
                if let Some(hero) = self.state.home.hero_items.get(self.state.home.hero_index).cloned() {
                    if hero.is_series() {
                        if let Some(slug) = hero.slug.filter(|s| !s.is_empty()) {
                            self.set_route(Route::Series(slug), true);
                        }
                    } else if hero.has_video {
                        let resume = self.store.get_progress(&hero.content_type, &hero.id).map(|p| p.position);
                        self.start_player(PlayRequest {
                            content_type: hero.content_type.clone(),
                            content_id: hero.id.clone(),
                            title: hero.display_title().to_string(),
                            meta: item_meta_json(&hero),
                            resume_pos: resume,
                            ..Default::default()
                        });
                    }
                }
            }
            HitAction::HeroMoreInfo => {
                if let Some(hero) = self.state.home.hero_items.get(self.state.home.hero_index).cloned() {
                    let is_series = hero.is_series();
                    if let Some(slug) = hero.slug.filter(|s| !s.is_empty()) {
                        if is_series {
                            self.set_route(Route::Series(slug), true);
                        } else {
                            self.set_route(Route::Movie(slug), true);
                        }
                    }
                }
            }
            HitAction::HeroToggleWatchlist => {
                if let Some(hero) = self.state.home.hero_items.get(self.state.home.hero_index).cloned() {
                    let added = self.store.toggle_watchlist(&item_meta_json(&hero));
                    self.state.reload_library(self.store);
                    self.show_toast(if added { "Added to Watchlist" } else { "Removed from Watchlist" });
                }
            }
            HitAction::HeroToggleBookmark => {
                if let Some(hero) = self.state.home.hero_items.get(self.state.home.hero_index).cloned() {
                    self.open_bookmark_picker_for(&hero);
                }
            }

            // Cards / Navigation
            HitAction::OpenItem { content_type, slug, id: _ } => {
                if !slug.is_empty() {
                    if content_type == "tv_series" || content_type == "series" {
                        self.set_route(Route::Series(slug), true);
                    } else {
                        self.set_route(Route::Movie(slug), true);
                    }
                }
            }
            HitAction::OpenCollection(slug) => self.set_route(Route::Collection(slug), true),
            HitAction::OpenMoodGenre(genre) => {
                let sort = self.state.movies.filter.sort.clone();
                self.state.movies.filter = apply_preset_to_filter(&genre, sort);
                self.state.movies.items.clear();
                self.set_route(Route::Browse(Tab::Movies), true);
                self.fetch_catalog(true, false);
            }
            HitAction::PlayEpisodeDirect { meta, title, resume_pos } => {
                let ct = meta.get("contentType").and_then(|v| v.as_str()).unwrap_or("episode").to_string();
                let cid = meta.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                if !cid.is_empty() {
                    self.start_player(PlayRequest {
                        content_type: ct,
                        content_id: cid,
                        title,
                        meta: *meta,
                        resume_pos,
                        ..Default::default()
                    });
                }
            }
            HitAction::RemoveContinueWatching { content_type, content_id } => {
                self.store.remove_history(&content_type, &content_id);
                self.state.reload_library(self.store);
                self.invalidate();
            }
            HitAction::CarouselScroll { key, delta, max_offset } => {
                self.state.scroll_carousel(&key, delta, max_offset);
                self.invalidate();
            }

            // Catalog
            HitAction::CatalogPreset(preset) => {
                let is_movie = matches!(self.state.route, Route::Browse(Tab::Movies));
                let cat = if is_movie { &mut self.state.movies } else { &mut self.state.tv };
                cat.filter = apply_preset_to_filter(&preset, cat.filter.sort.clone());
                self.state.scroll_y = 0.0;
                self.fetch_catalog(is_movie, false);
                self.invalidate();
            }
            HitAction::CatalogSort(sort) => {
                let is_movie = matches!(self.state.route, Route::Browse(Tab::Movies));
                let cat = if is_movie { &mut self.state.movies } else { &mut self.state.tv };
                cat.filter.sort = sort;
                self.state.scroll_y = 0.0;
                self.fetch_catalog(is_movie, false);
                self.invalidate();
            }
            HitAction::CatalogReset => {
                let is_movie = matches!(self.state.route, Route::Browse(Tab::Movies));
                let cat = if is_movie { &mut self.state.movies } else { &mut self.state.tv };
                cat.filter = Default::default();
                self.state.scroll_y = 0.0;
                self.fetch_catalog(is_movie, false);
                self.invalidate();
            }
            HitAction::OpenFilterMenu { kind, is_movie, anchor_x, anchor_y } => {
                self.show_filter_popup(kind, is_movie, anchor_x, anchor_y);
            }

            // Popular
            HitAction::PopularFilter(f) => {
                self.state.popular_filter = f;
                self.invalidate();
            }

            // Library
            HitAction::SelectLibTab(lt) => {
                self.state.lib_tab = lt;
                self.state.scroll_y = 0.0;
                self.state.reload_library(self.store);
                self.invalidate();
            }
            HitAction::SelectBookmarkFolder(folder) => {
                self.state.bookmark_folder = folder;
                self.state.reload_library(self.store);
                self.invalidate();
            }
            HitAction::NewBookmarkFolder => {
                if let Some(name) = dialogs::prompt_text_input(self.hwnd, "New Bookmark Folder", "Folder name:", "") {
                    let trimmed = name.trim();
                    if !trimmed.is_empty() {
                        self.store.add_bookmark_folder(trimmed);
                        self.state.bookmark_folder = trimmed.to_string();
                        self.state.reload_library(self.store);
                        self.invalidate();
                    }
                }
            }
            HitAction::RemoveWatchlist { content_type, content_id } => {
                self.store.toggle_watchlist(&json!({ "contentType": content_type, "id": content_id }));
                self.state.reload_library(self.store);
                self.invalidate();
            }
            HitAction::RemoveBookmark { content_type, content_id } => {
                self.store.remove_bookmark(&content_type, &content_id);
                self.state.reload_library(self.store);
                self.invalidate();
            }
            HitAction::RemoveHistory { content_type, slug_or_id } => {
                self.store.remove_recent_watched(&content_type, &slug_or_id);
                self.state.reload_library(self.store);
                self.invalidate();
            }
            HitAction::ClearHistory => {
                self.store.clear_recent_watched();
                self.state.reload_library(self.store);
                self.show_toast("History cleared.");
            }
            HitAction::PlayScene { meta, title, position } => {
                let ct = meta.get("contentType").and_then(|v| v.as_str()).unwrap_or("movie").to_string();
                let cid = meta.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                if !cid.is_empty() {
                    self.start_player(PlayRequest {
                        content_type: ct,
                        content_id: cid,
                        title,
                        meta: *meta,
                        resume_pos: Some(position),
                        ..Default::default()
                    });
                }
            }
            HitAction::RemoveScene(scene_id) => {
                self.store.remove_scene_bookmark(&scene_id);
                self.state.reload_library(self.store);
                self.invalidate();
            }
            HitAction::AddMissingRequest => {
                if let Some((title, ct, year, note)) = dialogs::show_add_missing_request_dialog(self.hwnd) {
                    self.store.add_missing_request(&title, &ct, &year, &note);
                    self.state.reload_library(self.store);
                    self.show_toast(format!("Requested '{title}'"));
                }
            }
            HitAction::CheckAllMissing => self.check_missing_requests(None),
            HitAction::CheckOneMissing(id) => self.check_missing_requests(Some(id)),
            HitAction::RemoveMissing(id) => {
                self.store.remove_missing_request(&id);
                self.state.reload_library(self.store);
                self.invalidate();
            }

            // Search view
            HitAction::SetSearchFilter(sf) => {
                self.state.search.filter = sf;
                self.invalidate();
            }
            HitAction::RunSearchQuery(q) => {
                self.set_route(Route::Search(q), true);
            }
            HitAction::SaveMissingFromSearch(q) => {
                self.store.add_missing_request(&q, "movie", "", "");
                self.state.reload_library(self.store);
                self.show_toast(format!("Saved '{q}' to Missing / Requests"));
            }

            // Detail view
            HitAction::DetailPlay { restart } => {
                let Some(item) = self.state.detail.item.clone() else {
                    return;
                };
                if item.is_series() {
                    let slug = item.slug.as_deref().unwrap_or("");
                    if let Some(p) = self.store.list_continue_watching(24).into_iter().find(|p| p.series_slug.as_deref() == Some(slug)) {
                        let title = format!("{} — S{} E{}", item.display_title(), p.season_number.unwrap_or(1), p.episode_number.unwrap_or(1));
                        let meta = serde_json::to_value(&p).unwrap_or_else(|_| json!({}));
                        self.start_player(PlayRequest {
                            content_type: p.content_type,
                            content_id: p.id,
                            title,
                            meta,
                            resume_pos: Some(p.position),
                            ..Default::default()
                        });
                    } else if let Some(s) = &self.state.detail.season_info {
                        if let Some(idx) = s.episodes.iter().position(|e| e.has_video) {
                            self.play_detail_episode(idx);
                        }
                    }
                } else if item.has_video {
                    let resume = if restart {
                        None
                    } else {
                        self.store.get_progress(&item.content_type, &item.id).map(|p| p.position)
                    };
                    self.start_player(PlayRequest {
                        content_type: item.content_type.clone(),
                        content_id: item.id.clone(),
                        title: item.display_title().to_string(),
                        meta: item_meta_json(&item),
                        resume_pos: resume,
                        ..Default::default()
                    });
                }
            }
            HitAction::DetailToggleWatchlist => {
                if let Some(item) = self.state.detail.item.clone() {
                    let added = self.store.toggle_watchlist(&item_meta_json(&item));
                    self.state.reload_library(self.store);
                    self.show_toast(if added { "Added to Watchlist" } else { "Removed from Watchlist" });
                }
            }
            HitAction::DetailBookmarkPicker => {
                if let Some(item) = self.state.detail.item.clone() {
                    self.open_bookmark_picker_for(&item);
                }
            }
            HitAction::SelectSeason(num) => {
                if let Some(item) = &self.state.detail.item {
                    let slug = item.slug.clone().unwrap_or_else(|| self.state.detail.slug.clone());
                    self.fetch_season(slug, num);
                    self.invalidate();
                }
            }
            HitAction::ToggleEpisodeViewMode(grid) => {
                self.state.detail.episode_grid_mode = Some(grid);
                self.invalidate();
            }
            HitAction::PlaySeasonEpisode { index } => self.play_detail_episode(index),
            HitAction::ToggleEpisodeWatched { episode_id, season_number, episode_number } => {
                let series_slug = self.state.detail.item.as_ref().and_then(|i| i.slug.clone());
                self.store.toggle_watched(
                    "episode",
                    &episode_id,
                    series_slug.as_deref(),
                    Some(season_number),
                    Some(episode_number),
                );
                self.invalidate();
            }

            // Player overlay
            HitAction::PlayerLeave => self.leave_player(),
            HitAction::PlayerRetry => {
                let _ = self.player.retry(self.hwnd, &self.api);
                self.player.resize(self.player_target_rect());
                self.invalidate();
            }
            HitAction::PlayerSkipIntro => {
                self.player.skip_intro();
                self.invalidate();
            }
            HitAction::PlayerSkipOutro => { self.player.skip_outro(); self.invalidate(); }
            HitAction::PlayerEpisodes => { self.player.toggle_episodes_drawer(); self.invalidate(); }
            HitAction::PlayerSeason(season_num) => {
                self.player.select_season(season_num, &self.api);
                self.invalidate();
            }
            HitAction::PlayerEpisode(index) => {
                if let Some(title) = self.player.play_drawer_episode_at(index, self.hwnd, &self.api) {
                    self.state.player_title = title;
                    self.player.toggle_episodes_drawer();
                    self.player.resize(self.player_target_rect());
                    self.invalidate();
                }
            }
            HitAction::PlayerToggleAutoNext => { self.player.toggle_auto_next(self.store); self.invalidate(); }
            HitAction::PlayerPlayUpNext => {
                if let Some(title) = self.player.play_next(self.hwnd, &self.api) {
                    self.state.player_title = title;
                    self.player.resize(self.player_target_rect());
                    self.invalidate();
                }
            }
            HitAction::PlayerDismissUpNext => {
                self.player.dismiss_up_next();
                self.invalidate();
            }
            HitAction::PlayerBookmarkScene => {
                let label = dialogs::prompt_text_input(self.hwnd, "Bookmark Scene", "Optional note:", "").unwrap_or_default();
                if self.player.bookmark_current_scene(self.store, &label) {
                    self.show_toast("Scene bookmarked!");
                }
                self.invalidate();
            }
            HitAction::PlayerToggleFullscreen => {
                self.toggle_fullscreen();
                self.player.resize(self.player_target_rect());
                self.invalidate();
            }
            HitAction::WindowMinimize => unsafe {
                let _ = ShowWindow(self.hwnd, SW_MINIMIZE);
            },
            HitAction::WindowMaximize => unsafe {
                let cmd = if IsZoomed(self.hwnd).as_bool() {
                    SW_RESTORE
                } else {
                    SW_MAXIMIZE
                };
                let _ = ShowWindow(self.hwnd, cmd);
            },
            HitAction::WindowClose => unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            },
        }
    }

    fn open_bookmark_picker_for(&mut self, item: &MediaItem) {
        let folders = self.store.list_bookmark_folders();
        let current = self.store.get_bookmark(&item.content_type, &item.id).map(|b| b.folder);
        if let Some(chosen) = dialogs::show_bookmark_folder_picker(self.hwnd, &folders, current.as_deref()) {
            if chosen.is_empty() {
                self.store.remove_bookmark(&item.content_type, &item.id);
                self.show_toast("Bookmark removed");
            } else {
                self.store.set_bookmark_folder(&item_meta_json(item), &chosen, None);
                self.show_toast(format!("Bookmarked in '{chosen}'"));
            }
            self.state.reload_library(self.store);
            self.invalidate();
        }
    }

    fn play_detail_episode(&mut self, index: usize) {
        let (Some(series), Some(season)) = (self.state.detail.item.clone(), self.state.detail.season_info.clone()) else {
            return;
        };
        let Some(ep) = season.episodes.get(index) else {
            return;
        };
        if !ep.has_video {
            self.show_toast("This episode is coming soon.");
            return;
        }
        let s_num = season.number();
        let playlist = build_season_playlist(&series, s_num, &season.episodes);
        let ep_num = ep.episode_number.unwrap_or(index as i64 + 1);
        let title = format!("{} — S{s_num} E{ep_num} · {}", series.display_title(), ep.name);
        let resume = self.store.get_progress("episode", &ep.id).map(|p| p.position);
        self.start_player(PlayRequest {
            content_type: "episode".into(),
            content_id: ep.id.clone(),
            title,
            meta: episode_meta_json(&series, s_num, ep),
            resume_pos: resume,
            playlist,
            playlist_index: index,
        });
    }

    fn show_filter_popup(&mut self, kind: FilterMenuKind, is_movie: bool, ax: f32, ay: f32) {
        let cat = if is_movie { &self.state.movies } else { &self.state.tv };
        let Some(opts) = cat.options.clone() else {
            self.show_toast("Loading filter options…");
            return;
        };
        let current = match kind {
            FilterMenuKind::Genre => cat.filter.genre.clone(),
            FilterMenuKind::Country => cat.filter.country.clone(),
            FilterMenuKind::Year => cat.filter.year.clone(),
            FilterMenuKind::Quality => cat.filter.quality.clone(),
        };
        let mut items: Vec<(String, String)> = vec![(String::new(), "All".into())];
        match kind {
            FilterMenuKind::Genre => {
                for g in opts.genres {
                    let val = g.slug.clone().filter(|s| !s.is_empty()).unwrap_or(g.id);
                    items.push((val, g.name));
                }
            }
            FilterMenuKind::Country => {
                for c in opts.countries {
                    items.push((c.code, c.name));
                }
            }
            FilterMenuKind::Year => {
                for y in opts.years {
                    items.push((y.clone(), y));
                }
            }
            FilterMenuKind::Quality => {
                for q in opts.qualities {
                    items.push((q.clone(), q));
                }
            }
        }
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            for (i, (val, label)) in items.iter().enumerate() {
                let mut flags = MF_STRING;
                if val.eq_ignore_ascii_case(&current) {
                    flags |= MF_CHECKED;
                }
                let w = wide_null(label);
                let _ = AppendMenuW(menu, flags, i + 1, PCWSTR(w.as_ptr()));
            }
            let mut pt = POINT { x: ax as i32, y: ay as i32 };
            let _ = ClientToScreen(self.hwnd, &mut pt);
            let cmd = TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD, pt.x, pt.y, None, self.hwnd, None);
            let _ = DestroyMenu(menu);
            if cmd.0 > 0 {
                let idx = (cmd.0 as usize) - 1;
                if let Some((val, _)) = items.get(idx) {
                    let cat = if is_movie { &mut self.state.movies } else { &mut self.state.tv };
                    match kind {
                        FilterMenuKind::Genre => cat.filter.genre = val.clone(),
                        FilterMenuKind::Country => cat.filter.country = val.clone(),
                        FilterMenuKind::Year => cat.filter.year = val.clone(),
                        FilterMenuKind::Quality => cat.filter.quality = val.clone(),
                    }
                    self.state.scroll_y = 0.0;
                    self.fetch_catalog(is_movie, false);
                    self.invalidate();
                }
            }
        }
    }

    fn focus_search(&mut self) {
        if self.state.player_active {
            return;
        }
        unsafe {
            let _ = SetFocus(Some(self.search_edit));
            let _ = SendMessageW(self.search_edit, 0x00B1 /* EM_SETSEL */, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
        let q = get_edit_text(self.search_edit);
        self.state.search.dropdown_query = q;
        self.state.search.dropdown_open = true;
        self.invalidate();
    }

    fn submit_search(&mut self) {
        let q = get_edit_text(self.search_edit).trim().to_string();
        self.close_search_dropdown();
        if q.is_empty() {
            return;
        }
        self.set_route(Route::Search(q), true);
        unsafe {
            let _ = SetFocus(Some(self.hwnd));
        }
    }

    fn handle_paint(&mut self) {
        let mut ps = PAINTSTRUCT::default();
        unsafe {
            let _ = BeginPaint(self.hwnd, &mut ps);
            if self.d2d.ensure_target(self.hwnd).is_ok() {
                if let Some(target) = self.d2d.target.clone() {
                    target.BeginDraw();
                    target.Clear(Some(&BG));
                    let notify_hwnd = self.hwnd_raw();
                    {
                        let mut ctx = RenderCtx {
                            d2d: &self.d2d,
                            images: &self.images,
                            gpu: &mut self.gpu,
                            store: self.store,
                            notify_hwnd,
                            low_ram: self.d2d.low_ram(),
                        };
                        render_frame(&mut ctx, &mut self.state, &self.player.overlay);
                    }
                    if target.EndDraw(None, None).is_err() {
                        // Device lost / D2DERR_RECREATE_TARGET
                        self.gpu.clear();
                        self.d2d.discard_target();
                    }
                }
            }
            let _ = EndPaint(self.hwnd, &ps);
        }
    }
}

pub fn run(args: &[String]) -> Result<()> {
    unsafe {
        // Single-instance check
        let mutex = HANDLE(CreateMutexW(std::ptr::null(), 0, MUTEX_NAME.as_ptr()));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            forward_to_existing_instance(args);
            if !mutex.0.is_null() {
                let _ = CloseHandle(mutex);
            }
            return Ok(());
        }

        let _fonts = FontRegistrar::new();
        let store = Store::global();
        let settings = store.load_settings();
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);

        let icon = LoadIconW(Some(instance), PCWSTR(1 as *const u16))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .unwrap_or_default();

        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hIcon: icon,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: WND_CLASS,
            ..Default::default()
        };
        RegisterClassW(&class);

        let width = settings.window_width.clamp(760, 7680) as i32;
        let height = settings.window_height.clamp(480, 4320) as i32;

        let hwnd = CreateWindowExW(
            Default::default(),
            WND_CLASS,
            w!("IDLIX"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            width,
            height,
            None,
            None,
            Some(instance),
            None,
        )?;
        enable_dark_titlebar(hwnd);
        extend_frame_into_client(hwnd);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER,
        );

        // Native dark Search EDIT control
        let edit_font = CreateFontW(
            -14,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Plus Jakarta Sans"),
        );
        let search_edit = CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            w!(""),
            WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            600,
            16,
            230,
            28,
            Some(hwnd),
            Some(HMENU(ID_SEARCH_EDIT as *mut c_void)),
            Some(instance),
            None,
        )?;
        if !edit_font.0.is_null() {
            let _ = SendMessageW(search_edit, WM_SETFONT, Some(WPARAM(edit_font.0 as usize)), Some(LPARAM(1)));
        }
        let cue = wide_null("Search movies & series…");
        let _ = SendMessageW(search_edit, EM_SETCUEBANNER, Some(WPARAM(1)), Some(LPARAM(cue.as_ptr() as isize)));
        let orig_proc_raw = SetWindowLongPtrW(search_edit, GWLP_WNDPROC, search_edit_proc as *const () as usize as isize);
        let orig_edit_proc: WNDPROC = if orig_proc_raw != 0 {
            Some(std::mem::transmute::<isize, unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>(orig_proc_raw))
        } else {
            None
        };

        let mut app_state = AppState::new();
        app_state.reload_library(store);
        app_state.window_maximized = settings.window_maximized;
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        app_state.client_w = (rc.right - rc.left).max(1) as f32;
        app_state.client_h = (rc.bottom - rc.top).max(1) as f32;

        let mut app = Box::new(App {
            hwnd,
            search_edit,
            edit_bg_brush: CreateSolidBrush(colorref(EDIT_BG_COLOR)),
            edit_font,
            orig_edit_proc,
            store,
            api: Arc::new(GuestClient::new()),
            d2d: D2DResources::new(settings.low_ram_mode)?,
            images: ImageManager::new(settings.low_ram_mode),
            gpu: GpuBitmapCache::for_mode(settings.low_ram_mode),
            state: app_state,
            player: PlayerController::default(),
            saved_placement_rect: None,
            saved_style: 0,
            tracking_mouse: false,
            tracking_nc_mouse: false,
            suppress_edit_change: false,
            in_minimize: false,
            hand_cursor: false,
        });

        let app_ptr = app.as_mut() as *mut App;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
        SetWindowLongPtrW(search_edit, GWLP_USERDATA, app_ptr as isize);
        app.layout_search_edit();

        let _ = ShowWindow(hwnd, if settings.window_maximized { SW_MAXIMIZE } else { SW_SHOW });

        app.fetch_home();
        if let Some(cmd) = parse_cli_args(args) {
            app.apply_cli_command(cmd);
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        SetWindowLongPtrW(search_edit, GWLP_USERDATA, 0);
        drop(app);
        let _ = CloseHandle(mutex);
    }
    Ok(())
}

unsafe extern "system" fn search_edit_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if app_ptr.is_null() {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let app = &mut *app_ptr;
    if message == WM_KEYDOWN {
        match wparam.0 as u32 {
            0x0D => {
                // Enter
                if let Some(idx) = app.state.search.dropdown_selected {
                    if let Some(item) = app.state.search.dropdown_results.get(idx).cloned() {
                        app.handle_action(HitAction::DropdownResult(item));
                        return LRESULT(0);
                    }
                }
                app.submit_search();
                return LRESULT(0);
            }
            0x1B => {
                // Escape
                if app.state.search.dropdown_open {
                    app.close_search_dropdown();
                    let _ = SetFocus(Some(app.hwnd));
                    app.invalidate();
                    return LRESULT(0);
                }
                let _ = SetFocus(Some(app.hwnd));
                return LRESULT(0);
            }
            0x28 => {
                // Down arrow in dropdown
                if app.state.search.dropdown_open && !app.state.search.dropdown_results.is_empty() {
                    let max = app.state.search.dropdown_results.len().min(7);
                    let next = app.state.search.dropdown_selected.map_or(0, |i| (i + 1) % max);
                    app.state.search.dropdown_selected = Some(next);
                    app.invalidate();
                    return LRESULT(0);
                }
            }
            0x26 => {
                // Up arrow in dropdown
                if app.state.search.dropdown_open && !app.state.search.dropdown_results.is_empty() {
                    let max = app.state.search.dropdown_results.len().min(7);
                    let next = app.state.search.dropdown_selected.map_or(max - 1, |i| (i + max - 1) % max);
                    app.state.search.dropdown_selected = Some(next);
                    app.invalidate();
                    return LRESULT(0);
                }
            }
            0x4B if key_down(VK_CONTROL.0) => {
                let _ = SendMessageW(hwnd, 0x00B1, Some(WPARAM(0)), Some(LPARAM(-1)));
                return LRESULT(0);
            }
            _ => {}
        }
    }
    if let Some(orig) = app.orig_edit_proc {
        CallWindowProcW(Some(orig), hwnd, message, wparam, lparam)
    } else {
        DefWindowProcW(hwnd, message, wparam, lparam)
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if message == WM_NCCALCSIZE && wparam.0 != 0 {
        let is_popup = (GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_POPUP.0) != 0;
        if !is_popup && IsZoomed(hwnd).as_bool() {
            let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
            let pad = GetSystemMetrics(SM_CXPADDEDBORDER);
            let cx = GetSystemMetrics(SM_CXFRAME) + pad;
            let cy = GetSystemMetrics(SM_CYFRAME) + pad;
            params.rgrc[0].left += cx;
            params.rgrc[0].right -= cx;
            params.rgrc[0].top += cy;
            params.rgrc[0].bottom -= cy;
        }
        return LRESULT(0);
    }
    if message == WM_GETMINMAXINFO {
        let info = lparam.0 as *mut MINMAXINFO;
        if !info.is_null() {
            (*info).ptMinTrackSize.x = 760;
            (*info).ptMinTrackSize.y = 480;
        }
        return LRESULT(0);
    }
    if app_ptr.is_null() {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let app = &mut *app_ptr;

    match message {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            app.handle_paint();
            LRESULT(0)
        }
        WM_SIZE => {
            if wparam.0 == SIZE_MINIMIZED as usize {
                // Low-RAM requirement on minimize: discard D2D target, clear caches, trim OS working set.
                app.in_minimize = true;
                let _ = KillTimer(Some(hwnd), TIMER_IDLE_TRIM);
                app.gpu.clear();
                app.d2d.discard_target();
                app.images.clear_memory_cache();
                trim_process_memory();
                return LRESULT(0);
            }
            let was_min = app.in_minimize;
            app.in_minimize = false;
            let w = (lparam.0 as u32 & 0xffff).max(1);
            let h = ((lparam.0 as u32 >> 16) & 0xffff).max(1);
            app.state.client_w = w as f32;
            app.state.client_h = h as f32;
            app.state.window_maximized = IsZoomed(hwnd).as_bool();
            if !was_min {
                let _ = app.d2d.resize(w, h);
            }
            app.layout_search_edit();
            if app.state.player_active {
                app.player.resize(app.player_target_rect());
            }
            if !app.state.is_fullscreen {
                let _ = SetTimer(Some(hwnd), TIMER_SAVE_GEOM, 450, None);
            }
            app.invalidate();
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let dc = HDC(wparam.0 as *mut c_void);
            let _ = SetTextColor(dc, colorref(TEXT_PRIMARY));
            let _ = SetBkColor(dc, colorref(EDIT_BG_COLOR));
            LRESULT(app.edit_bg_brush.0 as isize)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xffff) as usize;
            let notif = ((wparam.0 >> 16) & 0xffff) as u32;
            if id == ID_SEARCH_EDIT {
                match notif {
                    EN_SETFOCUS => {
                        app.state.search.dropdown_open = true;
                        app.state.search.dropdown_query = get_edit_text(app.search_edit);
                        app.invalidate();
                    }
                    EN_KILLFOCUS => {
                        // Delay closing slightly so clicks inside dropdown still land in WM_LBUTTONDOWN.
                    }
                    EN_CHANGE if !app.suppress_edit_change => {
                        let q = get_edit_text(app.search_edit);
                        app.state.search.dropdown_open = true;
                        app.state.search.dropdown_query = q.clone();
                        app.state.search.dropdown_selected = None;
                        if q.trim().len() >= 2 {
                            let _ = SetTimer(Some(hwnd), TIMER_SEARCH_DEBOUNCE, 260, None);
                        } else {
                            let _ = KillTimer(Some(hwnd), TIMER_SEARCH_DEBOUNCE);
                            app.state.search.dropdown_results.clear();
                            app.state.search.dropdown_loading = false;
                        }
                        app.invalidate();
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_SAVE_GEOM => {
                    let _ = KillTimer(Some(hwnd), TIMER_SAVE_GEOM);
                    if !IsIconic(hwnd).as_bool() && !app.state.is_fullscreen {
                        let maximized = IsZoomed(hwnd).as_bool();
                        app.store.update_setting("window_maximized", &json!(maximized));
                        if !maximized {
                            let mut rc = RECT::default();
                            if GetWindowRect(hwnd, &mut rc).is_ok() {
                                let ww = (rc.right - rc.left).max(760);
                                let wh = (rc.bottom - rc.top).max(480);
                                app.store.update_setting("window_width", &json!(ww));
                                app.store.update_setting("window_height", &json!(wh));
                            }
                        }
                    }
                }
                TIMER_SEARCH_DEBOUNCE => {
                    let _ = KillTimer(Some(hwnd), TIMER_SEARCH_DEBOUNCE);
                    let q = get_edit_text(app.search_edit).trim().to_string();
                    if q.len() >= 2 {
                        app.fetch_dropdown_search(q);
                    }
                }
                TIMER_TOAST_CLEAR => {
                    let _ = KillTimer(Some(hwnd), TIMER_TOAST_CLEAR);
                    app.state.toast = None;
                    app.invalidate();
                }
                TIMER_PLAYER_EVENTS => {
                    if app.state.player_active {
                        let act = app.player.tick_events(app.store, &app.api, hwnd);
                        app.apply_player_action(act);
                    }
                }
                TIMER_PLAYER_PROGRESS => {
                    if app.state.player_active {
                        app.player.tick_progress();
                    }
                }
                TIMER_PLAYER_CLAIM => {
                    if app.state.player_active {
                        app.player.tick_claim_refresh(&app.api);
                    }
                }
                TIMER_IDLE_TRIM => {
                    let _ = KillTimer(Some(hwnd), TIMER_IDLE_TRIM);
                    if !app.in_minimize && !app.state.player_active {
                        trim_process_memory();
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_UI_MSG => {
            if lparam.0 != 0 {
                let msg = *Box::from_raw(lparam.0 as *mut UiMessage);
                app.handle_ui_message(msg);
            }
            LRESULT(0)
        }
        WM_IMAGE_READY => {
            app.invalidate();
            // One-shot settle timer: resets on every decode completion so we
            // only trim after image loading goes idle, never mid-scroll.
            let _ = SetTimer(Some(hwnd), TIMER_IDLE_TRIM, 2000, None);
            LRESULT(0)
        }
        WM_APP_STREAM_RESOLVED => {
            if lparam.0 != 0 {
                let res = PlayerController::take_stream_result(lparam);
                let _ = app.player.on_stream_resolved(res);
                app.player.resize(app.player_target_rect());
                app.invalidate();
            }
            LRESULT(0)
        }
        WM_APP_FEEDER_AUTH_EXPIRED => {
            if app.state.player_active {
                let action = app.player.on_feeder_auth_expired(wparam.0 as u64, lparam.0 as u16, hwnd, &app.api);
                app.apply_player_action(action);
            }
            LRESULT(0)
        }
        WM_COPYDATA_MSG => {
            if lparam.0 != 0 {
                let cds = &*(lparam.0 as *const CopyDataStruct);
                if cds.cb_data > 0 && !cds.lp_data.is_null() {
                    let slice = std::slice::from_raw_parts(cds.lp_data as *const u8, cds.cb_data as usize);
                    let raw = String::from_utf8_lossy(slice);
                    let parts: Vec<String> = raw
                        .trim_matches('\0')
                        .split('\n')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    if let Some(cmd) = parse_cli_args(&parts)
                        .or_else(|| parts.first().and_then(|s| parse_deep_link(s)))
                    {
                        app.apply_cli_command(cmd);
                    }
                }
            }
            LRESULT(1)
        }
        WM_NCHITTEST => {
            if app.state.is_fullscreen {
                return LRESULT(HTCLIENT as isize);
            }
            let mut pt = POINT {
                x: (lparam.0 as i32 as i16) as i32,
                y: ((lparam.0 as i32 >> 16) as i16) as i32,
            };
            let _ = ScreenToClient(hwnd, &mut pt);
            let x = pt.x;
            let y = pt.y;
            let cw = app.state.client_w as i32;
            let ch = app.state.client_h as i32;

            // Resize borders when not maximized
            if !IsZoomed(hwnd).as_bool() {
                let border = 6;
                let left = x < border;
                let right = x >= cw - border;
                let top = y < border;
                let bottom = y >= ch - border;
                if top && left {
                    return LRESULT(HTTOPLEFT as isize);
                }
                if top && right {
                    return LRESULT(HTTOPRIGHT as isize);
                }
                if bottom && left {
                    return LRESULT(HTBOTTOMLEFT as isize);
                }
                if bottom && right {
                    return LRESULT(HTBOTTOMRIGHT as isize);
                }
                if top {
                    return LRESULT(HTTOP as isize);
                }
                if bottom {
                    return LRESULT(HTBOTTOM as isize);
                }
                if left {
                    return LRESULT(HTLEFT as isize);
                }
                if right {
                    return LRESULT(HTRIGHT as isize);
                }
            }

            let bar_h = if app.state.player_active {
                PLAYER_BAR_H
            } else {
                TOP_BAR_H
            };
            if y >= 0 && (y as f32) < bar_h {
                // Return HTMAXBUTTON over Maximize/Restore so Windows 11 Snap Layouts work on hover
                let max_r = window_maximize_rect(app.state.client_w, app.state.player_active);
                let fx = x as f32;
                let fy = y as f32;
                if fx >= max_r.left && fx <= max_r.right && fy >= max_r.top && fy <= max_r.bottom {
                    return LRESULT(HTMAXBUTTON as isize);
                }
                // Interactive top bar controls remain normal client clicks
                if app.state.hit_test(fx, fy).is_some() {
                    return LRESULT(HTCLIENT as isize);
                }
                if !app.state.player_active {
                    let (ex, ey, ew, eh) =
                        search_edit_rect(app.state.client_w, app.state.is_fullscreen);
                    if x >= ex - 10 && x <= ex + ew + 10 && y >= ey - 3 && y <= ey + eh + 3 {
                        return LRESULT(HTCLIENT as isize);
                    }
                }
                // Empty space in top bar acts as draggable window caption
                return LRESULT(HTCAPTION as isize);
            }

            LRESULT(HTCLIENT as isize)
        }
        WM_NCMOUSEMOVE => {
            if wparam.0 == HTMAXBUTTON as usize {
                if !app.tracking_nc_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE | TME_NONCLIENT,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    app.tracking_nc_mouse = true;
                }
                if app.state.hovered_target != Some(HitAction::WindowMaximize) {
                    app.state.hovered_target = Some(HitAction::WindowMaximize);
                    app.invalidate();
                }
                return LRESULT(0);
            }
            if app.state.hovered_target.take().is_some() {
                app.invalidate();
            }
            DefWindowProcW(hwnd, message, wparam, lparam)
        }
        WM_NCMOUSELEAVE => {
            app.tracking_nc_mouse = false;
            if app.state.hovered_target == Some(HitAction::WindowMaximize) {
                app.state.hovered_target = None;
                app.invalidate();
            }
            LRESULT(0)
        }
        WM_NCLBUTTONDOWN => {
            if wparam.0 == HTMAXBUTTON as usize {
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, message, wparam, lparam)
        }
        WM_NCLBUTTONUP => {
            if wparam.0 == HTMAXBUTTON as usize {
                let cmd = if IsZoomed(hwnd).as_bool() {
                    SW_RESTORE
                } else {
                    SW_MAXIMIZE
                };
                let _ = ShowWindow(hwnd, cmd);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, message, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            if !app.tracking_mouse {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                app.tracking_mouse = true;
            }
            let x = (lparam.0 as i32 as i16) as f32;
            let y = ((lparam.0 as i32 >> 16) as i16) as f32;
            app.state.mouse_x = x;
            app.state.mouse_y = y;
            let next = app.state.hit_test(x, y);
            let is_hand = next.as_ref().is_some_and(|a| {
                !matches!(
                    a,
                    HitAction::WindowMinimize | HitAction::WindowMaximize | HitAction::WindowClose
                )
            });
            if is_hand != app.hand_cursor {
                app.hand_cursor = is_hand;
                let cur = LoadCursorW(None, if is_hand { IDC_HAND } else { IDC_ARROW }).unwrap_or_default();
                SetCursor(Some(cur));
            }
            if next != app.state.hovered_target {
                app.state.hovered_target = next;
                app.invalidate();
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            app.tracking_mouse = false;
            if app.state.hovered_target.take().is_some() {
                app.invalidate();
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 as i32 as i16) as f32;
            let y = ((lparam.0 as i32 >> 16) as i16) as f32;
            if let Some(action) = app.state.hit_test(x, y) {
                app.handle_action(action);
            } else {
                if app.state.search.dropdown_open {
                    app.close_search_dropdown();
                    app.invalidate();
                }
                if GetFocus() == app.search_edit {
                    let _ = SetFocus(Some(hwnd));
                }
            }
            LRESULT(0)
        }
        WM_XBUTTONDOWN_MSG => {
            let btn = ((wparam.0 >> 16) & 0xffff) as u16;
            if btn == 1 {
                app.go_back();
                return LRESULT(1);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            if app.state.player_active {
                return LRESULT(0);
            }
            let delta = ((wparam.0 >> 16) as i16) as f32;
            if key_down(VK_SHIFT.0) {
                if let Some(key) = app.state.carousel_at_point(app.state.mouse_x, app.state.mouse_y) {
                    app.state.scroll_carousel(&key, -delta * 1.4, 10_000.0);
                    app.invalidate();
                    return LRESULT(0);
                }
            }
            let next = (app.state.scroll_y - delta * 0.85).clamp(0.0, app.state.max_scroll_y);
            if (next - app.state.scroll_y).abs() > 0.1 {
                app.state.scroll_y = next;
                // Trigger infinite scroll near bottom on TV Shows / Movies tabs
                if app.state.max_scroll_y > 80.0 && app.state.scroll_y >= app.state.max_scroll_y - 420.0 {
                    match app.state.route {
                        Route::Browse(Tab::Movies) => app.fetch_catalog(true, true),
                        Route::Browse(Tab::TvShows) => app.fetch_catalog(false, true),
                        _ => {}
                    }
                }
                app.invalidate();
            }
            LRESULT(0)
        }
        WM_MOUSEHWHEEL_MSG => {
            if app.state.player_active {
                return LRESULT(0);
            }
            let delta = ((wparam.0 >> 16) as i16) as f32;
            if let Some(key) = app.state.carousel_at_point(app.state.mouse_x, app.state.mouse_y) {
                app.state.scroll_carousel(&key, delta * 1.4, 10_000.0);
                app.invalidate();
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            let ctrl = key_down(VK_CONTROL.0);
            let alt = key_down(VK_MENU.0);
            let shift = key_down(VK_SHIFT.0);

            if ctrl && vk == b'Q' as u32 {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            if vk == 0x7A /* F11 */ {
                app.toggle_fullscreen();
                if app.state.player_active {
                    app.player.resize(app.player_target_rect());
                }
                app.invalidate();
                return LRESULT(0);
            }
            if ctrl && vk == 0xBC /* Ctrl+, */ {
                app.handle_action(HitAction::ShowSettings);
                return LRESULT(0);
            }
            if (ctrl && vk == 0xBF) || (shift && vk == 0xBF) /* Ctrl+/ or ? */ {
                app.handle_action(HitAction::ShowShortcuts);
                return LRESULT(0);
            }
            if vk == 0x74 /* F5 */ || (ctrl && vk == b'R' as u32) {
                app.refresh_current_view();
                return LRESULT(0);
            }
            if app.state.player_active {
                let act = app.player.handle_key(vk);
                app.apply_player_action(act);
                return LRESULT(0);
            }
            if (ctrl && vk == b'K' as u32) || (!ctrl && !alt && vk == 0xBF) /* / */ {
                app.focus_search();
                return LRESULT(0);
            }
            if alt && vk == 0x25 /* Alt+Left */ {
                app.go_back();
                return LRESULT(0);
            }
            if vk == 0x1B /* Esc */ {
                if app.state.search.dropdown_open {
                    app.close_search_dropdown();
                    app.invalidate();
                } else if app.state.is_fullscreen {
                    app.toggle_fullscreen();
                    app.invalidate();
                } else if app.state.can_go_back() {
                    app.go_back();
                }
                return LRESULT(0);
            }
            if !ctrl && !alt && (b'1' as u32..=b'6' as u32).contains(&vk) {
                let tab = Tab::from_index((vk - b'1' as u32) as usize);
                app.set_route(Route::Browse(tab), true);
                return LRESULT(0);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            app.player.stop();
            app.store.flush_progress();
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}
