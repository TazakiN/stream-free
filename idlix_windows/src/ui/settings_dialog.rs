//! Modern Direct2D Sidebar + Search Settings modal dialog (Option 1).

use std::sync::Once;

use idlix_windows::models::AppSettings;
use idlix_windows::store::Store;
use serde_json::json;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ROUNDED_RECT};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWINDOWATTRIBUTE, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetKeyState, ReleaseCapture, SetFocus, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_BACK, VK_CONTROL, VK_ESCAPE, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, GetWindowRect, LoadCursorW, PostQuitMessage, RegisterClassW,
    SendMessageW, SetCursor, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HTCAPTION, IDC_ARROW, IDC_HAND,
    IDC_IBEAM, MSG, SWP_FRAMECHANGED, SWP_NOZORDER, SW_SHOW, WINDOW_EX_STYLE, WM_CHAR, WM_CLOSE,
    WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_NCLBUTTONDOWN, WM_PAINT, WM_SETCURSOR, WM_SIZE, WNDCLASSW, WS_CLIPCHILDREN, WS_POPUP,
};

use super::dialogs::{pick_open_json_file, pick_save_json_file};
use super::theme::{
    enable_dark_titlebar, rgba, D2DResources, ACCENT, ACCENT_HOVER, GREEN, TEXT_MUTED,
    TEXT_PRIMARY, TEXT_SECONDARY,
};

// ---------------------------------------------------------------------------
// Constants & Palette
// ---------------------------------------------------------------------------

const SETTINGS_WND_CLASS: PCWSTR = w!("IdlixModernSettingsDialogClass");
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

const MODAL_W: f32 = 760.0;
const MODAL_H: f32 = 524.0;
const SIDEBAR_W: f32 = 206.0;
const HEADER_H: f32 = 52.0;
const FOOTER_H: f32 = 56.0;

const C_BG_MAIN: D2D1_COLOR_F = rgb(0x14, 0x14, 0x18);
const C_BG_SIDE: D2D1_COLOR_F = rgb(0x10, 0x10, 0x14);
const C_BG_FOOT: D2D1_COLOR_F = rgb(0x11, 0x11, 0x15);
const C_SURFACE: D2D1_COLOR_F = rgb(0x1B, 0x1B, 0x22);
const C_SURFACE_HOVER: D2D1_COLOR_F = rgb(0x24, 0x24, 0x2E);
const C_SEG_TRACK: D2D1_COLOR_F = rgb(0x12, 0x12, 0x16);
const C_SEG_ACTIVE: D2D1_COLOR_F = rgb(0x2A, 0x2A, 0x35);
const C_TOGGLE_OFF: D2D1_COLOR_F = rgb(0x2B, 0x2B, 0x35);
const C_POPUP_BG: D2D1_COLOR_F = rgb(0x1C, 0x1C, 0x24);
const C_BORDER: D2D1_COLOR_F = rgba(0xff, 0xff, 0xff, 0.10);
const C_BORDER_SUBTLE: D2D1_COLOR_F = rgba(0xff, 0xff, 0xff, 0.06);
const C_BORDER_STRONG: D2D1_COLOR_F = rgba(0xff, 0xff, 0xff, 0.22);
const C_ACCENT_SOFT: D2D1_COLOR_F = rgba(0xd5, 0x00, 0x32, 0.16);

const fn rgb(r: u8, g: u8, b: u8) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: 1.0,
    }
}

// ---------------------------------------------------------------------------
// Option tables
// ---------------------------------------------------------------------------

const HWDEC_OPTIONS: [(&str, &str); 5] = [
    ("auto", "Auto (D3D11VA)"),
    ("d3d11va", "D3D11VA"),
    ("d3d11va-copy", "D3D11VA Copy"),
    ("auto-safe", "Auto Safe"),
    ("no", "Software (CPU)"),
];

const QUALITY_OPTIONS: [(i64, &str); 5] = [
    (360, "360p"),
    (480, "480p"),
    (720, "720p"),
    (1080, "1080p"),
    (0, "Max"),
];

const SKIP_INTRO_OPTIONS: [(i64, &str); 4] = [
    (0, "Off"),
    (60, "60s"),
    (85, "85s"),
    (90, "90s"),
];

const SKIP_OUTRO_OPTIONS: [(i64, &str); 4] = [
    (0, "Off"),
    (60, "60s"),
    (90, "90s"),
    (120, "120s"),
];

const SUB_LANG_OPTIONS: [(&str, &str); 3] = [
    ("id", "Indonesian"),
    ("en", "English"),
    ("off", "Off"),
];

const AUDIO_LANG_OPTIONS: [(&str, &str); 4] = [
    ("en", "English"),
    ("id", "Indonesian"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
];

const SUB_ASS_OPTIONS: [(&str, &str); 3] = [
    ("strip", "Strip"),
    ("force", "Force"),
    ("no", "Original"),
];

// ---------------------------------------------------------------------------
// Categories, Setting Items & Hit Actions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Category {
    Playback,
    SubtitlesAudio,
    Performance,
    StorageBackup,
}

impl Category {
    fn title(self) -> &'static str {
        match self {
            Category::Playback => "Playback",
            Category::SubtitlesAudio => "Subtitles & Audio",
            Category::Performance => "Performance",
            Category::StorageBackup => "Storage & Backup",
        }
    }

    fn nav_label(self) -> &'static str {
        match self {
            Category::Playback => "▶  Playback",
            Category::SubtitlesAudio => "▤  Subtitles & Audio",
            Category::Performance => "⚡  Performance",
            Category::StorageBackup => "◫  Storage & Backup",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingRowId {
    Hwdec,
    MaxQuality,
    SkipIntro,
    SkipOutro,
    AutoplayNext,
    VolumeBoost,
    SubLang,
    AudioLang,
    SubAssStyle,
    LowRamMode,
    PosterCache,
    LibraryBackup,
}

impl SettingRowId {
    fn keywords(self) -> &'static str {
        match self {
            SettingRowId::Hwdec => "hardware decoding gpu d3d11va acceleration video mpv performance",
            SettingRowId::MaxQuality => "max stream quality resolution 1080p 720p 480p 360p bandwidth playback",
            SettingRowId::SkipIntro => "skip intro length fallback chapter seconds playback",
            SettingRowId::SkipOutro => "skip outro window end credits episode seconds playback",
            SettingRowId::AutoplayNext => "autoplay next episode automatic queue playback",
            SettingRowId::VolumeBoost => "volume boost +6 db gain audio loudness quiet",
            SettingRowId::SubLang => "subtitle language indonesian english off captions",
            SettingRowId::AudioLang => "audio language soundtrack english indonesian japanese korean",
            SettingRowId::SubAssStyle => "subtitle styling ass strip force original captions",
            SettingRowId::LowRamMode => "low ram mode memory demuxer cache decode threads performance",
            SettingRowId::PosterCache => "poster cache clear storage disk images mb",
            SettingRowId::LibraryBackup => "guest library backup export import json watchlist bookmarks history storage",
        }
    }

    fn matches_query(self, query: &str) -> bool {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        let hay = self.keywords();
        q.split_whitespace().all(|tok| hay.contains(tok))
    }
}

fn rows_for_view(category: Category, search_query: &str) -> Vec<SettingRowId> {
    if !search_query.trim().is_empty() {
        const ALL_ROWS: [SettingRowId; 12] = [
            SettingRowId::Hwdec,
            SettingRowId::MaxQuality,
            SettingRowId::SkipIntro,
            SettingRowId::SkipOutro,
            SettingRowId::AutoplayNext,
            SettingRowId::VolumeBoost,
            SettingRowId::SubLang,
            SettingRowId::AudioLang,
            SettingRowId::SubAssStyle,
            SettingRowId::LowRamMode,
            SettingRowId::PosterCache,
            SettingRowId::LibraryBackup,
        ];
        return ALL_ROWS
            .iter()
            .copied()
            .filter(|r| r.matches_query(search_query))
            .collect();
    }
    match category {
        Category::Playback => vec![
            SettingRowId::Hwdec,
            SettingRowId::MaxQuality,
            SettingRowId::SkipIntro,
            SettingRowId::SkipOutro,
            SettingRowId::AutoplayNext,
            SettingRowId::VolumeBoost,
        ],
        Category::SubtitlesAudio => vec![
            SettingRowId::SubLang,
            SettingRowId::AudioLang,
            SettingRowId::SubAssStyle,
        ],
        Category::Performance => vec![SettingRowId::LowRamMode, SettingRowId::Hwdec],
        Category::StorageBackup => vec![SettingRowId::PosterCache, SettingRowId::LibraryBackup],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DropdownKind {
    Hwdec,
    AudioLang,
}

#[derive(Debug, Clone, PartialEq)]
enum Hit {
    HeaderDrag,
    SearchBox,
    ClearSearch,
    NavCategory(Category),
    CloseBtn,
    ResetDefaults,
    CancelBtn,
    SaveBtn,
    ToggleAutoplay,
    ToggleVolumeBoost,
    ToggleLowRam,
    SetQuality(i64),
    SetSkipIntro(i64),
    SetSkipOutro(i64),
    SetSubLang(&'static str),
    SetSubAss(&'static str),
    OpenDropdown(DropdownKind, D2D_RECT_F),
    SelectDropdown(DropdownKind, &'static str),
    ClearCache,
    ExportLibrary,
    ImportLibrary,
}

struct HitBox {
    rect: D2D_RECT_F,
    hit: Hit,
}

// ---------------------------------------------------------------------------
// Text formats for crisp alignment
// ---------------------------------------------------------------------------

struct TextFormats {
    title: IDWriteTextFormat,
    nav: IDWriteTextFormat,
    label: IDWriteTextFormat,
    desc: IDWriteTextFormat,
    control: IDWriteTextFormat,
    control_center: IDWriteTextFormat,
    btn: IDWriteTextFormat,
    small: IDWriteTextFormat,
}

impl TextFormats {
    fn new(d2d: &D2DResources) -> windows::core::Result<Self> {
        let make = |size: f32, weight, center: bool| -> windows::core::Result<IDWriteTextFormat> {
            unsafe {
                let fmt = d2d.write.CreateTextFormat(
                    w!("Plus Jakarta Sans"),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("en-us"),
                )?;
                let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = fmt.SetTextAlignment(if center {
                    DWRITE_TEXT_ALIGNMENT_CENTER
                } else {
                    DWRITE_TEXT_ALIGNMENT_LEADING
                });
                let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                Ok(fmt)
            }
        };
        Ok(Self {
            title: make(15.5, DWRITE_FONT_WEIGHT_BOLD, false)?,
            nav: make(12.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?,
            label: make(13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?,
            desc: make(11.5, DWRITE_FONT_WEIGHT_NORMAL, false)?,
            control: make(12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?,
            control_center: make(11.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, true)?,
            btn: make(12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, true)?,
            small: make(10.5, DWRITE_FONT_WEIGHT_NORMAL, false)?,
        })
    }
}

// ---------------------------------------------------------------------------
// Dialog state
// ---------------------------------------------------------------------------

struct OpenDropdown {
    kind: DropdownKind,
    anchor: D2D_RECT_F,
}

struct ModernSettingsState<'a> {
    hwnd: HWND,
    d2d: D2DResources,
    formats: TextFormats,
    store: &'a Store,
    on_clear_cache: &'a mut dyn FnMut() -> (usize, u64),
    cache_stats: (usize, u64),

    draft: AppSettings,
    category: Category,
    search_query: String,
    search_focused: bool,
    scroll_y: f32,
    max_scroll_y: f32,
    open_dropdown: Option<OpenDropdown>,
    status_msg: Option<(String, bool)>, // (text, is_error)

    hovered: Option<Hit>,
    hits: Vec<HitBox>,
    mouse_tracked: bool,

    done: bool,
    result: Option<AppSettings>,
}

impl<'a> ModernSettingsState<'a> {
    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn save_draft(&self) -> AppSettings {
        let sub_enabled = !self.draft.sub_lang.eq_ignore_ascii_case("off");
        self.store.update_setting("hwdec", &json!(self.draft.hwdec));
        self.store
            .update_setting("max_quality", &json!(self.draft.max_quality));
        self.store
            .update_setting("skip_intro_secs", &json!(self.draft.skip_intro_secs));
        self.store
            .update_setting("skip_outro_secs", &json!(self.draft.skip_outro_secs));
        self.store
            .update_setting("sub_lang", &json!(self.draft.sub_lang));
        self.store
            .update_setting("sub_enabled", &json!(sub_enabled));
        self.store
            .update_setting("audio_lang", &json!(self.draft.audio_lang));
        self.store
            .update_setting("sub_ass_override", &json!(self.draft.sub_ass_override));
        self.store
            .update_setting("low_ram_mode", &json!(self.draft.low_ram_mode));
        self.store
            .update_setting("volume_boost", &json!(self.draft.volume_boost));
        self.store
            .update_setting("autoplay_next", &json!(self.draft.autoplay_next))
    }

    fn hit_test(&self, x: f32, y: f32) -> Option<Hit> {
        for hb in self.hits.iter().rev() {
            let r = hb.rect;
            if x >= r.left && x <= r.right && y >= r.top && y <= r.bottom {
                return Some(hb.hit.clone());
            }
        }
        None
    }

    fn is_hovered(&self, target: &Hit) -> bool {
        self.hovered.as_ref() == Some(target)
    }

    fn handle_click(&mut self, x: f32, y: f32) {
        let hit = self.hit_test(x, y);

        // Clicking outside an open dropdown closes it first.
        if self.open_dropdown.is_some() {
            if let Some(Hit::SelectDropdown(kind, val)) = hit {
                match kind {
                    DropdownKind::Hwdec => self.draft.hwdec = val.to_string(),
                    DropdownKind::AudioLang => self.draft.audio_lang = val.to_string(),
                }
                self.open_dropdown = None;
                self.invalidate();
                return;
            }
            self.open_dropdown = None;
            if matches!(hit, Some(Hit::OpenDropdown(_, _))) {
                self.invalidate();
                return;
            }
        }

        let Some(hit) = hit else {
            self.search_focused = false;
            self.invalidate();
            return;
        };

        self.search_focused = matches!(hit, Hit::SearchBox);

        match hit {
            Hit::HeaderDrag => unsafe {
                let _ = ReleaseCapture();
                let _ = SendMessageW(
                    self.hwnd,
                    WM_NCLBUTTONDOWN,
                    Some(WPARAM(HTCAPTION as usize)),
                    Some(LPARAM(0)),
                );
            },
            Hit::SearchBox => {}
            Hit::ClearSearch => {
                self.search_query.clear();
                self.scroll_y = 0.0;
                self.search_focused = true;
            }
            Hit::NavCategory(cat) => {
                self.category = cat;
                self.search_query.clear();
                self.scroll_y = 0.0;
            }
            Hit::CloseBtn | Hit::CancelBtn => {
                self.result = None;
                self.done = true;
            }
            Hit::ResetDefaults => {
                let keep_w = self.draft.window_width;
                let keep_h = self.draft.window_height;
                let keep_max = self.draft.window_maximized;
                self.draft = AppSettings::default();
                self.draft.window_width = keep_w;
                self.draft.window_height = keep_h;
                self.draft.window_maximized = keep_max;
                self.status_msg = Some(("Reset to defaults (click Save)".into(), false));
            }
            Hit::SaveBtn => {
                self.result = Some(self.save_draft());
                self.done = true;
            }
            Hit::ToggleAutoplay => {
                self.draft.autoplay_next = !self.draft.autoplay_next;
            }
            Hit::ToggleVolumeBoost => {
                self.draft.volume_boost = !self.draft.volume_boost;
            }
            Hit::ToggleLowRam => {
                self.draft.low_ram_mode = !self.draft.low_ram_mode;
            }
            Hit::SetQuality(q) => {
                self.draft.max_quality = q;
            }
            Hit::SetSkipIntro(s) => {
                self.draft.skip_intro_secs = s;
            }
            Hit::SetSkipOutro(s) => {
                self.draft.skip_outro_secs = s;
            }
            Hit::SetSubLang(lang) => {
                self.draft.sub_lang = lang.to_string();
                self.draft.sub_enabled = lang != "off";
            }
            Hit::SetSubAss(style) => {
                self.draft.sub_ass_override = style.to_string();
            }
            Hit::OpenDropdown(kind, anchor) => {
                self.open_dropdown = Some(OpenDropdown { kind, anchor });
            }
            Hit::SelectDropdown(_, _) => {}
            Hit::ClearCache => {
                self.cache_stats = (self.on_clear_cache)();
                self.status_msg = Some(("Poster cache cleared".into(), false));
            }
            Hit::ExportLibrary => {
                if let Some(path) = pick_save_json_file(self.hwnd, "idlix-library-backup.json") {
                    match self.store.export_library_bundle(&path) {
                        Ok(summary) => {
                            let c = &summary.counts;
                            self.status_msg = Some((
                                format!(
                                    "Exported {} watchlist, {} bookmarks, {} history",
                                    c.wishlist, c.bookmarks, c.history
                                ),
                                false,
                            ));
                        }
                        Err(e) => {
                            self.status_msg = Some((format!("Export failed: {e}"), true));
                        }
                    }
                }
            }
            Hit::ImportLibrary => {
                if let Some(path) = pick_open_json_file(self.hwnd) {
                    match self.store.import_library_bundle(&path) {
                        Ok(c) => {
                            self.draft = self.store.load_settings();
                            self.status_msg = Some((
                                format!(
                                    "Imported +{} watchlist, +{} bookmarks, +{} history",
                                    c.wishlist, c.bookmarks, c.history
                                ),
                                false,
                            ));
                        }
                        Err(e) => {
                            self.status_msg = Some((format!("Import failed: {e}"), true));
                        }
                    }
                }
            }
        }
        self.invalidate();
    }

    fn handle_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        if !self.search_focused {
            self.search_focused = true;
        }
        if self.search_query.chars().count() < 48 {
            self.search_query.push(ch);
            self.scroll_y = 0.0;
            self.open_dropdown = None;
            self.invalidate();
        }
    }

    fn handle_keydown(&mut self, vk: u16) {
        let ctrl = unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 };
        match vk {
            x if x == VK_ESCAPE.0 => {
                if self.open_dropdown.is_some() {
                    self.open_dropdown = None;
                    self.invalidate();
                } else if !self.search_query.is_empty() {
                    self.search_query.clear();
                    self.scroll_y = 0.0;
                    self.invalidate();
                } else {
                    self.result = None;
                    self.done = true;
                }
            }
            x if x == VK_RETURN.0 => {
                if !self.search_focused && self.open_dropdown.is_none() {
                    self.result = Some(self.save_draft());
                    self.done = true;
                }
            }
            x if x == VK_BACK.0 => {
                if !self.search_query.is_empty() {
                    if ctrl {
                        self.search_query.clear();
                    } else {
                        self.search_query.pop();
                    }
                    self.scroll_y = 0.0;
                    self.invalidate();
                }
            }
            0x46 if ctrl => {
                self.search_focused = true;
                self.invalidate();
            }
            _ => {}
        }
    }

    fn paint(&mut self) {
        if self.d2d.ensure_target(self.hwnd).is_err() {
            return;
        }
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        let w = (rc.right - rc.left).max(1) as f32;
        let h = (rc.bottom - rc.top).max(1) as f32;
        self.hits.clear();

        let Some(target) = self.d2d.target.clone() else {
            return;
        };

        unsafe {
            target.BeginDraw();
            target.Clear(Some(&C_BG_MAIN));
        }

        // --- 1. Left Sidebar ------------------------------------------------
        self.d2d.fill_rounded_rect(
            rrect(0.0, 0.0, SIDEBAR_W, h, 0.0),
            C_BG_SIDE,
        );
        self.d2d
            .draw_line(SIDEBAR_W, 0.0, SIDEBAR_W, h, C_BORDER, 1.0);

        // Search input box
        let search_r = rect(14.0, 14.0, SIDEBAR_W - 14.0, 46.0);
        let search_border = if self.search_focused {
            ACCENT
        } else if self.is_hovered(&Hit::SearchBox) {
            C_BORDER_STRONG
        } else {
            C_BORDER
        };
        self.d2d
            .fill_rounded_rect(rrect_from(search_r, 8.0), C_SURFACE);
        self.d2d.stroke_rounded_rect(
            rrect_from(search_r, 8.0),
            search_border,
            if self.search_focused { 1.4 } else { 1.0 },
        );
        self.hits.push(HitBox {
            rect: search_r,
            hit: Hit::SearchBox,
        });

        let search_text_r = rect(
            search_r.left + 10.0,
            search_r.top,
            search_r.right - if self.search_query.is_empty() { 10.0 } else { 28.0 },
            search_r.bottom,
        );
        if self.search_query.is_empty() {
            self.d2d.draw_text_clipped(
                "⌕  Search settings...",
                &self.formats.desc,
                search_text_r,
                TEXT_MUTED,
            );
        } else {
            let display = if self.search_focused {
                format!("{}|", self.search_query)
            } else {
                self.search_query.clone()
            };
            self.d2d.draw_text_clipped(
                &display,
                &self.formats.control,
                search_text_r,
                TEXT_PRIMARY,
            );
            let clear_r = rect(
                search_r.right - 24.0,
                search_r.top + 6.0,
                search_r.right - 4.0,
                search_r.bottom - 6.0,
            );
            self.d2d.draw_text_clipped(
                "×",
                &self.formats.btn,
                clear_r,
                if self.is_hovered(&Hit::ClearSearch) {
                    TEXT_PRIMARY
                } else {
                    TEXT_MUTED
                },
            );
            self.hits.push(HitBox {
                rect: clear_r,
                hit: Hit::ClearSearch,
            });
        }

        // Sidebar navigation items
        let nav_items = [
            (Category::Playback, false),
            (Category::SubtitlesAudio, false),
            (Category::Performance, false),
            (Category::StorageBackup, true),
        ];
        let mut ny = 60.0;
        let searching = !self.search_query.trim().is_empty();
        for (cat, sep_before) in nav_items {
            if sep_before {
                self.d2d
                    .draw_line(18.0, ny + 4.0, SIDEBAR_W - 18.0, ny + 4.0, C_BORDER_SUBTLE, 1.0);
                ny += 12.0;
            }
            let nr = rect(12.0, ny, SIDEBAR_W - 12.0, ny + 34.0);
            let active = !searching && self.category == cat;
            let hit = Hit::NavCategory(cat);
            if active {
                self.d2d
                    .fill_rounded_rect(rrect_from(nr, 8.0), C_ACCENT_SOFT);
                self.d2d.fill_rounded_rect(
                    rrect(nr.left, nr.top + 6.0, nr.left + 3.0, nr.bottom - 6.0, 1.5),
                    ACCENT,
                );
            } else if self.is_hovered(&hit) {
                self.d2d
                    .fill_rounded_rect(rrect_from(nr, 8.0), rgba(0xff, 0xff, 0xff, 0.05));
            }
            self.d2d.draw_text_clipped(
                cat.nav_label(),
                &self.formats.nav,
                rect(nr.left + 12.0, nr.top, nr.right - 8.0, nr.bottom),
                if active { TEXT_PRIMARY } else { TEXT_SECONDARY },
            );
            self.hits.push(HitBox { rect: nr, hit });
            ny += 38.0;
        }

        // Sidebar bottom version label
        self.d2d.draw_text_clipped(
            &format!("IDLIX Desktop v{}", env!("CARGO_PKG_VERSION")),
            &self.formats.small,
            rect(18.0, h - 32.0, SIDEBAR_W - 14.0, h - 12.0),
            TEXT_MUTED,
        );

        // --- 2. Right Header (draggable) ------------------------------------
        let header_r = rect(SIDEBAR_W, 0.0, w, HEADER_H);
        self.d2d
            .draw_line(SIDEBAR_W, HEADER_H, w, HEADER_H, C_BORDER_SUBTLE, 1.0);
        self.hits.push(HitBox {
            rect: header_r,
            hit: Hit::HeaderDrag,
        });

        let heading_text = if searching {
            format!("Search: \"{}\"", self.search_query.trim())
        } else {
            self.category.title().to_string()
        };
        self.d2d.draw_text_clipped(
            &heading_text,
            &self.formats.title,
            rect(SIDEBAR_W + 22.0, 0.0, w - 56.0, HEADER_H),
            TEXT_PRIMARY,
        );

        // Close button
        let close_r = rect(w - 42.0, 12.0, w - 14.0, 40.0);
        let close_hover = self.is_hovered(&Hit::CloseBtn);
        self.d2d.fill_rounded_rect(
            rrect_from(close_r, 7.0),
            if close_hover {
                C_SURFACE_HOVER
            } else {
                rgba(0xff, 0xff, 0xff, 0.05)
            },
        );
        self.d2d.draw_text_clipped(
            "×",
            &self.formats.btn,
            close_r,
            if close_hover { TEXT_PRIMARY } else { TEXT_SECONDARY },
        );
        self.hits.push(HitBox {
            rect: close_r,
            hit: Hit::CloseBtn,
        });

        // --- 3. Right Content Area (clipped & scrollable) -------------------
        let body_clip = rect(SIDEBAR_W + 1.0, HEADER_H + 1.0, w, h - FOOTER_H);
        unsafe {
            target.PushAxisAlignedClip(&body_clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }

        let rows = rows_for_view(self.category, &self.search_query);
        let content_x = SIDEBAR_W + 22.0;
        let content_r = w - 22.0;
        let mut cy = HEADER_H + 14.0 - self.scroll_y;
        let start_y = cy;

        if rows.is_empty() {
            self.d2d.draw_text_clipped(
                "No settings match your search.",
                &self.formats.desc,
                rect(content_x, cy + 20.0, content_r, cy + 48.0),
                TEXT_MUTED,
            );
        } else {
            let count = rows.len();
            for (idx, row_id) in rows.into_iter().enumerate() {
                let row_h = self.draw_setting_row(row_id, content_x, cy, content_r - content_x);
                cy += row_h;
                if idx + 1 < count {
                    self.d2d
                        .draw_line(content_x, cy, content_r, cy, C_BORDER_SUBTLE, 1.0);
                    cy += 1.0;
                }
            }
        }

        let total_content_h = (cy - start_y) + 28.0;
        let visible_h = (h - FOOTER_H - HEADER_H).max(1.0);
        self.max_scroll_y = (total_content_h - visible_h).max(0.0);
        if self.scroll_y > self.max_scroll_y {
            self.scroll_y = self.max_scroll_y;
        }

        unsafe {
            target.PopAxisAlignedClip();
        }

        // --- 4. Right Sticky Footer -----------------------------------------
        let foot_y = h - FOOTER_H;
        self.d2d
            .fill_rounded_rect(rrect(SIDEBAR_W + 1.0, foot_y, w, h, 0.0), C_BG_FOOT);
        self.d2d
            .draw_line(SIDEBAR_W, foot_y, w, foot_y, C_BORDER_SUBTLE, 1.0);

        // Reset Defaults button (left)
        let reset_r = rect(SIDEBAR_W + 20.0, foot_y + 13.0, SIDEBAR_W + 134.0, foot_y + 43.0);
        self.draw_button(reset_r, "Reset Defaults", false, Hit::ResetDefaults);

        // Inline status feedback pill (middle)
        if let Some((msg, is_err)) = &self.status_msg {
            let status_r = rect(reset_r.right + 10.0, foot_y + 14.0, w - 216.0, foot_y + 42.0);
            if status_r.right > status_r.left + 40.0 {
                self.d2d.draw_text_clipped(
                    msg,
                    &self.formats.small,
                    status_r,
                    if *is_err { ACCENT_HOVER } else { GREEN },
                );
            }
        }

        // Cancel & Save Changes (right)
        let save_r = rect(w - 124.0, foot_y + 13.0, w - 20.0, foot_y + 43.0);
        let cancel_r = rect(save_r.left - 84.0, foot_y + 13.0, save_r.left - 10.0, foot_y + 43.0);
        self.draw_button(cancel_r, "Cancel", false, Hit::CancelBtn);
        self.draw_button(save_r, "Save Changes", true, Hit::SaveBtn);

        // --- 5. Open Dropdown Popup Overlay (drawn last, on top of everything)
        if let Some(dd) = self.open_dropdown.as_ref().map(|d| (d.kind, d.anchor)) {
            self.draw_dropdown_popup(dd.0, dd.1, h);
        }

        // Outer subtle window border
        self.d2d.stroke_rounded_rect(
            rrect(0.5, 0.5, w - 0.5, h - 0.5, 8.0),
            C_BORDER,
            1.0,
        );

        let end = unsafe { target.EndDraw(None, None) };
        if end.is_err() {
            self.d2d.discard_target();
        }
    }

    fn draw_setting_row(&mut self, id: SettingRowId, x: f32, y: f32, width: f32) -> f32 {
        match id {
            SettingRowId::Hwdec => {
                let row_h = 60.0;
                self.draw_row_text(
                    x,
                    y,
                    width - 178.0,
                    row_h,
                    "Hardware Decoding",
                    "GPU video acceleration mode for mpv playback",
                );
                let label = find_str_label(&HWDEC_OPTIONS, &self.draft.hwdec);
                let pill_r = rect(x + width - 166.0, y + 14.0, x + width, y + 46.0);
                self.draw_dropdown_trigger(pill_r, label, DropdownKind::Hwdec);
                row_h
            }
            SettingRowId::MaxQuality => {
                let row_h = 62.0;
                self.draw_row_text(
                    x,
                    y,
                    width - 252.0,
                    row_h,
                    "Max Stream Quality",
                    "Cap resolution to save bandwidth or CPU",
                );
                let seg_r = rect(x + width - 242.0, y + 15.0, x + width, y + 47.0);
                self.draw_segmented_i64(seg_r, &QUALITY_OPTIONS, self.draft.max_quality, Hit::SetQuality);
                row_h
            }
            SettingRowId::SkipIntro => {
                let row_h = 62.0;
                self.draw_row_text(
                    x,
                    y,
                    width - 216.0,
                    row_h,
                    "Skip Intro Length",
                    "Jump length when no intro chapter exists",
                );
                let seg_r = rect(x + width - 206.0, y + 15.0, x + width, y + 47.0);
                self.draw_segmented_i64(
                    seg_r,
                    &SKIP_INTRO_OPTIONS,
                    self.draft.skip_intro_secs,
                    Hit::SetSkipIntro,
                );
                row_h
            }
            SettingRowId::SkipOutro => {
                let row_h = 62.0;
                self.draw_row_text(
                    x,
                    y,
                    width - 224.0,
                    row_h,
                    "Skip Outro Window",
                    "Show Skip Outro near the end of an episode",
                );
                let seg_r = rect(x + width - 214.0, y + 15.0, x + width, y + 47.0);
                self.draw_segmented_i64(
                    seg_r,
                    &SKIP_OUTRO_OPTIONS,
                    self.draft.skip_outro_secs,
                    Hit::SetSkipOutro,
                );
                row_h
            }
            SettingRowId::AutoplayNext => {
                let row_h = 58.0;
                self.draw_row_text(
                    x,
                    y,
                    width - 58.0,
                    row_h,
                    "Autoplay Next Episode",
                    "Automatically start the next episode when one finishes",
                );
                self.draw_toggle(x + width - 42.0, y + 18.0, self.draft.autoplay_next, Hit::ToggleAutoplay);
                row_h
            }
            SettingRowId::VolumeBoost => {
                let row_h = 58.0;
                self.draw_row_text(
                    x,
                    y,
                    width - 58.0,
                    row_h,
                    "Volume Boost (+6 dB)",
                    "Boost quieter movies and streams above normal loudness",
                );
                self.draw_toggle(x + width - 42.0, y + 18.0, self.draft.volume_boost, Hit::ToggleVolumeBoost);
                row_h
            }
            SettingRowId::SubLang => {
                let row_h = 62.0;
                self.draw_row_text(
                    x,
                    y,
                    width - 224.0,
                    row_h,
                    "Preferred Subtitle Language",
                    "Auto-select this subtitle track when available",
                );
                let active_sub = if !self.draft.sub_enabled || self.draft.sub_lang.eq_ignore_ascii_case("off") {
                    "off".to_string()
                } else {
                    self.draft.sub_lang.clone()
                };
                let seg_r = rect(x + width - 214.0, y + 15.0, x + width, y + 47.0);
                self.draw_segmented_str(seg_r, &SUB_LANG_OPTIONS, &active_sub, Hit::SetSubLang);
                row_h
            }
            SettingRowId::AudioLang => {
                let row_h = 60.0;
                self.draw_row_text(
                    x,
                    y,
                    width - 178.0,
                    row_h,
                    "Preferred Audio Language",
                    "Default soundtrack for multi-audio releases",
                );
                let label = find_str_label(&AUDIO_LANG_OPTIONS, &self.draft.audio_lang);
                let pill_r = rect(x + width - 166.0, y + 14.0, x + width, y + 46.0);
                self.draw_dropdown_trigger(pill_r, label, DropdownKind::AudioLang);
                row_h
            }
            SettingRowId::SubAssStyle => {
                let row_h = 62.0;
                self.draw_row_text(
                    x,
                    y,
                    width - 216.0,
                    row_h,
                    "Subtitle Styling (ASS)",
                    "Control how embedded ASS subtitle styles render",
                );
                let current_ass = self.draft.sub_ass_override.clone();
                let seg_r = rect(x + width - 206.0, y + 15.0, x + width, y + 47.0);
                self.draw_segmented_str(
                    seg_r,
                    &SUB_ASS_OPTIONS,
                    &current_ass,
                    Hit::SetSubAss,
                );
                row_h
            }
            SettingRowId::LowRamMode => {
                let row_h = 60.0;
                self.draw_row_text(
                    x,
                    y,
                    width - 58.0,
                    row_h,
                    "Low RAM Mode",
                    "Smaller demuxer cache and 2 decode threads to reduce memory",
                );
                self.draw_toggle(x + width - 42.0, y + 19.0, self.draft.low_ram_mode, Hit::ToggleLowRam);
                row_h
            }
            SettingRowId::PosterCache => {
                let row_h = 92.0;
                let mb = self.cache_stats.1 as f64 / 1_048_576.0;
                let stats_text = format!(
                    "{} cached {} · {:.1} MB on disk",
                    self.cache_stats.0,
                    if self.cache_stats.0 == 1 { "item" } else { "items" },
                    mb
                );
                self.draw_row_text(x, y, width - 124.0, 56.0, "Poster Cache", &stats_text);
                let clear_r = rect(x + width - 110.0, y + 14.0, x + width, y + 44.0);
                self.draw_button(clear_r, "Clear Cache", false, Hit::ClearCache);

                // Subtle usage progress bar (relative to 64 MB soft cap)
                let bar_r = rect(x, y + 64.0, x + width, y + 71.0);
                self.d2d
                    .fill_rounded_rect(rrect_from(bar_r, 3.5), rgba(0xff, 0xff, 0xff, 0.08));
                let ratio = (mb / 64.0).clamp(0.0, 1.0) as f32;
                if ratio > 0.01 {
                    let fill_w = (width * ratio).max(8.0);
                    self.d2d.fill_rounded_rect(
                        rrect(bar_r.left, bar_r.top, bar_r.left + fill_w, bar_r.bottom, 3.5),
                        ACCENT,
                    );
                }
                row_h
            }
            SettingRowId::LibraryBackup => {
                let row_h = 98.0;
                self.draw_row_text(
                    x,
                    y,
                    width,
                    54.0,
                    "Guest Library Backup",
                    "Back up or restore watchlist, bookmarks, scenes, and watch history",
                );
                let btn_w = ((width - 10.0) * 0.5).min(210.0);
                let exp_r = rect(x, y + 56.0, x + btn_w, y + 86.0);
                let imp_r = rect(exp_r.right + 10.0, y + 56.0, exp_r.right + 10.0 + btn_w, y + 86.0);
                self.draw_button(exp_r, "Export Library (.json)", false, Hit::ExportLibrary);
                self.draw_button(imp_r, "Import Library (.json)", false, Hit::ImportLibrary);
                row_h
            }
        }
    }

    fn draw_row_text(&self, x: f32, y: f32, w: f32, h: f32, title: &str, desc: &str) {
        let mid = y + h * 0.5;
        self.d2d.draw_text_clipped(
            title,
            &self.formats.label,
            rect(x, mid - 20.0, x + w, mid),
            TEXT_PRIMARY,
        );
        self.d2d.draw_text_clipped(
            desc,
            &self.formats.desc,
            rect(x, mid, x + w, mid + 19.0),
            TEXT_MUTED,
        );
    }

    fn draw_toggle(&mut self, x: f32, y: f32, on: bool, hit: Hit) {
        let r = rect(x, y, x + 42.0, y + 23.0);
        let hovered = self.is_hovered(&hit);
        let bg = if on {
            if hovered { ACCENT_HOVER } else { ACCENT }
        } else if hovered {
            C_SURFACE_HOVER
        } else {
            C_TOGGLE_OFF
        };
        self.d2d.fill_rounded_rect(rrect_from(r, 11.5), bg);
        if !on {
            self.d2d
                .stroke_rounded_rect(rrect_from(r, 11.5), C_BORDER, 1.0);
        }
        let knob_cx = if on { r.right - 11.5 } else { r.left + 11.5 };
        let knob_cy = (r.top + r.bottom) * 0.5;
        let knob_r = 7.5;
        self.d2d.fill_rounded_rect(
            rrect(
                knob_cx - knob_r,
                knob_cy - knob_r,
                knob_cx + knob_r,
                knob_cy + knob_r,
                knob_r,
            ),
            if on { TEXT_PRIMARY } else { TEXT_SECONDARY },
        );
        self.hits.push(HitBox { rect: r, hit });
    }

    fn draw_segmented_i64(
        &mut self,
        r: D2D_RECT_F,
        options: &[(i64, &str)],
        current: i64,
        make_hit: fn(i64) -> Hit,
    ) {
        self.d2d.fill_rounded_rect(rrect_from(r, 8.0), C_SEG_TRACK);
        self.d2d
            .stroke_rounded_rect(rrect_from(r, 8.0), C_BORDER, 1.0);
        let n = options.len().max(1) as f32;
        let pad = 3.0;
        let seg_w = (r.right - r.left - pad * 2.0) / n;
        for (i, (val, lbl)) in options.iter().enumerate() {
            let sr = rect(
                r.left + pad + i as f32 * seg_w,
                r.top + pad,
                r.left + pad + (i + 1) as f32 * seg_w,
                r.bottom - pad,
            );
            let active = *val == current;
            let hit = make_hit(*val);
            if active {
                self.d2d.fill_rounded_rect(rrect_from(sr, 6.0), ACCENT);
            } else if self.is_hovered(&hit) {
                self.d2d.fill_rounded_rect(rrect_from(sr, 6.0), C_SEG_ACTIVE);
            }
            self.d2d.draw_text_clipped(
                lbl,
                &self.formats.control_center,
                sr,
                if active { TEXT_PRIMARY } else { TEXT_SECONDARY },
            );
            self.hits.push(HitBox { rect: sr, hit });
        }
    }

    fn draw_segmented_str(
        &mut self,
        r: D2D_RECT_F,
        options: &[(&'static str, &str)],
        current: &str,
        make_hit: fn(&'static str) -> Hit,
    ) {
        self.d2d.fill_rounded_rect(rrect_from(r, 8.0), C_SEG_TRACK);
        self.d2d
            .stroke_rounded_rect(rrect_from(r, 8.0), C_BORDER, 1.0);
        let n = options.len().max(1) as f32;
        let pad = 3.0;
        let seg_w = (r.right - r.left - pad * 2.0) / n;
        for (i, (val, lbl)) in options.iter().enumerate() {
            let sr = rect(
                r.left + pad + i as f32 * seg_w,
                r.top + pad,
                r.left + pad + (i + 1) as f32 * seg_w,
                r.bottom - pad,
            );
            let active = val.eq_ignore_ascii_case(current.trim());
            let hit = make_hit(*val);
            if active {
                self.d2d.fill_rounded_rect(rrect_from(sr, 6.0), ACCENT);
            } else if self.is_hovered(&hit) {
                self.d2d.fill_rounded_rect(rrect_from(sr, 6.0), C_SEG_ACTIVE);
            }
            self.d2d.draw_text_clipped(
                lbl,
                &self.formats.control_center,
                sr,
                if active { TEXT_PRIMARY } else { TEXT_SECONDARY },
            );
            self.hits.push(HitBox { rect: sr, hit });
        }
    }

    fn draw_dropdown_trigger(&mut self, r: D2D_RECT_F, label: &str, kind: DropdownKind) {
        let hit = Hit::OpenDropdown(kind, r);
        let open = self.open_dropdown.as_ref().map(|d| d.kind) == Some(kind);
        let hovered = self.is_hovered(&hit);
        self.d2d.fill_rounded_rect(
            rrect_from(r, 8.0),
            if hovered || open { C_SURFACE_HOVER } else { C_SURFACE },
        );
        self.d2d.stroke_rounded_rect(
            rrect_from(r, 8.0),
            if open { ACCENT } else if hovered { C_BORDER_STRONG } else { C_BORDER },
            1.0,
        );
        self.d2d.draw_text_clipped(
            label,
            &self.formats.control,
            rect(r.left + 11.0, r.top, r.right - 26.0, r.bottom),
            TEXT_PRIMARY,
        );
        self.d2d.draw_text_clipped(
            if open { "▴" } else { "▾" },
            &self.formats.control_center,
            rect(r.right - 24.0, r.top, r.right - 6.0, r.bottom),
            TEXT_MUTED,
        );
        self.hits.push(HitBox { rect: r, hit });
    }

    fn draw_dropdown_popup(&mut self, kind: DropdownKind, anchor: D2D_RECT_F, win_h: f32) {
        let (options, current): (&[(&'static str, &str)], &str) = match kind {
            DropdownKind::Hwdec => (&HWDEC_OPTIONS, &self.draft.hwdec),
            DropdownKind::AudioLang => (&AUDIO_LANG_OPTIONS, &self.draft.audio_lang),
        };
        let item_h = 30.0;
        let pad = 5.0;
        let pop_h = options.len() as f32 * item_h + pad * 2.0;
        let mut top = anchor.bottom + 4.0;
        if top + pop_h > win_h - 12.0 {
            top = (anchor.top - pop_h - 4.0).max(12.0);
        }
        let pop_r = rect(anchor.left, top, anchor.right, top + pop_h);
        self.d2d.fill_rounded_rect(rrect_from(pop_r, 9.0), C_POPUP_BG);
        self.d2d
            .stroke_rounded_rect(rrect_from(pop_r, 9.0), C_BORDER_STRONG, 1.0);

        for (i, (key, label)) in options.iter().enumerate() {
            let ir = rect(
                pop_r.left + pad,
                pop_r.top + pad + i as f32 * item_h,
                pop_r.right - pad,
                pop_r.top + pad + (i + 1) as f32 * item_h,
            );
            let hit = Hit::SelectDropdown(kind, *key);
            let selected = key.eq_ignore_ascii_case(current.trim());
            if selected {
                self.d2d.fill_rounded_rect(rrect_from(ir, 6.0), C_ACCENT_SOFT);
            } else if self.is_hovered(&hit) {
                self.d2d
                    .fill_rounded_rect(rrect_from(ir, 6.0), rgba(0xff, 0xff, 0xff, 0.08));
            }
            self.d2d.draw_text_clipped(
                label,
                &self.formats.control,
                rect(ir.left + 10.0, ir.top, ir.right - 22.0, ir.bottom),
                if selected { TEXT_PRIMARY } else { TEXT_SECONDARY },
            );
            if selected {
                self.d2d.draw_text_clipped(
                    "✓",
                    &self.formats.control_center,
                    rect(ir.right - 22.0, ir.top, ir.right - 4.0, ir.bottom),
                    ACCENT_HOVER,
                );
            }
            self.hits.push(HitBox { rect: ir, hit });
        }
    }

    fn draw_button(&mut self, r: D2D_RECT_F, label: &str, primary: bool, hit: Hit) {
        let hovered = self.is_hovered(&hit);
        let (bg, border, fg) = if primary {
            (
                if hovered { ACCENT_HOVER } else { ACCENT },
                if hovered { ACCENT_HOVER } else { ACCENT },
                TEXT_PRIMARY,
            )
        } else {
            (
                if hovered { C_SURFACE_HOVER } else { C_SURFACE },
                if hovered { C_BORDER_STRONG } else { C_BORDER },
                if hovered { TEXT_PRIMARY } else { TEXT_SECONDARY },
            )
        };
        self.d2d.fill_rounded_rect(rrect_from(r, 7.0), bg);
        self.d2d.stroke_rounded_rect(rrect_from(r, 7.0), border, 1.0);
        self.d2d
            .draw_text_clipped(label, &self.formats.btn, r, fg);
        self.hits.push(HitBox { rect: r, hit });
    }
}

// ---------------------------------------------------------------------------
// Geometry & option helpers
// ---------------------------------------------------------------------------

fn find_str_label<'a>(options: &'a [(&str, &str)], key: &str) -> &'a str {
    options
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key.trim()))
        .map(|(_, l)| *l)
        .unwrap_or(options[0].1)
}

fn rect(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    }
}

fn rrect(left: f32, top: f32, right: f32, bottom: f32, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: rect(left, top, right, bottom),
        radiusX: radius,
        radiusY: radius,
    }
}

fn rrect_from(r: D2D_RECT_F, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: r,
        radiusX: radius,
        radiusY: radius,
    }
}

fn apply_rounded_corners(hwnd: HWND) {
    unsafe {
        let pref = 2u32; // DWMWCP_ROUND
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const _ as _,
            4,
        );
        // Dark crisp border on Windows 11
        let border_color: u32 = 0x002C_2727; // COLORREF BGR for #27272C
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(34), // DWMWA_BORDER_COLOR
            &border_color as *const _ as _,
            4,
        );
    }
}

fn center_over_owner(hwnd: HWND, owner: HWND, w: i32, h: i32) {
    unsafe {
        let mut x = 160;
        let mut y = 120;
        if !owner.0.is_null() {
            let mut rc = RECT::default();
            if GetWindowRect(owner, &mut rc).is_ok() {
                x = rc.left + ((rc.right - rc.left) - w) / 2;
                y = rc.top + ((rc.bottom - rc.top) - h) / 2;
            }
        }
        let _ = SetWindowPos(
            hwnd,
            None,
            x.max(0),
            y.max(0),
            w,
            h,
            SWP_NOZORDER | SWP_FRAMECHANGED,
        );
    }
}

// ---------------------------------------------------------------------------
// Win32 Window Class & Message Loop
// ---------------------------------------------------------------------------

fn ensure_settings_class() {
    static INIT: Once = Once::new();
    INIT.call_once(|| unsafe {
        let instance = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(settings_wnd_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: SETTINGS_WND_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    });
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ModernSettingsState<'_>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            st.paint();
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_SIZE => {
            let w = (lparam.0 & 0xffff) as u32;
            let h = ((lparam.0 >> 16) & 0xffff) as u32;
            let _ = st.d2d.resize(w.max(1), h.max(1));
            st.invalidate();
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if !st.mouse_tracked {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                st.mouse_tracked = true;
            }
            let x = (lparam.0 & 0xffff) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as f32;
            let next = st.hit_test(x, y);
            if next != st.hovered {
                st.hovered = next;
                st.invalidate();
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            st.mouse_tracked = false;
            if st.hovered.is_some() {
                st.hovered = None;
                st.invalidate();
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let cursor_id = match st.hovered {
                Some(Hit::SearchBox) => IDC_IBEAM,
                Some(Hit::HeaderDrag) | None => IDC_ARROW,
                Some(_) => IDC_HAND,
            };
            if let Ok(cur) = LoadCursorW(None, cursor_id) {
                let _ = SetCursor(Some(cur));
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xffff) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as f32;
            st.handle_click(x, y);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xffff) as i16 as f32;
            if st.max_scroll_y > 0.0 && st.open_dropdown.is_none() {
                st.scroll_y = (st.scroll_y - delta * 0.45).clamp(0.0, st.max_scroll_y);
                st.invalidate();
            }
            LRESULT(0)
        }
        WM_CHAR => {
            if let Some(ch) = char::from_u32(wparam.0 as u32) {
                st.handle_char(ch);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            st.handle_keydown(wparam.0 as u16);
            LRESULT(0)
        }
        WM_CLOSE => {
            st.result = None;
            st.done = true;
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Display the modern Direct2D Sidebar + Search Settings dialog.
pub fn show_settings_dialog(
    owner: HWND,
    store: &Store,
    cache_stats: (usize, u64),
    on_clear_cache: &mut dyn FnMut() -> (usize, u64),
) -> Option<AppSettings> {
    let initial = store.load_settings();
    let d2d = D2DResources::new(initial.low_ram_mode).ok()?;
    let formats = TextFormats::new(&d2d).ok()?;

    ensure_settings_class();
    let instance = unsafe { HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0) };
    let title_w: Vec<u16> = "IDLIX Settings\0".encode_utf16().collect();
    let dlg = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            SETTINGS_WND_CLASS,
            PCWSTR(title_w.as_ptr()),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            MODAL_W as i32,
            MODAL_H as i32,
            if owner.0.is_null() { None } else { Some(owner) },
            None,
            Some(instance),
            None,
        )
    };
    let Ok(dlg) = dlg else {
        return None;
    };

    enable_dark_titlebar(dlg);
    apply_rounded_corners(dlg);
    center_over_owner(dlg, owner, MODAL_W as i32, MODAL_H as i32);

    let mut state = ModernSettingsState {
        hwnd: dlg,
        d2d,
        formats,
        store,
        on_clear_cache,
        cache_stats,
        draft: initial,
        category: Category::Playback,
        search_query: String::new(),
        search_focused: false,
        scroll_y: 0.0,
        max_scroll_y: 0.0,
        open_dropdown: None,
        status_msg: None,
        hovered: None,
        hits: Vec::with_capacity(64),
        mouse_tracked: false,
        done: false,
        result: None,
    };

    let had_owner = !owner.0.is_null();
    unsafe {
        SetWindowLongPtrW(dlg, GWLP_USERDATA, &mut state as *mut _ as isize);
        if had_owner {
            let _ = EnableWindow(owner, false);
        }
        let _ = ShowWindow(dlg, SW_SHOW);
        let _ = SetFocus(Some(dlg));
        let mut msg = MSG::default();
        while !state.done {
            let ret = GetMessageW(&mut msg, None, 0, 0);
            if ret.0 == 0 {
                PostQuitMessage(msg.wParam.0 as i32);
                break;
            }
            if ret.0 < 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if had_owner {
            let _ = EnableWindow(owner, true);
            let _ = SetForegroundWindow(owner);
        }
        SetWindowLongPtrW(dlg, GWLP_USERDATA, 0);
        let _ = DestroyWindow(dlg);
    }

    state.result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_filters_across_categories() {
        let rows = rows_for_view(Category::Playback, "subtitle");
        assert!(rows.contains(&SettingRowId::SubLang));
        assert!(rows.contains(&SettingRowId::SubAssStyle));
        assert!(!rows.contains(&SettingRowId::PosterCache));
    }

    #[test]
    fn empty_search_returns_active_category_rows() {
        let perf = rows_for_view(Category::Performance, "   ");
        assert_eq!(perf, vec![SettingRowId::LowRamMode, SettingRowId::Hwdec]);

        let storage = rows_for_view(Category::StorageBackup, "");
        assert_eq!(
            storage,
            vec![SettingRowId::PosterCache, SettingRowId::LibraryBackup]
        );
    }

    #[test]
    fn find_str_label_matches_case_insensitively() {
        assert_eq!(find_str_label(&HWDEC_OPTIONS, "D3D11VA"), "D3D11VA");
        assert_eq!(
            find_str_label(&HWDEC_OPTIONS, "unknown"),
            "Auto (D3D11VA)"
        );
    }
}
