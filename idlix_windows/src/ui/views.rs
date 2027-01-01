use crate::imaging::{image_url_for, ImageKind, ImageManager};
use idlix_windows::models::{
    match_percent, short_quality, CollectionSummary, HomepageSection, MediaItem,
};
use idlix_windows::store::Store;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{IDWriteTextFormat, DWRITE_TEXT_METRICS};

use super::player::PlayerOverlayState;
use super::state::{
    collection_item_label, display_filter_label, format_mmss, format_runtime, format_section_title,
    item_meta_json, progress_meta_json, truncate_chars, year_of, AppState,
    BitmapKey, FilterMenuKind, GpuBitmapCache, HitAction, LibTab, Route, SearchFilter, Tab,
    CATALOG_PRESETS, MOOD_GENRES, PAGE_PAD_X, PLAYER_BAR_H, POPULAR_FILTERS, SORT_OPTIONS,
    TABS, TOP_BAR_H, WIN_BTN_W, WIN_CONTROLS_W,
};
use super::theme::{
    rgba, D2DResources, ACCENT, ACCENT_HOVER, BG, BORDER, FOCUS_RING, GLASS, GLASS_HOVER, GOLD,
    GREEN, HAIRLINE, SURFACE, SURFACE_ALT, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};

pub const WM_IMAGE_READY: u32 = 0x8000 + 21;

pub struct RenderCtx<'a> {
    pub d2d: &'a D2DResources,
    pub images: &'a ImageManager,
    pub gpu: &'a mut GpuBitmapCache,
    pub store: &'a Store,
    pub notify_hwnd: isize,
    pub low_ram: bool,
}

fn rect_f(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x,
        top: y,
        right: x + w.max(0.0),
        bottom: y + h.max(0.0),
    }
}

fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: rect_f(x, y, w, h),
        radiusX: r,
        radiusY: r,
    }
}

fn fill_rect(d2d: &D2DResources, r: D2D_RECT_F, color: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F) {
    d2d.fill_rounded_rect(
        D2D1_ROUNDED_RECT {
            rect: r,
            radiusX: 0.0,
            radiusY: 0.0,
        },
        color,
    );
}

fn measure_text(d2d: &D2DResources, text: &str, format: &IDWriteTextFormat, max_w: f32) -> (f32, f32) {
    if text.is_empty() {
        return (0.0, 0.0);
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let layout = unsafe { d2d.write.CreateTextLayout(&wide, format, max_w.max(1.0), 4000.0) };
    if let Ok(layout) = layout {
        let mut metrics = DWRITE_TEXT_METRICS::default();
        if unsafe { layout.GetMetrics(&mut metrics) }.is_ok() {
            return (metrics.widthIncludingTrailingWhitespace.ceil(), metrics.height.ceil());
        }
    }
    (text.chars().count() as f32 * 8.0, 20.0)
}

fn draw_text_centered(
    d2d: &D2DResources,
    text: &str,
    format: &IDWriteTextFormat,
    r: D2D_RECT_F,
    color: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
) {
    let rw = r.right - r.left;
    let rh = r.bottom - r.top;
    let (tw, th) = measure_text(d2d, text, format, rw.max(1.0));
    let x = r.left + ((rw - tw) * 0.5).max(0.0);
    let y = r.top + ((rh - th) * 0.5).max(0.0);
    d2d.draw_text_clipped(text, format, D2D_RECT_F { left: x, top: y, right: r.right, bottom: r.bottom }, color);
}

fn draw_text_vcenter(
    d2d: &D2DResources,
    text: &str,
    format: &IDWriteTextFormat,
    r: D2D_RECT_F,
    color: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
) {
    let rh = r.bottom - r.top;
    let (_, th) = measure_text(d2d, text, format, (r.right - r.left).max(1.0));
    let y = r.top + ((rh - th) * 0.5).max(0.0);
    d2d.draw_text_clipped(
        text,
        format,
        D2D_RECT_F {
            left: r.left,
            top: y,
            right: r.right,
            bottom: r.bottom,
        },
        color,
    );
}

fn draw_button(
    ctx: &RenderCtx<'_>,
    state: &mut AppState,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    label: &str,
    bg: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
    hover_bg: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
    fg: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
    border: Option<windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F>,
    radius: f32,
    format: &IDWriteTextFormat,
    action: HitAction,
) {
    let hovered = state.hovered_target.as_ref() == Some(&action);
    let r = rrect(x, y, w, h, radius);
    ctx.d2d.fill_rounded_rect(r, if hovered { hover_bg } else { bg });
    if let Some(b) = border {
        ctx.d2d.stroke_rounded_rect(r, if hovered { TEXT_SECONDARY } else { b }, 1.0);
    }
    draw_text_centered(ctx.d2d, label, format, r.rect, fg);
    state.add_hit(r.rect, action);
}

fn draw_pill_chip(
    ctx: &RenderCtx<'_>,
    state: &mut AppState,
    x: f32,
    y: f32,
    label: &str,
    active: bool,
    h: f32,
    action: HitAction,
) -> f32 {
    let (tw, _) = measure_text(ctx.d2d, label, &ctx.d2d.caption, 320.0);
    let w = (tw + 26.0).max(52.0);
    let bg = if active { TEXT_PRIMARY } else { GLASS };
    let hover = if active {
        rgba(0xe8, 0xe8, 0xee, 1.0)
    } else {
        GLASS_HOVER
    };
    let fg = if active { BG } else { TEXT_SECONDARY };
    draw_button(ctx, state, x, y, w, h, label, bg, hover, fg, None, h * 0.5, &ctx.d2d.caption, action);
    w
}

fn draw_tmdb_image(
    ctx: &mut RenderCtx<'_>,
    raw_path: Option<&str>,
    kind: ImageKind,
    dest: D2D_RECT_F,
    radius: f32,
    cover_crop: bool,
    opacity: f32,
) -> bool {
    let Some(path) = raw_path.filter(|s| !s.trim().is_empty()) else {
        return false;
    };
    let Some(url) = image_url_for(path, kind, ctx.low_ram) else {
        return false;
    };
    let mut tw = ((dest.right - dest.left).ceil() as u32).clamp(1, 1280);
    let mut th = ((dest.bottom - dest.top).ceil() as u32).clamp(1, 720);
    // Low-RAM hero backdrops are decoded at max 960px wide (same aspect) and
    // stretched by D2D: saves ~1 MiB per hero bitmap with no visible loss.
    if ctx.low_ram && kind == ImageKind::Backdrop && tw > 960 {
        th = ((th as f64 * 960.0 / tw as f64).round() as u32).max(1);
        tw = 960;
    }
    let key = BitmapKey {
        url: url.clone(),
        target_w: tw,
        target_h: th,
        cover_crop,
    };
    if let Some(bmp) = ctx.gpu.get(&key) {
        draw_cached_bitmap(ctx, &bmp, dest, radius, opacity);
        return true;
    }
    let decoded = ctx
        .images
        .get_or_request(&url, tw, th, cover_crop, ctx.notify_hwnd, WM_IMAGE_READY);
    let Some(img) = decoded.as_deref() else {
        return false;
    };
    let Some(bmp) = ctx.gpu.get_or_upload(&key, ctx.d2d, Some(img)) else {
        return false;
    };
    // Pixels now live in the UI bitmap cache; drop the duplicate CPU copy.
    ctx.images.remove_cached(&url, tw, th, cover_crop);
    draw_cached_bitmap(ctx, &bmp, dest, radius, opacity);
    true
}

fn draw_cached_bitmap(
    ctx: &RenderCtx<'_>,
    bmp: &windows::Win32::Graphics::Direct2D::ID2D1Bitmap,
    dest: D2D_RECT_F,
    radius: f32,
    opacity: f32,
) {
    if radius > 0.0 {
        ctx.d2d.draw_bitmap_rounded(bmp, dest, radius, opacity);
    } else {
        ctx.d2d.draw_bitmap_clipped(bmp, dest, opacity);
    }
}

fn push_clip(d2d: &D2DResources, r: D2D_RECT_F) {
    if let Some(t) = &d2d.target {
        unsafe { t.PushAxisAlignedClip(&r, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };
    }
}

fn pop_clip(d2d: &D2DResources) {
    if let Some(t) = &d2d.target {
        unsafe { t.PopAxisAlignedClip() };
    }
}

/// Computes the exact Win32 rect for the native Search `EDIT` box in the top bar.
pub fn search_edit_rect(client_w: f32, is_fullscreen: bool) -> (i32, i32, i32, i32) {
    let right_icons_w = if is_fullscreen {
        132.0 // Refresh + ? + Settings + pad
    } else {
        132.0 + WIN_CONTROLS_W + 14.0 // + divider + Minimize/Maximize/Close
    };
    let edit_w = if client_w >= 1220.0 {
        220.0
    } else if client_w >= 1040.0 {
        165.0
    } else if client_w >= 880.0 {
        120.0
    } else {
        92.0
    };
    let max_right = (client_w - right_icons_w - 8.0).max(0.0);
    let x = (max_right - edit_w).max(0.0);
    (x as i32, 16, edit_w as i32, 28)
}

/// Computes the exact rect for the Maximize/Restore button in the integrated title bar
/// (used by `WM_NCHITTEST` to return `HTMAXBUTTON` for Windows 11 Snap Layouts).
pub fn window_maximize_rect(client_w: f32, player_active: bool) -> D2D_RECT_F {
    let bar_h = if player_active { PLAYER_BAR_H } else { TOP_BAR_H };
    rect_f(client_w - WIN_BTN_W * 2.0, 0.0, WIN_BTN_W, bar_h)
}

fn render_window_controls(ctx: &RenderCtx<'_>, state: &mut AppState, w: f32, bar_h: f32) {
    if state.is_fullscreen {
        return;
    }

    // Subtle vertical divider separating app actions from window controls
    let div_x = (w - WIN_CONTROLS_W - 8.0).round() + 0.5;
    let div_pad = (bar_h * 0.28).round();
    ctx.d2d
        .draw_line(div_x, div_pad, div_x, bar_h - div_pad, HAIRLINE, 1.0);

    let buttons = [
        (w - WIN_BTN_W * 3.0, HitAction::WindowMinimize),
        (w - WIN_BTN_W * 2.0, HitAction::WindowMaximize),
        (w - WIN_BTN_W, HitAction::WindowClose),
    ];

    for (bx, action) in buttons {
        let r = rect_f(bx, 0.0, WIN_BTN_W, bar_h);
        let hovered = state.hovered_target.as_ref() == Some(&action);
        let is_close = action == HitAction::WindowClose;

        if hovered {
            let bg = if is_close {
                rgba(0xe8, 0x11, 0x23, 0.92)
            } else {
                rgba(0xff, 0xff, 0xff, 0.11)
            };
            fill_rect(ctx.d2d, r, bg);
        }

        let fg = if hovered {
            TEXT_PRIMARY
        } else {
            rgba(0xe4, 0xe4, 0xe7, 0.88)
        };
        let cx = (bx + WIN_BTN_W * 0.5).floor();
        let cy = (bar_h * 0.5).floor();

        match action {
            HitAction::WindowMinimize => {
                ctx.d2d
                    .draw_line(cx - 5.0, cy + 0.5, cx + 5.0, cy + 0.5, fg, 1.15);
            }
            HitAction::WindowMaximize => {
                if state.window_maximized {
                    // Overlapping restore squares (front + back)
                    let front = D2D_RECT_F {
                        left: cx - 5.0 + 0.5,
                        top: cy - 3.0 + 0.5,
                        right: cx + 3.0 - 0.5,
                        bottom: cy + 5.0 - 0.5,
                    };
                    ctx.d2d.stroke_rect(front, fg, 1.1);
                    // Top & right edges of the back square
                    ctx.d2d
                        .draw_line(cx - 2.5, cy - 4.5, cx + 4.5, cy - 4.5, fg, 1.1);
                    ctx.d2d
                        .draw_line(cx + 4.5, cy - 4.5, cx + 4.5, cy + 2.5, fg, 1.1);
                } else {
                    let sq = D2D_RECT_F {
                        left: cx - 4.5,
                        top: cy - 4.5,
                        right: cx + 4.5,
                        bottom: cy + 4.5,
                    };
                    ctx.d2d.stroke_rect(sq, fg, 1.1);
                }
            }
            HitAction::WindowClose => {
                ctx.d2d
                    .draw_line(cx - 4.5, cy - 4.5, cx + 4.5, cy + 4.5, fg, 1.2);
                ctx.d2d
                    .draw_line(cx + 4.5, cy - 4.5, cx - 4.5, cy + 4.5, fg, 1.2);
            }
            _ => {}
        }

        state.add_hit(r, action);
    }
}

/// Render the entire main frame (either Player Overlay or Browse/Detail UI).
pub fn render_frame(
    ctx: &mut RenderCtx<'_>,
    state: &mut AppState,
    player_overlay: &PlayerOverlayState,
) {
    state.hit_targets.clear();
    state.carousel_rects.clear();

    if state.player_active {
        render_player_overlay(ctx, state, player_overlay);
        return;
    }

    let w = state.client_w.max(320.0);
    let h = state.client_h.max(240.0);

    let route = state.route.clone();
    let has_hero = matches!(
        route,
        Route::Browse(Tab::Home) | Route::Movie(_) | Route::Series(_) | Route::Collection(_)
    );
    let clip_top = if has_hero { 0.0 } else { TOP_BAR_H };
    let content_clip = D2D_RECT_F {
        left: 0.0,
        top: clip_top,
        right: w,
        bottom: h,
    };
    push_clip(ctx.d2d, content_clip);
    let y0 = clip_top - state.scroll_y;
    let content_end_y = match route {
        Route::Browse(Tab::Home) => render_home(ctx, state, y0, w),
        Route::Browse(Tab::TvShows) => render_catalog(ctx, state, false, y0, w),
        Route::Browse(Tab::Movies) => render_catalog(ctx, state, true, y0, w),
        Route::Browse(Tab::NewPopular) => render_popular(ctx, state, y0, w),
        Route::Browse(Tab::Universes) => render_universes(ctx, state, y0, w),
        Route::Browse(Tab::Library) => render_library(ctx, state, y0, w),
        Route::Collection(slug) => render_collection_detail(ctx, state, &slug, y0, w),
        Route::Search(q) => render_search_results(ctx, state, &q, y0, w),
        Route::Movie(_) | Route::Series(_) => render_detail(ctx, state, y0, w),
    };
    pop_clip(ctx.d2d);

    let total_h = (content_end_y - y0) + 56.0;
    let view_h = (h - clip_top).max(1.0);
    state.max_scroll_y = (total_h - view_h).max(0.0);
    if state.scroll_y > state.max_scroll_y {
        state.scroll_y = state.max_scroll_y;
    }

    // Scrollbar indicator
    if state.max_scroll_y > 8.0 {
        let track_h = (h - TOP_BAR_H - 12.0).max(1.0);
        let thumb_h = ((view_h / total_h) * track_h).clamp(32.0, track_h);
        let frac = (state.scroll_y / state.max_scroll_y).clamp(0.0, 1.0);
        let thumb_y = TOP_BAR_H + 6.0 + frac * (track_h - thumb_h);
        ctx.d2d.fill_rounded_rect(rrect(w - 7.0, thumb_y, 4.0, thumb_h, 2.0), rgba(0xff, 0xff, 0xff, 0.22));
    }

    // Floating Back-to-Top button when scrolled > 700px
    if state.scroll_y > 700.0 {
        draw_button(
            ctx,
            state,
            w - 64.0,
            h - 64.0,
            42.0,
            42.0,
            "↑",
            rgba(0x18, 0x18, 0x1e, 0.88),
            GLASS_HOVER,
            TEXT_PRIMARY,
            Some(HAIRLINE),
            21.0,
            &ctx.d2d.subheading,
            HitAction::ScrollToTop,
        );
    }

    // Top Bar (drawn after content so it floats cleanly over full-bleed heroes)
    render_top_bar(ctx, state, w, has_hero);

    // Autocomplete search dropdown overlay
    if state.search.dropdown_open {
        render_search_dropdown(ctx, state, w);
    }

    // Toast notification
    if let Some(msg) = state.toast.clone() {
        let (tw, _) = measure_text(ctx.d2d, &msg, &ctx.d2d.caption, 420.0);
        let pw = (tw + 36.0).clamp(140.0, 460.0);
        let px = (w - pw) * 0.5;
        let py = h - 58.0;
        ctx.d2d.fill_rounded_rect(rrect(px, py, pw, 36.0, 18.0), rgba(0x16, 0x16, 0x1b, 0.94));
        ctx.d2d.stroke_rounded_rect(rrect(px, py, pw, 36.0, 18.0), HAIRLINE, 1.0);
        draw_text_centered(ctx.d2d, &msg, &ctx.d2d.caption, rect_f(px, py, pw, 36.0), TEXT_PRIMARY);
    }
}

// ---------------------------------------------------------------------------
// Top Bar & Search Dropdown
// ---------------------------------------------------------------------------

fn render_top_bar(ctx: &RenderCtx<'_>, state: &mut AppState, w: f32, has_hero: bool) {
    if has_hero {
        let fade = (state.scroll_y / 140.0).clamp(0.0, 1.0);
        if fade < 0.99 {
            ctx.d2d.draw_vertical_gradient(
                rect_f(0.0, 0.0, w, TOP_BAR_H + 34.0),
                rgba(0x0b, 0x0b, 0x0d, 0.72 * (1.0 - fade)),
                rgba(0x0b, 0x0b, 0x0d, 0.0),
            );
        }
        if fade > 0.02 {
            fill_rect(ctx.d2d, rect_f(0.0, 0.0, w, TOP_BAR_H), rgba(0x0e, 0x0e, 0x12, 0.92 * fade));
            fill_rect(ctx.d2d, rect_f(0.0, TOP_BAR_H - 1.0, w, 1.0), rgba(0xff, 0xff, 0xff, 0.08 * fade));
        }
    } else {
        fill_rect(ctx.d2d, rect_f(0.0, 0.0, w, TOP_BAR_H), rgba(0x0e, 0x0e, 0x12, 0.95));
        fill_rect(ctx.d2d, rect_f(0.0, TOP_BAR_H - 1.0, w, 1.0), HAIRLINE);
    }

    let mut x = 24.0;
    // Brand
    let brand_r = rect_f(x, 12.0, 88.0, 36.0);
    draw_text_vcenter(ctx.d2d, "IDLIX", &ctx.d2d.brand, brand_r, ACCENT);
    state.add_hit(brand_r, HitAction::GoHome);
    x += 96.0;

    // Back button when nav stack > 1
    if state.can_go_back() {
        draw_button(
            ctx,
            state,
            x,
            15.0,
            30.0,
            30.0,
            "←",
            GLASS,
            GLASS_HOVER,
            TEXT_PRIMARY,
            None,
            15.0,
            &ctx.d2d.body,
            HitAction::GoBack,
        );
        x += 38.0;
    }

    // 6 navigation tabs (Apple TV frosted pill active indicator)
    let active_tab = state.active_tab();
    for (i, label) in TABS.iter().enumerate() {
        let tab = Tab::from_index(i);
        let (tw, _) = measure_text(ctx.d2d, label, &ctx.d2d.caption, 200.0);
        let bw = tw + 24.0;
        let is_active = active_tab == Some(tab);
        let hovered = state.hovered_target.as_ref() == Some(&HitAction::SelectTab(tab));
        let r = rect_f(x, 15.0, bw, 30.0);
        if is_active {
            ctx.d2d.fill_rounded_rect(rrect(x, 15.0, bw, 30.0, 15.0), GLASS_HOVER);
        } else if hovered {
            ctx.d2d.fill_rounded_rect(rrect(x, 15.0, bw, 30.0, 15.0), GLASS);
        }
        draw_text_centered(
            ctx.d2d,
            label,
            &ctx.d2d.caption,
            r,
            if is_active || hovered { TEXT_PRIMARY } else { TEXT_SECONDARY },
        );
        state.add_hit(r, HitAction::SelectTab(tab));
        x += bw + 4.0;
    }

    // Sleek dark pill frame around the native Search EDIT control
    let (ex, ey, ew, eh) = search_edit_rect(w, state.is_fullscreen);
    let box_r = rrect((ex - 10) as f32, (ey - 3) as f32, (ew + 20) as f32, (eh + 6) as f32, 17.0);
    ctx.d2d.fill_rounded_rect(box_r, rgba(0x17, 0x17, 0x1b, 0.96));
    ctx.d2d.stroke_rounded_rect(
        box_r,
        if state.search.dropdown_open { FOCUS_RING } else { HAIRLINE },
        1.0,
    );

    // Right-side utility buttons: Refresh, Shortcuts, Settings (circular glass)
    let right_offset = if state.is_fullscreen {
        122.0
    } else {
        122.0 + WIN_CONTROLS_W + 14.0
    };
    let mut rx = w - right_offset;
    for (lbl, action) in [
        ("↻", HitAction::Refresh),
        ("?", HitAction::ShowShortcuts),
        ("⚙", HitAction::ShowSettings),
    ] {
        draw_button(
            ctx,
            state,
            rx,
            15.0,
            30.0,
            30.0,
            lbl,
            GLASS,
            GLASS_HOVER,
            TEXT_PRIMARY,
            None,
            15.0,
            &ctx.d2d.body,
            action,
        );
        rx += 38.0;
    }

    // Integrated Windows minimize / maximize-restore / close controls
    render_window_controls(ctx, state, w, TOP_BAR_H);
}

fn render_search_dropdown(ctx: &mut RenderCtx<'_>, state: &mut AppState, w: f32) {
    let (ex, ey, ew, eh) = search_edit_rect(w, state.is_fullscreen);
    let drop_w = (ew as f32 + 130.0).max(330.0);
    let drop_x = ((ex + ew) as f32 - drop_w).max(PAGE_PAD_X);
    let drop_y = (ey + eh + 8) as f32;

    let query = state.search.dropdown_query.trim().to_string();
    let results = state.search.dropdown_results.clone();
    let history = state.search_history.clone();

    let row_h = if query.len() >= 2 { 58.0 } else { 34.0 };
    let item_count = if query.len() >= 2 {
        results.len().min(7).max(1)
    } else {
        history.len().min(8).max(1)
    };
    let header_h = 34.0;
    let footer_h = if query.len() >= 2 && !results.is_empty() { 38.0 } else { 0.0 };
    let drop_h = header_h + item_count as f32 * row_h + footer_h + 10.0;

    let panel = rrect(drop_x, drop_y, drop_w, drop_h, 12.0);
    ctx.d2d.fill_rounded_rect(panel, rgba(0x14, 0x14, 0x18, 0.98));
    ctx.d2d.stroke_rounded_rect(panel, HAIRLINE, 1.0);

    // Block clicks inside panel from falling through
    let mut y = drop_y + 8.0;
    if query.len() < 2 {
        draw_text_vcenter(
            ctx.d2d,
            "Recent Searches",
            &ctx.d2d.badge,
            rect_f(drop_x + 14.0, y, 180.0, 22.0),
            TEXT_MUTED,
        );
        if !history.is_empty() {
            draw_button(
                ctx,
                state,
                drop_x + drop_w - 68.0,
                y,
                56.0,
                22.0,
                "Clear",
                rgba(0, 0, 0, 0.0),
                SURFACE_ALT,
                ACCENT,
                None,
                4.0,
                &ctx.d2d.caption,
                HitAction::DropdownClearRecent,
            );
        }
        y += 28.0;
        if history.is_empty() {
            draw_text_vcenter(
                ctx.d2d,
                "Type 2+ characters to search…",
                &ctx.d2d.caption,
                rect_f(drop_x + 14.0, y, drop_w - 28.0, 28.0),
                TEXT_MUTED,
            );
        } else {
            for term in history.iter().take(8) {
                let row_r = rect_f(drop_x + 6.0, y, drop_w - 42.0, 30.0);
                let act = HitAction::DropdownRecent(term.clone());
                if state.hovered_target.as_ref() == Some(&act) {
                    ctx.d2d.fill_rounded_rect(rrect(row_r.left, row_r.top, row_r.right - row_r.left, 30.0, 5.0), SURFACE_ALT);
                }
                draw_text_vcenter(ctx.d2d, term, &ctx.d2d.caption, rect_f(row_r.left + 8.0, y, row_r.right - row_r.left - 12.0, 30.0), TEXT_PRIMARY);
                state.add_hit(row_r, act);
                draw_button(
                    ctx,
                    state,
                    drop_x + drop_w - 32.0,
                    y + 4.0,
                    22.0,
                    22.0,
                    "×",
                    rgba(0, 0, 0, 0.0),
                    SURFACE_ALT,
                    TEXT_MUTED,
                    None,
                    4.0,
                    &ctx.d2d.caption,
                    HitAction::DropdownRemoveRecent(term.clone()),
                );
                y += 34.0;
            }
        }
    } else {
        draw_text_vcenter(
            ctx.d2d,
            if state.search.dropdown_loading {
                "Searching…"
            } else {
                "Instant Results"
            },
            &ctx.d2d.badge,
            rect_f(drop_x + 14.0, y, drop_w - 28.0, 22.0),
            TEXT_MUTED,
        );
        y += 28.0;
        if results.is_empty() {
            draw_text_vcenter(
                ctx.d2d,
                if state.search.dropdown_loading {
                    "Loading matches…"
                } else {
                    "No matches found. Press Enter to view search page."
                },
                &ctx.d2d.caption,
                rect_f(drop_x + 14.0, y, drop_w - 28.0, 36.0),
                TEXT_MUTED,
            );
        } else {
            for (idx, item) in results.iter().take(7).enumerate() {
                let row_r = rect_f(drop_x + 6.0, y, drop_w - 12.0, 54.0);
                let act = HitAction::DropdownResult(item.clone());
                let active = state.hovered_target.as_ref() == Some(&act)
                    || state.search.dropdown_selected == Some(idx);
                if active {
                    ctx.d2d.fill_rounded_rect(rrect(row_r.left, row_r.top, row_r.right - row_r.left, 54.0, 6.0), SURFACE_ALT);
                }
                let thumb_r = rect_f(drop_x + 12.0, y + 4.0, 32.0, 46.0);
                if !draw_tmdb_image(ctx, item.poster_path.as_deref(), ImageKind::Poster, thumb_r, 4.0, true, 1.0) {
                    ctx.d2d.fill_rounded_rect(rrect(thumb_r.left, thumb_r.top, 32.0, 46.0, 4.0), BORDER);
                }
                let tx = drop_x + 54.0;
                let tw = drop_w - 68.0;
                draw_text_vcenter(ctx.d2d, &truncate_chars(item.display_title(), 38), &ctx.d2d.caption, rect_f(tx, y + 6.0, tw, 20.0), TEXT_PRIMARY);
                let kind = if item.is_series() { "Series" } else { "Movie" };
                let yr = year_of(item);
                let meta = if yr.is_empty() { kind.to_string() } else { format!("{kind} · {yr}") };
                draw_text_vcenter(ctx.d2d, &meta, &ctx.d2d.badge, rect_f(tx, y + 28.0, tw, 18.0), TEXT_MUTED);
                state.add_hit(row_r, act);
                y += 58.0;
            }
            draw_button(
                ctx,
                state,
                drop_x + 10.0,
                y + 4.0,
                drop_w - 20.0,
                30.0,
                &format!("See all results for \"{}\" →", truncate_chars(&query, 24)),
                GLASS,
                GLASS_HOVER,
                TEXT_PRIMARY,
                None,
                8.0,
                &ctx.d2d.caption,
                HitAction::DropdownViewAll(query),
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Home Tab
// ---------------------------------------------------------------------------

fn render_home(ctx: &mut RenderCtx<'_>, state: &mut AppState, mut y: f32, w: f32) -> f32 {
    // Full-bleed Apple TV Hero Billboard (480px)
    let hero_items = state.home.hero_items.clone();
    if !hero_items.is_empty() {
        let idx = state.home.hero_index % hero_items.len();
        let hero = hero_items[idx].clone();
        render_home_hero(ctx, state, &hero, idx, hero_items.len(), y, w);
        y += 480.0 + 24.0;
    } else if state.home.loading {
        fill_rect(ctx.d2d, rect_f(0.0, y, w, 420.0), SURFACE);
        draw_text_centered(ctx.d2d, "Loading IDLIX catalog…", &ctx.d2d.subheading, rect_f(0.0, y + TOP_BAR_H, w, 340.0), TEXT_MUTED);
        return y + 440.0;
    } else if let Some(err) = state.home.error.clone() {
        fill_rect(ctx.d2d, rect_f(0.0, y, w, 360.0), SURFACE);
        draw_text_centered(ctx.d2d, &format!("Could not load homepage: {err}"), &ctx.d2d.body, rect_f(PAGE_PAD_X, y + TOP_BAR_H + 60.0, w - PAGE_PAD_X * 2.0, 60.0), TEXT_SECONDARY);
        draw_button(ctx, state, (w - 120.0) * 0.5, y + TOP_BAR_H + 140.0, 120.0, 38.0, "Retry", TEXT_PRIMARY, rgba(0xe8, 0xe8, 0xee, 1.0), BG, None, 19.0, &ctx.d2d.body, HitAction::Refresh);
        return y + 380.0;
    }

    // Mood / Genre strip
    let mut cx = PAGE_PAD_X;
    for genre in MOOD_GENRES {
        let (tw, _) = measure_text(ctx.d2d, genre, &ctx.d2d.caption, 180.0);
        let cw = tw + 24.0;
        if cx + cw > w - PAGE_PAD_X {
            break;
        }
        draw_pill_chip(ctx, state, cx, y, genre, false, 30.0, HitAction::OpenMoodGenre(genre.into()));
        cx += cw + 8.0;
    }
    y += 48.0;

    // Universes & Franchises Hub row
    let collections = state.home.collections.clone();
    if !collections.is_empty() {
        y = render_hub_carousel(ctx, state, "home:universes", "Universes & Franchises", &collections.iter().take(12).cloned().collect::<Vec<_>>(), true, y, w);
        y += 22.0;
    }

    // Continue Watching row
    let cw_items = state.continue_watching.clone();
    if !cw_items.is_empty() {
        y = render_continue_watching_row(ctx, state, &cw_items, y, w);
        y += 24.0;
    }

    // Personalized "Because you watched..." rows
    let personalized = state.home.personalized.clone();
    for (i, row) in personalized.iter().enumerate() {
        if !row.items.is_empty() {
            y = render_poster_carousel(
                ctx,
                state,
                &format!("home:because:{i}"),
                &format!("Because you watched {}", row.seed_title),
                &row.items,
                false,
                y,
                w,
            );
            y += 24.0;
        }
    }

    // Homepage sections (above + below)
    if let Some(home) = &state.home.data {
        let sections: Vec<HomepageSection> = home.sections().cloned().collect();
        for (idx, sec) in sections.iter().enumerate() {
            if sec.data.is_empty() {
                continue;
            }
            let title = format_section_title(&sec.section_type, &sec.title);
            let key = format!("home:sec:{idx}:{}", sec.id);
            let st = sec.section_type.to_ascii_lowercase();
            if st == "top_10" || st == "top10" || title.to_ascii_lowercase().contains("top 10") {
                y = render_poster_carousel(ctx, state, &key, &title, &sec.data, true, y, w);
            } else if st == "latest_episodes" {
                y = render_latest_episodes_carousel(ctx, state, &key, &title, &sec.data, y, w);
            } else if st == "tmdb_trending" || st == "featured" {
                y = render_landscape_carousel(ctx, state, &key, &title, &sec.data, y, w);
            } else {
                y = render_poster_carousel(ctx, state, &key, &title, &sec.data, false, y, w);
            }
            y += 24.0;
        }
    }
    y
}

fn render_home_hero(
    ctx: &mut RenderCtx<'_>,
    state: &mut AppState,
    hero: &MediaItem,
    idx: usize,
    total: usize,
    y: f32,
    w: f32,
) {
    let h = 480.0;
    if !is_band_visible(y, h, state.client_h) {
        return;
    }
    let hero_r = rect_f(0.0, y, w, h);
    fill_rect(ctx.d2d, hero_r, BG);
    let bg_path = hero.backdrop_path.as_deref().or(hero.poster_path.as_deref());
    let _ = draw_tmdb_image(ctx, bg_path, ImageKind::Backdrop, hero_r, 0.0, true, 0.96);

    // Cinematic Apple TV scrims (wide soft left vignette + deep bottom fade into BG)
    ctx.d2d.draw_horizontal_gradient(rect_f(0.0, y, w * 0.68, h), rgba(0x0b, 0x0b, 0x0d, 0.88), rgba(0x0b, 0x0b, 0x0d, 0.0));
    ctx.d2d.draw_vertical_gradient(rect_f(0.0, y + h - 220.0, w, 220.0), rgba(0x0b, 0x0b, 0x0d, 0.0), BG);

    let lx = PAGE_PAD_X;
    let max_text_w = (w * 0.54).clamp(320.0, 620.0);
    let mut ty = y + TOP_BAR_H + 62.0;

    // Kicker
    let kicker = if hero.is_series() { "ORIGINAL SERIES" } else { "FEATURE FILM" };
    draw_text_vcenter(ctx.d2d, kicker, &ctx.d2d.badge, rect_f(lx, ty, 220.0, 20.0), TEXT_SECONDARY);
    ty += 24.0;

    // TMDB Logo PNG (aspect-fit) or bold title fallback
    let logo_dest = rect_f(lx, ty, 300.0, 74.0);
    if !draw_tmdb_image(ctx, hero.logo_path.as_deref(), ImageKind::Logo, logo_dest, 0.0, false, 1.0) {
        ctx.d2d.draw_text_clipped(
            &truncate_chars(hero.display_title(), 40),
            &ctx.d2d.heading,
            rect_f(lx, ty + 10.0, max_text_w, 58.0),
            TEXT_PRIMARY,
        );
    }
    ty += 84.0;

    // Metadata line: Match %, Year, Runtime/Seasons, Quality pill
    let mut mx = lx;
    let mp = match_percent(hero.vote_average);
    if mp > 0 {
        let s = format!("{mp}% Match");
        let (tw, _) = measure_text(ctx.d2d, &s, &ctx.d2d.caption, 140.0);
        draw_text_vcenter(ctx.d2d, &s, &ctx.d2d.caption, rect_f(mx, ty, tw + 4.0, 22.0), GREEN);
        mx += tw + 14.0;
    }
    let yr = year_of(hero);
    if !yr.is_empty() {
        draw_text_vcenter(ctx.d2d, &yr, &ctx.d2d.caption, rect_f(mx, ty, 52.0, 22.0), TEXT_SECONDARY);
        mx += 48.0;
    }
    let dur_txt = if hero.is_series() {
        hero.number_of_seasons
            .filter(|&n| n > 0)
            .map(|n| format!("{n} Season{}", if n == 1 { "" } else { "s" }))
            .unwrap_or_default()
    } else {
        format_runtime(hero.runtime)
    };
    if !dur_txt.is_empty() {
        let (tw, _) = measure_text(ctx.d2d, &dur_txt, &ctx.d2d.caption, 120.0);
        draw_text_vcenter(ctx.d2d, &dur_txt, &ctx.d2d.caption, rect_f(mx, ty, tw + 4.0, 22.0), TEXT_SECONDARY);
        mx += tw + 14.0;
    }
    if let Some(q) = hero.quality.as_deref().map(short_quality).filter(|s| !s.is_empty()) {
        let (tw, _) = measure_text(ctx.d2d, &q, &ctx.d2d.badge, 90.0);
        let qw = tw + 14.0;
        ctx.d2d.fill_rounded_rect(rrect(mx, ty + 2.0, qw, 18.0, 4.0), GLASS);
        draw_text_centered(ctx.d2d, &q, &ctx.d2d.badge, rect_f(mx, ty + 2.0, qw, 18.0), TEXT_PRIMARY);
    }
    ty += 28.0;

    // Genres
    if !hero.genres.is_empty() {
        let genres = hero.genres.iter().map(|g| g.name.as_str()).take(4).collect::<Vec<_>>().join("  •  ");
        draw_text_vcenter(ctx.d2d, &genres, &ctx.d2d.badge, rect_f(lx, ty, max_text_w, 18.0), TEXT_MUTED);
        ty += 24.0;
    }

    // 3-line overview
    if let Some(ov) = hero.overview.as_deref().filter(|s| !s.trim().is_empty()) {
        ctx.d2d.draw_text_clipped(&truncate_chars(ov.trim(), 220), &ctx.d2d.body, rect_f(lx, ty, max_text_w, 66.0), TEXT_SECONDARY);
    }

    // Apple TV Action cluster: White Play Pill + Frosted More Info Pill + Circular Icon Buttons
    let by = y + h - 76.0;
    let mut bx = lx;
    let has_prog = ctx.store.get_progress(&hero.content_type, &hero.id).is_some();
    let play_label = if !hero.has_video {
        "Coming Soon"
    } else if has_prog {
        "▶  Continue"
    } else {
        "▶  Play"
    };
    draw_button(
        ctx,
        state,
        bx,
        by,
        146.0,
        42.0,
        play_label,
        if hero.has_video { TEXT_PRIMARY } else { GLASS },
        if hero.has_video { rgba(0xe8, 0xe8, 0xee, 1.0) } else { GLASS },
        if hero.has_video { BG } else { TEXT_MUTED },
        None,
        21.0,
        &ctx.d2d.body,
        HitAction::HeroPlay,
    );
    bx += 158.0;
    draw_button(
        ctx,
        state,
        bx,
        by,
        130.0,
        42.0,
        "ⓘ  Details",
        GLASS_HOVER,
        rgba(0xff, 0xff, 0xff, 0.24),
        TEXT_PRIMARY,
        Some(HAIRLINE),
        21.0,
        &ctx.d2d.body,
        HitAction::HeroMoreInfo,
    );
    bx += 142.0;
    let in_wl = ctx.store.is_in_watchlist(&hero.content_type, &hero.id);
    draw_button(
        ctx,
        state,
        bx,
        by,
        42.0,
        42.0,
        if in_wl { "✓" } else { "+" },
        if in_wl { rgba(0xff, 0xff, 0xff, 0.22) } else { GLASS },
        GLASS_HOVER,
        TEXT_PRIMARY,
        Some(HAIRLINE),
        21.0,
        &ctx.d2d.subheading,
        HitAction::HeroToggleWatchlist,
    );
    bx += 52.0;
    let is_bm = ctx.store.is_bookmarked(&hero.content_type, &hero.id);
    draw_button(
        ctx,
        state,
        bx,
        by,
        42.0,
        42.0,
        if is_bm { "★" } else { "☆" },
        GLASS,
        GLASS_HOVER,
        if is_bm { GOLD } else { TEXT_PRIMARY },
        Some(if is_bm { GOLD } else { HAIRLINE }),
        21.0,
        &ctx.d2d.body,
        HitAction::HeroToggleBookmark,
    );

    // Carousel controls (prev / capsule dots / next) on bottom-right
    if total > 1 {
        let mut dx = w - PAGE_PAD_X - 84.0 - total as f32 * 14.0;
        draw_button(
            ctx,
            state,
            dx,
            by + 6.0,
            30.0,
            30.0,
            "‹",
            GLASS,
            GLASS_HOVER,
            TEXT_PRIMARY,
            None,
            15.0,
            &ctx.d2d.subheading,
            HitAction::HeroPrev,
        );
        dx += 38.0;
        for i in 0..total {
            let act = HitAction::HeroDot(i);
            let active = i == idx;
            let dw = if active { 18.0 } else { 7.0 };
            ctx.d2d.fill_rounded_rect(
                rrect(dx, by + 17.5, dw, 7.0, 3.5),
                if active { TEXT_PRIMARY } else { rgba(0xff, 0xff, 0xff, 0.32) },
            );
            state.add_hit(rect_f(dx - 3.0, by + 10.0, dw + 6.0, 20.0), act);
            dx += dw + 7.0;
        }
        draw_button(
            ctx,
            state,
            dx + 2.0,
            by + 6.0,
            30.0,
            30.0,
            "›",
            GLASS,
            GLASS_HOVER,
            TEXT_PRIMARY,
            None,
            15.0,
            &ctx.d2d.subheading,
            HitAction::HeroNext,
        );
    }
}

// ---------------------------------------------------------------------------
// Carousels
// ---------------------------------------------------------------------------

fn render_carousel_header(
    ctx: &RenderCtx<'_>,
    state: &mut AppState,
    key: &str,
    title: &str,
    max_offset: f32,
    see_all: Option<HitAction>,
    y: f32,
    w: f32,
) -> f32 {
    draw_text_vcenter(ctx.d2d, title, &ctx.d2d.subheading, rect_f(PAGE_PAD_X, y, w - 240.0, 28.0), TEXT_PRIMARY);
    let mut rx = w - PAGE_PAD_X;
    if max_offset > 1.0 {
        rx -= 30.0;
        draw_button(ctx, state, rx, y, 28.0, 28.0, "›", GLASS, GLASS_HOVER, TEXT_PRIMARY, None, 14.0, &ctx.d2d.body, HitAction::CarouselScroll { key: key.into(), delta: 540.0, max_offset });
        rx -= 36.0;
        draw_button(ctx, state, rx, y, 28.0, 28.0, "‹", GLASS, GLASS_HOVER, TEXT_PRIMARY, None, 14.0, &ctx.d2d.body, HitAction::CarouselScroll { key: key.into(), delta: -540.0, max_offset });
        rx -= 12.0;
    }
    if let Some(act) = see_all {
        rx -= 80.0;
        draw_button(ctx, state, rx, y, 78.0, 28.0, "See All ›", rgba(0, 0, 0, 0.0), GLASS, TEXT_SECONDARY, None, 14.0, &ctx.d2d.caption, act);
    }
    y + 38.0
}

fn is_band_visible(y: f32, h: f32, client_h: f32) -> bool {
    // Strict viewport cull: off-screen bands must not request/decode images.
    y + h >= -4.0 && y <= client_h + 4.0
}

fn render_hub_carousel(
    ctx: &mut RenderCtx<'_>,
    state: &mut AppState,
    key: &str,
    title: &str,
    items: &[CollectionSummary],
    show_see_all: bool,
    y: f32,
    w: f32,
) -> f32 {
    let cw = 236.0;
    let ch = 128.0;
    let gap = 14.0;
    let avail = (w - PAGE_PAD_X * 2.0).max(1.0);
    let total_w = items.len() as f32 * (cw + gap) - gap;
    let max_off = (total_w - avail).max(0.0);
    let offset = state.carousel_offset(key).clamp(0.0, max_off);
    state.carousel_offsets.insert(key.into(), offset);

    if !is_band_visible(y, 38.0 + ch, state.client_h) {
        return y + 38.0 + ch;
    }

    let see_all = show_see_all.then_some(HitAction::SelectTab(Tab::Universes));
    let cy = render_carousel_header(ctx, state, key, title, max_off, see_all, y, w);
    let strip = rect_f(PAGE_PAD_X, cy - 6.0, avail, ch + 8.0);
    state.carousel_rects.push((key.into(), strip));

    push_clip(ctx.d2d, strip);
    for (i, col) in items.iter().enumerate() {
        let x = PAGE_PAD_X + i as f32 * (cw + gap) - offset;
        if x + cw <= strip.left || x >= strip.right {
            continue;
        }
        render_hub_card(ctx, state, col, x, cy, cw, ch);
    }
    pop_clip(ctx.d2d);
    cy + ch
}

fn render_hub_card(
    ctx: &mut RenderCtx<'_>,
    state: &mut AppState,
    col: &CollectionSummary,
    x: f32,
    y: f32,
    cw: f32,
    ch: f32,
) {
    let act = HitAction::OpenCollection(col.slug.clone());
    let hovered = state.hovered_target.as_ref() == Some(&act);
    let lift = if hovered { -4.0 } else { 0.0 };
    let r = rrect(x, y + lift, cw, ch, 12.0);
    ctx.d2d.fill_rounded_rect(r, SURFACE_ALT);
    let img_path = col.backdrop_path.as_deref().or(col.poster_path.as_deref());
    let _ = draw_tmdb_image(ctx, img_path, ImageKind::Hub, r.rect, 12.0, true, 0.9);
    ctx.d2d.draw_vertical_gradient(rect_f(x, y + lift + ch * 0.32, cw, ch * 0.68), rgba(0x0b, 0x0b, 0x0d, 0.0), rgba(0x0b, 0x0b, 0x0d, 0.90));
    ctx.d2d.stroke_rounded_rect(r, if hovered { FOCUS_RING } else { HAIRLINE }, if hovered { 2.0 } else { 1.0 });
    draw_text_vcenter(ctx.d2d, &truncate_chars(&col.title, 26), &ctx.d2d.caption, rect_f(x + 12.0, y + lift + ch - 46.0, cw - 24.0, 22.0), TEXT_PRIMARY);
    draw_text_vcenter(ctx.d2d, &collection_item_label(col), &ctx.d2d.badge, rect_f(x + 12.0, y + lift + ch - 24.0, cw - 24.0, 18.0), TEXT_MUTED);
    state.add_hit(rect_f(x, y, cw, ch), act);
}

fn render_continue_watching_row(
    ctx: &mut RenderCtx<'_>,
    state: &mut AppState,
    items: &[idlix_windows::models::ProgressEntry],
    y: f32,
    w: f32,
) -> f32 {
    let key = "home:continue";
    let cw = 248.0;
    let ch = 140.0;
    let gap = 14.0;
    let avail = (w - PAGE_PAD_X * 2.0).max(1.0);
    let total_w = items.len() as f32 * (cw + gap) - gap;
    let max_off = (total_w - avail).max(0.0);
    let offset = state.carousel_offset(key).clamp(0.0, max_off);
    state.carousel_offsets.insert(key.into(), offset);

    if !is_band_visible(y, 38.0 + ch + 46.0, state.client_h) {
        return y + 38.0 + ch + 46.0;
    }
    let cy = render_carousel_header(ctx, state, key, "Continue Watching", max_off, None, y, w);
    let strip = rect_f(PAGE_PAD_X, cy - 6.0, avail, ch + 52.0);
    state.carousel_rects.push((key.into(), strip));

    push_clip(ctx.d2d, strip);
    for (i, p) in items.iter().enumerate() {
        let x = PAGE_PAD_X + i as f32 * (cw + gap) - offset;
        if x + cw <= strip.left || x >= strip.right {
            continue;
        }
        let img_path = p.still_path.as_deref().or(p.backdrop_path.as_deref()).or(p.poster_path.as_deref());
        let title = if let (Some(st), Some(s), Some(e)) = (&p.series_title, p.season_number, p.episode_number) {
            format!("{st} · S{s} E{e}")
        } else {
            p.title.clone().unwrap_or_default()
        };
        let play_act = HitAction::PlayEpisodeDirect {
            meta: Box::new(progress_meta_json(p)),
            title: title.clone(),
            resume_pos: Some(p.position),
        };
        let hovered = state.hovered_target.as_ref() == Some(&play_act);
        let lift = if hovered { -4.0 } else { 0.0 };
        let r = rrect(x, cy + lift, cw, ch, 12.0);
        ctx.d2d.fill_rounded_rect(r, SURFACE_ALT);
        let _ = draw_tmdb_image(ctx, img_path, ImageKind::Still, r.rect, 12.0, true, 0.94);
        ctx.d2d.draw_vertical_gradient(rect_f(x, cy + lift + ch - 44.0, cw, 44.0), rgba(0x0b, 0x0b, 0x0d, 0.0), rgba(0x0b, 0x0b, 0x0d, 0.85));
        ctx.d2d.stroke_rounded_rect(r, if hovered { FOCUS_RING } else { HAIRLINE }, if hovered { 2.0 } else { 1.0 });

        // Progress bar at bottom of thumbnail
        let frac = p.fraction() as f32;
        ctx.d2d.fill_rounded_rect(rrect(x + 10.0, cy + lift + ch - 12.0, cw - 20.0, 4.0, 2.0), rgba(0xff, 0xff, 0xff, 0.24));
        ctx.d2d.fill_rounded_rect(rrect(x + 10.0, cy + lift + ch - 12.0, (cw - 20.0) * frac, 4.0, 2.0), TEXT_PRIMARY);
        state.add_hit(rect_f(x, cy, cw, ch), play_act);

        // Remove × button
        draw_button(
            ctx,
            state,
            x + cw - 30.0,
            cy + lift + 8.0,
            22.0,
            22.0,
            "×",
            rgba(0x0b, 0x0b, 0x0d, 0.72),
            ACCENT,
            TEXT_PRIMARY,
            None,
            11.0,
            &ctx.d2d.caption,
            HitAction::RemoveContinueWatching {
                content_type: p.content_type.clone(),
                content_id: p.id.clone(),
            },
        );

        draw_text_vcenter(ctx.d2d, &truncate_chars(&title, 30), &ctx.d2d.caption, rect_f(x + 2.0, cy + ch + 4.0, cw - 4.0, 20.0), TEXT_PRIMARY);
        let sub = format!("{} / {}", format_mmss(p.position), format_mmss(p.duration));
        draw_text_vcenter(ctx.d2d, &sub, &ctx.d2d.badge, rect_f(x + 2.0, cy + ch + 24.0, cw - 4.0, 18.0), TEXT_MUTED);
    }
    pop_clip(ctx.d2d);
    cy + ch + 46.0
}

fn render_landscape_carousel(
    ctx: &mut RenderCtx<'_>,
    state: &mut AppState,
    key: &str,
    title: &str,
    items: &[MediaItem],
    y: f32,
    w: f32,
) -> f32 {
    let cw = 264.0;
    let ch = 148.0;
    let gap = 14.0;
    let avail = (w - PAGE_PAD_X * 2.0).max(1.0);
    let total_w = items.len() as f32 * (cw + gap) - gap;
    let max_off = (total_w - avail).max(0.0);
    let offset = state.carousel_offset(key).clamp(0.0, max_off);
    state.carousel_offsets.insert(key.into(), offset);

    if !is_band_visible(y, 38.0 + ch + 44.0, state.client_h) {
        return y + 38.0 + ch + 44.0;
    }
    let cy = render_carousel_header(ctx, state, key, title, max_off, None, y, w);
    let strip = rect_f(PAGE_PAD_X, cy - 6.0, avail, ch + 50.0);
    state.carousel_rects.push((key.into(), strip));

    push_clip(ctx.d2d, strip);
    for (i, item) in items.iter().enumerate() {
        let x = PAGE_PAD_X + i as f32 * (cw + gap) - offset;
        if x + cw <= strip.left || x >= strip.right {
            continue;
        }
        let slug = item.slug.clone().unwrap_or_default();
        let act = HitAction::OpenItem {
            content_type: item.content_type.clone(),
            slug,
            id: item.id.clone(),
        };
        let hovered = state.hovered_target.as_ref() == Some(&act);
        let lift = if hovered { -4.0 } else { 0.0 };
        let r = rrect(x, cy + lift, cw, ch, 12.0);
        ctx.d2d.fill_rounded_rect(r, SURFACE_ALT);
        let img = item.backdrop_path.as_deref().or(item.still_path.as_deref()).or(item.poster_path.as_deref());
        let _ = draw_tmdb_image(ctx, img, ImageKind::Still, r.rect, 12.0, true, 1.0);
        ctx.d2d.stroke_rounded_rect(r, if hovered { FOCUS_RING } else { HAIRLINE }, if hovered { 2.0 } else { 1.0 });
        if let Some(q) = item.quality.as_deref().map(short_quality).filter(|s| !s.is_empty()) {
            ctx.d2d.fill_rounded_rect(rrect(x + 10.0, cy + lift + 10.0, 52.0, 18.0, 5.0), rgba(0x0b, 0x0b, 0x0d, 0.72));
            draw_text_centered(ctx.d2d, &q, &ctx.d2d.badge, rect_f(x + 10.0, cy + lift + 10.0, 52.0, 18.0), TEXT_PRIMARY);
        }
        state.add_hit(rect_f(x, cy, cw, ch), act);
        draw_text_vcenter(ctx.d2d, &truncate_chars(item.display_title(), 32), &ctx.d2d.caption, rect_f(x + 2.0, cy + ch + 4.0, cw - 4.0, 20.0), TEXT_PRIMARY);
        let mp = match_percent(item.vote_average);
        let yr = year_of(item);
        let meta = match (mp > 0, !yr.is_empty()) {
            (true, true) => format!("{mp}% Match · {yr}"),
            (true, false) => format!("{mp}% Match"),
            (false, true) => yr,
            _ => if item.is_series() { "Series".into() } else { "Movie".into() },
        };
        draw_text_vcenter(ctx.d2d, &meta, &ctx.d2d.badge, rect_f(x + 2.0, cy + ch + 24.0, cw - 4.0, 18.0), if mp > 0 { GREEN } else { TEXT_MUTED });
    }
    pop_clip(ctx.d2d);
    cy + ch + 44.0
}

fn render_latest_episodes_carousel(
    ctx: &mut RenderCtx<'_>,
    state: &mut AppState,
    key: &str,
    title: &str,
    items: &[MediaItem],
    y: f32,
    w: f32,
) -> f32 {
    let cw = 256.0;
    let ch = 144.0;
    let gap = 14.0;
    let avail = (w - PAGE_PAD_X * 2.0).max(1.0);
    let total_w = items.len() as f32 * (cw + gap) - gap;
    let max_off = (total_w - avail).max(0.0);
    let offset = state.carousel_offset(key).clamp(0.0, max_off);
    state.carousel_offsets.insert(key.into(), offset);

    if !is_band_visible(y, 38.0 + ch + 46.0, state.client_h) {
        return y + 38.0 + ch + 46.0;
    }
    let cy = render_carousel_header(ctx, state, key, title, max_off, None, y, w);
    let strip = rect_f(PAGE_PAD_X, cy - 6.0, avail, ch + 52.0);
    state.carousel_rects.push((key.into(), strip));

    push_clip(ctx.d2d, strip);
    for (i, ep) in items.iter().enumerate() {
        let x = PAGE_PAD_X + i as f32 * (cw + gap) - offset;
        if x + cw <= strip.left || x >= strip.right {
            continue;
        }
        let s_num = ep.season_number.unwrap_or(1);
        let e_num = ep.episode_number.unwrap_or(1);
        let label = format!("S{s_num} E{e_num}");
        let play_title = format!(
            "{} — {label} · {}",
            ep.series_title.as_deref().unwrap_or(ep.display_title()),
            ep.title
        );
        let act = HitAction::PlayEpisodeDirect {
            meta: Box::new(item_meta_json(ep)),
            title: play_title,
            resume_pos: None,
        };
        let hovered = state.hovered_target.as_ref() == Some(&act);
        let lift = if hovered { -4.0 } else { 0.0 };
        let r = rrect(x, cy + lift, cw, ch, 12.0);
        ctx.d2d.fill_rounded_rect(r, SURFACE_ALT);
        let img = ep.still_path.as_deref().or(ep.backdrop_path.as_deref()).or(ep.poster_path.as_deref());
        let _ = draw_tmdb_image(ctx, img, ImageKind::Still, r.rect, 12.0, true, 1.0);
        ctx.d2d.stroke_rounded_rect(r, if hovered { FOCUS_RING } else { HAIRLINE }, if hovered { 2.0 } else { 1.0 });

        ctx.d2d.fill_rounded_rect(rrect(x + 10.0, cy + lift + 10.0, 56.0, 20.0, 6.0), rgba(0x0b, 0x0b, 0x0d, 0.78));
        draw_text_centered(ctx.d2d, &label, &ctx.d2d.badge, rect_f(x + 10.0, cy + lift + 10.0, 56.0, 20.0), TEXT_PRIMARY);

        if ctx.store.is_watched("episode", &ep.id) {
            ctx.d2d.fill_rounded_rect(rrect(x + cw - 30.0, cy + lift + 10.0, 22.0, 22.0, 11.0), GREEN);
            draw_text_centered(ctx.d2d, "✓", &ctx.d2d.badge, rect_f(x + cw - 30.0, cy + lift + 10.0, 22.0, 22.0), BG);
        }
        state.add_hit(rect_f(x, cy, cw, ch), act);

        let show = ep.series_title.as_deref().unwrap_or(ep.display_title());
        draw_text_vcenter(ctx.d2d, &truncate_chars(show, 30), &ctx.d2d.caption, rect_f(x + 2.0, cy + ch + 4.0, cw - 4.0, 20.0), TEXT_PRIMARY);
        draw_text_vcenter(ctx.d2d, &truncate_chars(&ep.title, 34), &ctx.d2d.badge, rect_f(x + 2.0, cy + ch + 24.0, cw - 4.0, 18.0), TEXT_MUTED);
    }
    pop_clip(ctx.d2d);
    cy + ch + 46.0
}

fn render_poster_carousel(
    ctx: &mut RenderCtx<'_>,
    state: &mut AppState,
    key: &str,
    title: &str,
    items: &[MediaItem],
    is_top10: bool,
    y: f32,
    w: f32,
) -> f32 {
    let pw = 152.0;
    let ph = 228.0;
    let slot_w = if is_top10 { pw + 50.0 } else { pw };
    let gap = 14.0;
    let avail = (w - PAGE_PAD_X * 2.0).max(1.0);
    let shown = if is_top10 { items.len().min(10) } else { items.len() };
    let total_w = shown as f32 * (slot_w + gap) - gap;
    let max_off = (total_w - avail).max(0.0);
    let offset = state.carousel_offset(key).clamp(0.0, max_off);
    state.carousel_offsets.insert(key.into(), offset);

    if !is_band_visible(y, 38.0 + ph + 44.0, state.client_h) {
        return y + 38.0 + ph + 44.0;
    }
    let cy = render_carousel_header(ctx, state, key, title, max_off, None, y, w);
    let strip = rect_f(PAGE_PAD_X, cy - 6.0, avail, ph + 50.0);
    state.carousel_rects.push((key.into(), strip));

    push_clip(ctx.d2d, strip);
    for (i, item) in items.iter().take(shown).enumerate() {
        let sx = PAGE_PAD_X + i as f32 * (slot_w + gap) - offset;
        if sx + slot_w <= strip.left || sx >= strip.right {
            continue;
        }
        let px = if is_top10 {
            let rank = (i + 1).to_string();
            ctx.d2d.draw_outlined_rank_numeral(
                &rank,
                rect_f(sx, cy + ph - 120.0, 68.0, 120.0),
                BG,
                TEXT_SECONDARY,
                2.5,
            );
            sx + 50.0
        } else {
            sx
        };
        render_poster_card(ctx, state, item, px, cy, pw, ph, None);
    }
    pop_clip(ctx.d2d);
    cy + ph + 44.0
}

fn render_poster_card(
    ctx: &mut RenderCtx<'_>,
    state: &mut AppState,
    item: &MediaItem,
    x: f32,
    y: f32,
    pw: f32,
    ph: f32,
    remove_action: Option<HitAction>,
) {
    let slug = item.slug.clone().unwrap_or_default();
    let act = HitAction::OpenItem {
        content_type: item.content_type.clone(),
        slug,
        id: item.id.clone(),
    };
    let hovered = state.hovered_target.as_ref() == Some(&act);
    let lift = if hovered { -4.0 } else { 0.0 };
    let r = rrect(x, y + lift, pw, ph, 12.0);
    ctx.d2d.fill_rounded_rect(r, SURFACE_ALT);
    let ok = draw_tmdb_image(ctx, item.poster_path.as_deref(), ImageKind::Poster, r.rect, 12.0, true, 1.0);
    if !ok {
        draw_text_centered(ctx.d2d, &truncate_chars(item.display_title(), 20), &ctx.d2d.caption, rect_f(x + 8.0, y + lift + 8.0, pw - 16.0, ph - 16.0), TEXT_MUTED);
    }
    ctx.d2d.stroke_rounded_rect(r, if hovered { FOCUS_RING } else { HAIRLINE }, if hovered { 2.0 } else { 1.0 });

    // Quality pill
    if let Some(q) = item.quality.as_deref().map(short_quality).filter(|s| !s.is_empty()) {
        ctx.d2d.fill_rounded_rect(rrect(x + 8.0, y + lift + 8.0, 50.0, 18.0, 5.0), rgba(0x0b, 0x0b, 0x0d, 0.72));
        draw_text_centered(ctx.d2d, &q, &ctx.d2d.badge, rect_f(x + 8.0, y + lift + 8.0, 50.0, 18.0), TEXT_PRIMARY);
    }
    state.add_hit(rect_f(x, y, pw, ph), act);

    if let Some(rm) = remove_action {
        draw_button(ctx, state, x + pw - 28.0, y + lift + 7.0, 21.0, 21.0, "×", rgba(0x0b, 0x0b, 0x0d, 0.76), ACCENT, TEXT_PRIMARY, None, 10.5, &ctx.d2d.caption, rm);
    }

    draw_text_vcenter(ctx.d2d, &truncate_chars(item.display_title(), 22), &ctx.d2d.caption, rect_f(x + 2.0, y + ph + 4.0, pw - 4.0, 19.0), TEXT_PRIMARY);
    let yr = year_of(item);
    let mp = match_percent(item.vote_average);
    let meta = match (mp > 0, !yr.is_empty()) {
        (true, true) => format!("{mp}% · {yr}"),
        (true, false) => format!("{mp}% Match"),
        (false, true) => yr,
        _ => if item.is_series() { "TV".into() } else { "Film".into() },
    };
    draw_text_vcenter(ctx.d2d, &meta, &ctx.d2d.badge, rect_f(x + 2.0, y + ph + 23.0, pw - 4.0, 17.0), if mp > 0 { GREEN } else { TEXT_MUTED });
}

fn render_poster_grid(
    ctx: &mut RenderCtx<'_>,
    state: &mut AppState,
    items: &[MediaItem],
    mut y: f32,
    w: f32,
    remove_fn: impl Fn(&MediaItem) -> Option<HitAction>,
) -> f32 {
    let avail = (w - PAGE_PAD_X * 2.0).max(200.0);
    let min_pw = 152.0;
    let gap = 16.0;
    let cols = ((avail + gap) / (min_pw + gap)).floor().max(2.0) as usize;
    let pw = ((avail - gap * (cols - 1) as f32) / cols as f32).clamp(132.0, 190.0);
    let ph = (pw * 1.5).round();
    let row_h = ph + 52.0;

    for (i, item) in items.iter().enumerate() {
        let col = i % cols;
        let row = i / cols;
        let x = PAGE_PAD_X + col as f32 * (pw + gap);
        let ry = y + row as f32 * row_h;
        if ry + row_h <= TOP_BAR_H - 4.0 || ry >= state.client_h + 4.0 {
            continue;
        }
        render_poster_card(ctx, state, item, x, ry, pw, ph, remove_fn(item));
    }
    let rows = (items.len() + cols - 1) / cols;
    y += rows as f32 * row_h;
    y
}

// ---------------------------------------------------------------------------
// TV Shows & Movies Catalog Tabs
// ---------------------------------------------------------------------------

fn render_catalog(
    ctx: &mut RenderCtx<'_>,
    state: &mut AppState,
    is_movie: bool,
    mut y: f32,
    w: f32,
) -> f32 {
    y += 18.0;
    let heading = if is_movie { "Movies" } else { "TV Shows" };
    draw_text_vcenter(ctx.d2d, heading, &ctx.d2d.heading, rect_f(PAGE_PAD_X, y, 300.0, 36.0), TEXT_PRIMARY);

    let (filter, options, items, loading, loading_more, err, total) = if is_movie {
        (
            state.movies.filter.clone(),
            state.movies.options.clone(),
            state.movies.items.clone(),
            state.movies.loading,
            state.movies.loading_more,
            state.movies.error.clone(),
            state.movies.total,
        )
    } else {
        (
            state.tv.filter.clone(),
            state.tv.options.clone(),
            state.tv.items.clone(),
            state.tv.loading,
            state.tv.loading_more,
            state.tv.error.clone(),
            state.tv.total,
        )
    };
    if total > 0 {
        draw_text_vcenter(ctx.d2d, &format!("{total} titles"), &ctx.d2d.caption, rect_f(w - PAGE_PAD_X - 120.0, y + 8.0, 120.0, 22.0), TEXT_MUTED);
    }
    y += 46.0;

    // Quick preset chips
    let mut cx = PAGE_PAD_X;
    for preset in CATALOG_PRESETS {
        let active = filter.preset.eq_ignore_ascii_case(preset);
        let cw = draw_pill_chip(ctx, state, cx, y, preset, active, 28.0, HitAction::CatalogPreset(preset.into()));
        cx += cw + 7.0;
        if cx > w - PAGE_PAD_X - 96.0 {
            cx = PAGE_PAD_X;
            y += 35.0;
        }
    }
    let _ = draw_pill_chip(ctx, state, cx, y, "✕ Reset", false, 28.0, HitAction::CatalogReset);
    y += 40.0;

    // Sort pills + Genre / Country / Year / (Quality) dropdown triggers
    let mut sx = PAGE_PAD_X;
    draw_text_vcenter(ctx.d2d, "Sort:", &ctx.d2d.badge, rect_f(sx, y + 4.0, 40.0, 22.0), TEXT_MUTED);
    sx += 40.0;
    for (key, lbl) in SORT_OPTIONS {
        let active = filter.sort == key;
        let cw = draw_pill_chip(ctx, state, sx, y, lbl, active, 28.0, HitAction::CatalogSort(key.into()));
        sx += cw + 6.0;
    }
    sx += 14.0;
    let menus: Vec<(FilterMenuKind, &str)> = if is_movie {
        vec![
            (FilterMenuKind::Genre, &filter.genre),
            (FilterMenuKind::Country, &filter.country),
            (FilterMenuKind::Year, &filter.year),
            (FilterMenuKind::Quality, &filter.quality),
        ]
    } else {
        vec![
            (FilterMenuKind::Genre, &filter.genre),
            (FilterMenuKind::Country, &filter.country),
            (FilterMenuKind::Year, &filter.year),
        ]
    };
    for (kind, val) in menus {
        let label = format!("{} ▾", display_filter_label(kind, val, options.as_ref()));
        let (tw, _) = measure_text(ctx.d2d, &label, &ctx.d2d.caption, 200.0);
        let bw = (tw + 22.0).max(76.0);
        if sx + bw > w - PAGE_PAD_X {
            sx = PAGE_PAD_X;
            y += 36.0;
        }
        let active = !val.is_empty();
        draw_button(
            ctx,
            state,
            sx,
            y,
            bw,
            28.0,
            &label,
            if active { rgba(0xd5, 0x00, 0x32, 0.25) } else { SURFACE_ALT },
            rgba(0x36, 0x36, 0x3c, 1.0),
            TEXT_PRIMARY,
            Some(if active { ACCENT } else { BORDER }),
            6.0,
            &ctx.d2d.caption,
            HitAction::OpenFilterMenu {
                kind,
                is_movie,
                anchor_x: sx,
                anchor_y: y + 30.0,
            },
        );
        sx += bw + 8.0;
    }
    y += 48.0;

    if loading && items.is_empty() {
        draw_text_centered(ctx.d2d, "Loading catalog…", &ctx.d2d.body, rect_f(PAGE_PAD_X, y + 40.0, w - PAGE_PAD_X * 2.0, 40.0), TEXT_MUTED);
        return y + 140.0;
    }
    if let Some(e) = err {
        if items.is_empty() {
            draw_text_centered(ctx.d2d, &format!("Failed to load: {e}"), &ctx.d2d.body, rect_f(PAGE_PAD_X, y + 40.0, w - PAGE_PAD_X * 2.0, 40.0), TEXT_SECONDARY);
            draw_button(ctx, state, (w - 110.0) * 0.5, y + 92.0, 110.0, 36.0, "Retry", ACCENT, ACCENT_HOVER, TEXT_PRIMARY, None, 6.0, &ctx.d2d.caption, HitAction::Refresh);
            return y + 160.0;
        }
    }
    if items.is_empty() {
        draw_text_centered(ctx.d2d, "No titles match these filters.", &ctx.d2d.body, rect_f(PAGE_PAD_X, y + 40.0, w - PAGE_PAD_X * 2.0, 40.0), TEXT_MUTED);
        return y + 140.0;
    }

    y = render_poster_grid(ctx, state, &items, y, w, |_| None);
    if loading_more {
        draw_text_centered(ctx.d2d, "Loading more…", &ctx.d2d.caption, rect_f(PAGE_PAD_X, y + 8.0, w - PAGE_PAD_X * 2.0, 32.0), TEXT_MUTED);
        y += 44.0;
    }
    y
}

// ---------------------------------------------------------------------------
// New & Popular Tab
// ---------------------------------------------------------------------------

fn render_popular(ctx: &mut RenderCtx<'_>, state: &mut AppState, mut y: f32, w: f32) -> f32 {
    y += 18.0;
    draw_text_vcenter(ctx.d2d, "New & Popular", &ctx.d2d.heading, rect_f(PAGE_PAD_X, y, 360.0, 36.0), TEXT_PRIMARY);
    y += 46.0;

    let mut cx = PAGE_PAD_X;
    let active_f = state.popular_filter.clone();
    for f in POPULAR_FILTERS {
        let cw = draw_pill_chip(ctx, state, cx, y, f, active_f == f, 28.0, HitAction::PopularFilter(f.into()));
        cx += cw + 8.0;
    }
    y += 48.0;

    let Some(home) = &state.home.data else {
        draw_text_centered(ctx.d2d, "Loading trending picks…", &ctx.d2d.body, rect_f(PAGE_PAD_X, y + 40.0, w - PAGE_PAD_X * 2.0, 40.0), TEXT_MUTED);
        return y + 120.0;
    };

    let filter_item = |it: &MediaItem| -> bool {
        match active_f.as_str() {
            "Movies" => !it.is_series() && it.content_type != "episode",
            "TV Shows" => it.is_series() || it.content_type == "episode",
            "Anime" => it.genres.iter().any(|g| g.name.eq_ignore_ascii_case("anime")),
            "2026" | "2025" => year_of(it) == active_f,
            _ => true,
        }
    };

    let sections: Vec<HomepageSection> = home.sections().cloned().collect();
    let mut rendered_any = false;
    for (idx, sec) in sections.iter().enumerate() {
        let st = sec.section_type.to_ascii_lowercase();
        let wanted = matches!(
            st.as_str(),
            "tmdb_trending" | "top_10" | "top10" | "latest_episodes" | "latest_movies" | "latest_series" | "featured"
        );
        if !wanted {
            continue;
        }
        let filtered: Vec<MediaItem> = sec.data.iter().filter(|it| filter_item(it)).cloned().collect();
        if filtered.is_empty() {
            continue;
        }
        rendered_any = true;
        let title = format_section_title(&sec.section_type, &sec.title);
        let key = format!("pop:sec:{idx}:{}", sec.id);
        if st == "top_10" || st == "top10" || title.to_ascii_lowercase().contains("top 10") {
            y = render_poster_carousel(ctx, state, &key, &title, &filtered, true, y, w);
        } else if st == "latest_episodes" {
            y = render_latest_episodes_carousel(ctx, state, &key, &title, &filtered, y, w);
        } else if st == "tmdb_trending" {
            y = render_landscape_carousel(ctx, state, &key, &title, &filtered, y, w);
        } else {
            y = render_poster_carousel(ctx, state, &key, &title, &filtered, false, y, w);
        }
        y += 24.0;
    }

    if !rendered_any {
        draw_text_centered(ctx.d2d, "No items match this filter.", &ctx.d2d.body, rect_f(PAGE_PAD_X, y + 40.0, w - PAGE_PAD_X * 2.0, 40.0), TEXT_MUTED);
        y += 120.0;
    }
    y
}

// ---------------------------------------------------------------------------
// Universes Tab & Collection Detail
// ---------------------------------------------------------------------------

fn render_universes(ctx: &mut RenderCtx<'_>, state: &mut AppState, mut y: f32, w: f32) -> f32 {
    y += 18.0;
    draw_text_vcenter(ctx.d2d, "Universes & Franchises", &ctx.d2d.heading, rect_f(PAGE_PAD_X, y, 480.0, 36.0), TEXT_PRIMARY);
    y += 48.0;

    let cols_data = state.home.collections.clone();
    if state.universes_loading && cols_data.is_empty() {
        draw_text_centered(ctx.d2d, "Loading collections…", &ctx.d2d.body, rect_f(PAGE_PAD_X, y + 40.0, w - PAGE_PAD_X * 2.0, 40.0), TEXT_MUTED);
        return y + 120.0;
    }
    if let Some(err) = state.universes_error.clone() {
        if cols_data.is_empty() {
            draw_text_centered(ctx.d2d, &format!("Failed to load universes: {err}"), &ctx.d2d.body, rect_f(PAGE_PAD_X, y + 40.0, w - PAGE_PAD_X * 2.0, 40.0), TEXT_SECONDARY);
            return y + 120.0;
        }
    }

    let avail = (w - PAGE_PAD_X * 2.0).max(240.0);
    let cw = 240.0;
    let gap = 16.0;
    let per_row = ((avail + gap) / (cw + gap)).floor().max(1.0) as usize;
    let card_w = ((avail - gap * (per_row - 1) as f32) / per_row as f32).clamp(200.0, 300.0);
    let card_h = (card_w * 0.5625).round();

    for (i, col) in cols_data.iter().enumerate() {
        let c = i % per_row;
        let r = i / per_row;
        let x = PAGE_PAD_X + c as f32 * (card_w + gap);
        let ry = y + r as f32 * (card_h + gap);
        if ry + card_h <= TOP_BAR_H - 4.0 || ry >= state.client_h + 4.0 {
            continue;
        }
        render_hub_card(ctx, state, col, x, ry, card_w, card_h);
    }
    let rows = (cols_data.len() + per_row - 1) / per_row;
    y + rows as f32 * (card_h + gap) + 20.0
}

fn render_collection_detail(
    ctx: &mut RenderCtx<'_>,
    state: &mut AppState,
    _slug: &str,
    mut y: f32,
    w: f32,
) -> f32 {
    if state.collection_detail.loading && state.collection_detail.detail.is_none() {
        draw_text_centered(ctx.d2d, "Loading collection…", &ctx.d2d.body, rect_f(PAGE_PAD_X, y + 60.0, w - PAGE_PAD_X * 2.0, 40.0), TEXT_MUTED);
        return y + 160.0;
    }
    let Some(detail) = state.collection_detail.detail.clone() else {
        let msg = state.collection_detail.error.clone().unwrap_or_else(|| "Collection not found.".into());
        draw_text_centered(ctx.d2d, &msg, &ctx.d2d.body, rect_f(PAGE_PAD_X, y + 60.0, w - PAGE_PAD_X * 2.0, 40.0), TEXT_SECONDARY);
        return y + 160.0;
    };

    let col = &detail.collection;
    let hero_h = 320.0;
    let hero_r = rect_f(0.0, y, w, hero_h);
    fill_rect(ctx.d2d, hero_r, SURFACE);
    if is_band_visible(y, hero_h, state.client_h) {
        let _ = draw_tmdb_image(ctx, col.backdrop_path.as_deref().or(col.poster_path.as_deref()), ImageKind::Backdrop, hero_r, 0.0, true, 0.90);
    }
    ctx.d2d.draw_horizontal_gradient(rect_f(0.0, y, w * 0.72, hero_h), rgba(0x0b, 0x0b, 0x0d, 0.90), rgba(0x0b, 0x0b, 0x0d, 0.0));
    ctx.d2d.draw_vertical_gradient(rect_f(0.0, y + hero_h - 140.0, w, 140.0), rgba(0x0b, 0x0b, 0x0d, 0.0), BG);

    draw_button(ctx, state, PAGE_PAD_X, y + TOP_BAR_H + 16.0, 88.0, 32.0, "← Back", GLASS_HOVER, rgba(0xff, 0xff, 0xff, 0.24), TEXT_PRIMARY, Some(HAIRLINE), 16.0, &ctx.d2d.caption, HitAction::GoBack);
    draw_text_vcenter(ctx.d2d, &col.title, &ctx.d2d.heading, rect_f(PAGE_PAD_X, y + TOP_BAR_H + 64.0, w * 0.65, 42.0), TEXT_PRIMARY);
    draw_text_vcenter(ctx.d2d, &collection_item_label(col), &ctx.d2d.caption, rect_f(PAGE_PAD_X, y + TOP_BAR_H + 110.0, 240.0, 22.0), TEXT_SECONDARY);
    if let Some(desc) = col.description.as_deref().filter(|s| !s.trim().is_empty()) {
        ctx.d2d.draw_text_clipped(&truncate_chars(desc.trim(), 240), &ctx.d2d.body, rect_f(PAGE_PAD_X, y + TOP_BAR_H + 140.0, (w * 0.62).min(660.0), 72.0), TEXT_SECONDARY);
    }
    y += hero_h + 24.0;

    for sec in &detail.sections {
        if sec.items.is_empty() {
            continue;
        }
        draw_text_vcenter(ctx.d2d, &sec.title, &ctx.d2d.subheading, rect_f(PAGE_PAD_X, y, w - PAGE_PAD_X * 2.0, 28.0), TEXT_PRIMARY);
        y += 38.0;
        y = render_poster_grid(ctx, state, &sec.items, y, w, |_| None);
        y += 18.0;
    }
    y
}

// ---------------------------------------------------------------------------
// Library Tab
// ---------------------------------------------------------------------------

fn render_library(ctx: &mut RenderCtx<'_>, state: &mut AppState, mut y: f32, w: f32) -> f32 {
    y += 18.0;
    draw_text_vcenter(ctx.d2d, "My Library", &ctx.d2d.heading, rect_f(PAGE_PAD_X, y, 280.0, 36.0), TEXT_PRIMARY);
    y += 46.0;

    let wl_count = state.watchlist.len();
    let bm_count = ctx.store.list_bookmarks(None).len();
    let hist_count = state.recent_watched.len();
    let miss_count = state.missing_requests.len();

    let mut tx = PAGE_PAD_X;
    for (lt, label) in [
        (LibTab::ToWatch, format!("To Watch ({wl_count})")),
        (LibTab::Bookmarks, format!("Bookmarks ({bm_count})")),
        (LibTab::History, format!("History ({hist_count})")),
        (LibTab::Missing, format!("Missing / Requests ({miss_count})")),
    ] {
        let cw = draw_pill_chip(ctx, state, tx, y, &label, state.lib_tab == lt, 32.0, HitAction::SelectLibTab(lt));
        tx += cw + 8.0;
    }
    y += 48.0;

    match state.lib_tab {
        LibTab::ToWatch => {
            if state.watchlist.is_empty() {
                draw_text_centered(ctx.d2d, "Your watchlist is empty. Click '+ To Watch' on any title.", &ctx.d2d.body, rect_f(PAGE_PAD_X, y + 40.0, w - PAGE_PAD_X * 2.0, 40.0), TEXT_MUTED);
                return y + 120.0;
            }
            let items: Vec<MediaItem> = state.watchlist.iter().map(super::state::watchlist_to_media).collect();
            y = render_poster_grid(ctx, state, &items, y, w, |it| {
                Some(HitAction::RemoveWatchlist {
                    content_type: it.content_type.clone(),
                    content_id: it.id.clone(),
                })
            });
        }
        LibTab::Bookmarks => {
            let mut fx = PAGE_PAD_X;
            let folders = state.bookmark_folders.clone();
            let cur_folder = state.bookmark_folder.clone();
            let cw = draw_pill_chip(ctx, state, fx, y, "All", cur_folder == "All", 28.0, HitAction::SelectBookmarkFolder("All".into()));
            fx += cw + 6.0;
            for f in &folders {
                let cw = draw_pill_chip(ctx, state, fx, y, f, cur_folder == *f, 28.0, HitAction::SelectBookmarkFolder(f.clone()));
                fx += cw + 6.0;
            }
            let _ = draw_button(ctx, state, fx + 4.0, y, 126.0, 28.0, "+ New Folder", SURFACE_ALT, ACCENT, TEXT_PRIMARY, Some(BORDER), 14.0, &ctx.d2d.caption, HitAction::NewBookmarkFolder);
            y += 44.0;

            let scenes = state.scenes.clone();
            if !scenes.is_empty() {
                draw_text_vcenter(ctx.d2d, "Saved Scene Moments", &ctx.d2d.subheading, rect_f(PAGE_PAD_X, y, 360.0, 26.0), GOLD);
                y += 34.0;
                let mut sx = PAGE_PAD_X;
                for sc in scenes.iter().take(18) {
                    let t_label = format!(
                        "▶ {} @ {}{}",
                        truncate_chars(sc.series_title.as_deref().or(sc.title.as_deref()).unwrap_or("Scene"), 18),
                        format_mmss(sc.position),
                        if sc.label.is_empty() { String::new() } else { format!(" · {}", truncate_chars(&sc.label, 14)) }
                    );
                    let (tw, _) = measure_text(ctx.d2d, &t_label, &ctx.d2d.caption, 360.0);
                    let cw = tw + 46.0;
                    if sx + cw > w - PAGE_PAD_X {
                        sx = PAGE_PAD_X;
                        y += 36.0;
                    }
                    let play_meta = idlix_windows::store::scene_to_play_meta(&serde_json::to_value(sc).unwrap_or_default());
                    let title = sc.title.clone().unwrap_or_else(|| "Scene".into());
                    draw_button(
                        ctx,
                        state,
                        sx,
                        y,
                        cw - 26.0,
                        28.0,
                        &t_label,
                        rgba(0xf5, 0xc5, 0x18, 0.14),
                        rgba(0xf5, 0xc5, 0x18, 0.28),
                        GOLD,
                        Some(GOLD),
                        14.0,
                        &ctx.d2d.caption,
                        HitAction::PlayScene {
                            meta: Box::new(play_meta),
                            title,
                            position: sc.position,
                        },
                    );
                    draw_button(ctx, state, sx + cw - 24.0, y + 3.0, 22.0, 22.0, "×", SURFACE_ALT, ACCENT, TEXT_MUTED, None, 11.0, &ctx.d2d.caption, HitAction::RemoveScene(sc.scene_id.clone()));
                    sx += cw + 8.0;
                }
                y += 48.0;
            }

            if state.bookmarks.is_empty() {
                draw_text_centered(ctx.d2d, "No bookmarks in this folder yet.", &ctx.d2d.body, rect_f(PAGE_PAD_X, y + 24.0, w - PAGE_PAD_X * 2.0, 40.0), TEXT_MUTED);
                return y + 100.0;
            }
            let items: Vec<MediaItem> = state.bookmarks.iter().map(super::state::bookmark_to_media).collect();
            y = render_poster_grid(ctx, state, &items, y, w, |it| {
                Some(HitAction::RemoveBookmark {
                    content_type: it.content_type.clone(),
                    content_id: it.id.clone(),
                })
            });
        }
        LibTab::History => {
            if !state.recent_watched.is_empty() {
                draw_button(ctx, state, PAGE_PAD_X, y, 130.0, 30.0, "Clear History", SURFACE_ALT, ACCENT, TEXT_PRIMARY, Some(BORDER), 6.0, &ctx.d2d.caption, HitAction::ClearHistory);
                y += 46.0;
            } else {
                draw_text_centered(ctx.d2d, "No watch history yet.", &ctx.d2d.body, rect_f(PAGE_PAD_X, y + 40.0, w - PAGE_PAD_X * 2.0, 40.0), TEXT_MUTED);
                return y + 120.0;
            }
            let items: Vec<MediaItem> = state.recent_watched.iter().map(super::state::recent_to_media).collect();
            y = render_poster_grid(ctx, state, &items, y, w, |it| {
                Some(HitAction::RemoveHistory {
                    content_type: it.content_type.clone(),
                    slug_or_id: it.slug.clone().unwrap_or_else(|| it.id.clone()),
                })
            });
        }
        LibTab::Missing => {
            draw_button(ctx, state, PAGE_PAD_X, y, 148.0, 32.0, "+ Add Request", ACCENT, ACCENT_HOVER, TEXT_PRIMARY, None, 6.0, &ctx.d2d.caption, HitAction::AddMissingRequest);
            let check_lbl = if state.missing_check.checking { "Checking…" } else { "↻ Check Availability on IDLIX" };
            draw_button(ctx, state, PAGE_PAD_X + 160.0, y, 232.0, 32.0, check_lbl, SURFACE_ALT, rgba(0x36, 0x36, 0x3c, 1.0), TEXT_PRIMARY, Some(BORDER), 6.0, &ctx.d2d.caption, HitAction::CheckAllMissing);
            y += 48.0;

            let reqs = state.missing_requests.clone();
            if reqs.is_empty() {
                draw_text_centered(ctx.d2d, "Track movies or shows not yet on IDLIX.", &ctx.d2d.body, rect_f(PAGE_PAD_X, y + 40.0, w - PAGE_PAD_X * 2.0, 40.0), TEXT_MUTED);
                return y + 120.0;
            }
            for req in &reqs {
                let card_w = (w - PAGE_PAD_X * 2.0).max(320.0);
                let ch = 74.0;
                let r = rrect(PAGE_PAD_X, y, card_w, ch, 8.0);
                ctx.d2d.fill_rounded_rect(r, SURFACE);
                let found = req.status == "found";
                ctx.d2d.stroke_rounded_rect(r, if found { GREEN } else { BORDER }, 1.0);

                draw_text_vcenter(ctx.d2d, &truncate_chars(&req.title, 48), &ctx.d2d.body, rect_f(PAGE_PAD_X + 16.0, y + 10.0, card_w - 340.0, 24.0), TEXT_PRIMARY);
                let meta = format!(
                    "{}{}{}",
                    if req.content_type == "tv_series" { "TV Series" } else { "Movie" },
                    if req.year.is_empty() { String::new() } else { format!(" · {}", req.year) },
                    if req.note.is_empty() { String::new() } else { format!(" · {}", truncate_chars(&req.note, 36)) }
                );
                draw_text_vcenter(ctx.d2d, &meta, &ctx.d2d.caption, rect_f(PAGE_PAD_X + 16.0, y + 38.0, card_w - 340.0, 22.0), TEXT_MUTED);

                let badge_txt = if found { "Available Now!" } else { "Waiting" };
                let bx = PAGE_PAD_X + card_w - 318.0;
                ctx.d2d.fill_rounded_rect(rrect(bx, y + 24.0, 110.0, 26.0, 13.0), if found { rgba(0x46, 0xd3, 0x69, 0.2) } else { SURFACE_ALT });
                draw_text_centered(ctx.d2d, badge_txt, &ctx.d2d.badge, rect_f(bx, y + 24.0, 110.0, 26.0), if found { GREEN } else { TEXT_MUTED });

                let mut ax = bx + 118.0;
                if found {
                    if let Some(slug) = req.matched_slug.clone().filter(|s| !s.is_empty()) {
                        let ct = req.matched_type.clone().unwrap_or_else(|| req.content_type.clone());
                        draw_button(ctx, state, ax, y + 22.0, 96.0, 30.0, "Open Title →", GREEN, rgba(0x5a, 0xe4, 0x7c, 1.0), BG, None, 6.0, &ctx.d2d.badge, HitAction::OpenItem { content_type: ct, slug, id: String::new() });
                        ax += 104.0;
                    }
                } else {
                    draw_button(ctx, state, ax, y + 22.0, 76.0, 30.0, "Check", SURFACE_ALT, ACCENT, TEXT_PRIMARY, Some(BORDER), 6.0, &ctx.d2d.caption, HitAction::CheckOneMissing(req.id.clone()));
                    ax += 84.0;
                }
                draw_button(ctx, state, PAGE_PAD_X + card_w - 42.0, y + 22.0, 30.0, 30.0, "×", SURFACE_ALT, ACCENT, TEXT_MUTED, Some(BORDER), 6.0, &ctx.d2d.body, HitAction::RemoveMissing(req.id.clone()));
                let _ = ax;
                y += ch + 10.0;
            }
        }
    }
    y
}

// ---------------------------------------------------------------------------
// Search Results View
// ---------------------------------------------------------------------------

fn render_search_results(
    ctx: &mut RenderCtx<'_>,
    state: &mut AppState,
    query: &str,
    mut y: f32,
    w: f32,
) -> f32 {
    y += 18.0;
    draw_button(ctx, state, PAGE_PAD_X, y + 2.0, 86.0, 32.0, "← Back", SURFACE_ALT, rgba(0x36, 0x36, 0x3c, 1.0), TEXT_PRIMARY, Some(BORDER), 6.0, &ctx.d2d.caption, HitAction::GoBack);
    let title = if query.trim().is_empty() {
        "Search IDLIX".to_string()
    } else {
        format!("Results for \"{}\"", truncate_chars(query, 44))
    };
    draw_text_vcenter(ctx.d2d, &title, &ctx.d2d.heading, rect_f(PAGE_PAD_X + 102.0, y, w - PAGE_PAD_X * 2.0 - 102.0, 36.0), TEXT_PRIMARY);
    y += 48.0;

    // Filter pills
    let mut fx = PAGE_PAD_X;
    for (sf, lbl) in [
        (SearchFilter::All, "All"),
        (SearchFilter::Movies, "Movies"),
        (SearchFilter::TvShows, "TV Shows"),
    ] {
        let cw = draw_pill_chip(ctx, state, fx, y, lbl, state.search.filter == sf, 28.0, HitAction::SetSearchFilter(sf));
        fx += cw + 8.0;
    }
    y += 44.0;

    // Recent & Trending search chips
    let recent = state.search_history.clone();
    if !recent.is_empty() {
        let mut cx = PAGE_PAD_X;
        draw_text_vcenter(ctx.d2d, "Recent:", &ctx.d2d.badge, rect_f(cx, y + 3.0, 56.0, 22.0), TEXT_MUTED);
        cx += 56.0;
        for q in recent.iter().take(6) {
            let cw = draw_pill_chip(ctx, state, cx, y, q, false, 26.0, HitAction::RunSearchQuery(q.clone()));
            cx += cw + 6.0;
            if cx > w - PAGE_PAD_X - 80.0 {
                break;
            }
        }
        y += 38.0;
    }
    if let Some(tr) = state.search.trending.clone() {
        if !tr.trending.is_empty() {
            let mut cx = PAGE_PAD_X;
            draw_text_vcenter(ctx.d2d, "Trending:", &ctx.d2d.badge, rect_f(cx, y + 3.0, 66.0, 22.0), ACCENT);
            cx += 66.0;
            for q in tr.trending.iter().take(8) {
                let cw = draw_pill_chip(ctx, state, cx, y, q, false, 26.0, HitAction::RunSearchQuery(q.clone()));
                cx += cw + 6.0;
                if cx > w - PAGE_PAD_X - 80.0 {
                    break;
                }
            }
            y += 40.0;
        }
    }

    if state.search.loading {
        draw_text_centered(ctx.d2d, "Searching…", &ctx.d2d.body, rect_f(PAGE_PAD_X, y + 36.0, w - PAGE_PAD_X * 2.0, 40.0), TEXT_MUTED);
        return y + 120.0;
    }

    let filtered: Vec<MediaItem> = state
        .search
        .results
        .iter()
        .filter(|it| match state.search.filter {
            SearchFilter::All => true,
            SearchFilter::Movies => !it.is_series(),
            SearchFilter::TvShows => it.is_series(),
        })
        .cloned()
        .collect();

    if !filtered.is_empty() {
        y = render_poster_grid(ctx, state, &filtered, y, w, |_| None);
        y += 18.0;
    } else if !query.trim().is_empty() {
        draw_text_centered(ctx.d2d, "No matching titles found.", &ctx.d2d.body, rect_f(PAGE_PAD_X, y + 24.0, w - PAGE_PAD_X * 2.0, 36.0), TEXT_MUTED);
        y += 74.0;
    }

    // "+ Save '<q>' to Missing / Request List" card
    if !query.trim().is_empty() {
        let card_w = (w - PAGE_PAD_X * 2.0).max(320.0);
        let r = rrect(PAGE_PAD_X, y, card_w, 56.0, 8.0);
        ctx.d2d.fill_rounded_rect(r, SURFACE);
        ctx.d2d.stroke_rounded_rect(r, BORDER, 1.0);
        draw_text_vcenter(
            ctx.d2d,
            &format!("Can't find \"{}\"?", truncate_chars(query, 40)),
            &ctx.d2d.body,
            rect_f(PAGE_PAD_X + 18.0, y + 10.0, card_w - 320.0, 36.0),
            TEXT_SECONDARY,
        );
        draw_button(
            ctx,
            state,
            PAGE_PAD_X + card_w - 292.0,
            y + 12.0,
            274.0,
            32.0,
            &format!("+ Save '{}' to Missing / Request List", truncate_chars(query, 14)),
            ACCENT,
            ACCENT_HOVER,
            TEXT_PRIMARY,
            None,
            6.0,
            &ctx.d2d.caption,
            HitAction::SaveMissingFromSearch(query.to_string()),
        );
        y += 76.0;
    }
    y
}

// ---------------------------------------------------------------------------
// Detail View (Movie & Series)
// ---------------------------------------------------------------------------

fn render_detail(ctx: &mut RenderCtx<'_>, state: &mut AppState, mut y: f32, w: f32) -> f32 {
    if state.detail.loading && state.detail.item.is_none() {
        draw_button(ctx, state, PAGE_PAD_X, y + TOP_BAR_H + 16.0, 88.0, 32.0, "← Back", GLASS, GLASS_HOVER, TEXT_PRIMARY, Some(HAIRLINE), 16.0, &ctx.d2d.caption, HitAction::GoBack);
        draw_text_centered(ctx.d2d, "Loading details…", &ctx.d2d.subheading, rect_f(0.0, y + TOP_BAR_H + 120.0, w, 40.0), TEXT_MUTED);
        return y + TOP_BAR_H + 240.0;
    }
    let Some(item) = state.detail.item.clone() else {
        draw_button(ctx, state, PAGE_PAD_X, y + TOP_BAR_H + 16.0, 88.0, 32.0, "← Back", GLASS, GLASS_HOVER, TEXT_PRIMARY, Some(HAIRLINE), 16.0, &ctx.d2d.caption, HitAction::GoBack);
        let msg = state.detail.error.clone().unwrap_or_else(|| "Title not found.".into());
        draw_text_centered(ctx.d2d, &msg, &ctx.d2d.body, rect_f(PAGE_PAD_X, y + TOP_BAR_H + 120.0, w - PAGE_PAD_X * 2.0, 40.0), TEXT_SECONDARY);
        return y + TOP_BAR_H + 220.0;
    };

    // Full-bleed Apple TV Detail Hero (430px)
    let hero_h = 430.0;
    let hero_r = rect_f(0.0, y, w, hero_h);
    fill_rect(ctx.d2d, hero_r, BG);
    let hero_visible = is_band_visible(y, hero_h, state.client_h);
    if hero_visible {
        let _ = draw_tmdb_image(ctx, item.backdrop_path.as_deref().or(item.poster_path.as_deref()), ImageKind::Backdrop, hero_r, 0.0, true, 0.94);
    }
    ctx.d2d.draw_horizontal_gradient(rect_f(0.0, y, w * 0.70, hero_h), rgba(0x0b, 0x0b, 0x0d, 0.90), rgba(0x0b, 0x0b, 0x0d, 0.0));
    ctx.d2d.draw_vertical_gradient(rect_f(0.0, y + hero_h - 180.0, w, 180.0), rgba(0x0b, 0x0b, 0x0d, 0.0), BG);

    draw_button(ctx, state, PAGE_PAD_X, y + TOP_BAR_H + 16.0, 88.0, 32.0, "← Back", GLASS_HOVER, rgba(0xff, 0xff, 0xff, 0.24), TEXT_PRIMARY, Some(HAIRLINE), 16.0, &ctx.d2d.caption, HitAction::GoBack);

    let lx = PAGE_PAD_X;
    let mut ty = y + TOP_BAR_H + 68.0;
    let logo_r = rect_f(lx, ty, 300.0, 74.0);
    if !hero_visible || !draw_tmdb_image(ctx, item.logo_path.as_deref(), ImageKind::Logo, logo_r, 0.0, false, 1.0) {
        ctx.d2d.draw_text_clipped(&truncate_chars(item.display_title(), 44), &ctx.d2d.heading, rect_f(lx, ty + 14.0, w * 0.62, 54.0), TEXT_PRIMARY);
    }
    ty += 84.0;
    if let Some(tag) = item.tagline.as_deref().filter(|s| !s.trim().is_empty()) {
        draw_text_vcenter(ctx.d2d, &truncate_chars(tag.trim(), 90), &ctx.d2d.body, rect_f(lx, ty, w * 0.6, 26.0), TEXT_SECONDARY);
    }

    // Action buttons (Apple TV pill + circular icon buttons)
    let by = y + hero_h - 72.0;
    let mut bx = lx;
    let movie_prog = if !item.is_series() {
        ctx.store.get_progress(&item.content_type, &item.id)
    } else {
        None
    };
    let series_resume = if item.is_series() {
        let slug = item.slug.as_deref().unwrap_or("");
        ctx.store.list_continue_watching(24).into_iter().find(|p| p.series_slug.as_deref() == Some(slug))
    } else {
        None
    };

    let play_lbl = if !item.has_video && !item.is_series() {
        "Coming Soon".to_string()
    } else if let Some(p) = &movie_prog {
        format!("▶  Resume {}", format_mmss(p.position))
    } else if let Some(p) = &series_resume {
        format!("▶  Continue S{} E{}", p.season_number.unwrap_or(1), p.episode_number.unwrap_or(1))
    } else {
        "▶  Play".to_string()
    };
    draw_button(ctx, state, bx, by, 186.0, 42.0, &play_lbl, TEXT_PRIMARY, rgba(0xe8, 0xe8, 0xee, 1.0), BG, None, 21.0, &ctx.d2d.body, HitAction::DetailPlay { restart: false });
    bx += 198.0;
    if movie_prog.is_some() {
        draw_button(ctx, state, bx, by, 114.0, 42.0, "↺ Restart", GLASS_HOVER, rgba(0xff, 0xff, 0xff, 0.24), TEXT_PRIMARY, Some(HAIRLINE), 21.0, &ctx.d2d.caption, HitAction::DetailPlay { restart: true });
        bx += 126.0;
    }
    let in_wl = ctx.store.is_in_watchlist(&item.content_type, &item.id);
    draw_button(ctx, state, bx, by, 42.0, 42.0, if in_wl { "✓" } else { "+" }, if in_wl { rgba(0xff, 0xff, 0xff, 0.22) } else { GLASS }, GLASS_HOVER, TEXT_PRIMARY, Some(HAIRLINE), 21.0, &ctx.d2d.subheading, HitAction::DetailToggleWatchlist);
    bx += 52.0;
    let is_bm = ctx.store.is_bookmarked(&item.content_type, &item.id);
    draw_button(ctx, state, bx, by, 42.0, 42.0, if is_bm { "★" } else { "☆" }, GLASS, GLASS_HOVER, if is_bm { GOLD } else { TEXT_PRIMARY }, Some(if is_bm { GOLD } else { HAIRLINE }), 21.0, &ctx.d2d.body, HitAction::DetailBookmarkPicker);

    y += hero_h + 24.0;

    // 2-Column Metadata
    let avail = (w - PAGE_PAD_X * 2.0).max(400.0);
    let left_w = (avail * 0.62).max(280.0);
    let right_x = PAGE_PAD_X + left_w + 32.0;
    let right_w = (avail - left_w - 32.0).max(160.0);

    let mut ly = y;
    let mp = match_percent(item.vote_average);
    let meta_parts = [
        if mp > 0 { Some(format!("{mp}% Match")) } else { None },
        if item.vote_average > 0.0 { Some(format!("★ {:.1}", item.vote_average)) } else { None },
        { let yr = year_of(&item); (!yr.is_empty()).then_some(yr) },
        if item.is_series() {
            item.number_of_seasons.filter(|&n| n > 0).map(|n| format!("{n} Season{}", if n == 1 { "" } else { "s" }))
        } else {
            let rt = format_runtime(item.runtime); (!rt.is_empty()).then_some(rt)
        },
        item.quality.as_deref().map(short_quality).filter(|s| !s.is_empty()),
        item.status.clone().filter(|s| !s.is_empty()),
    ];
    let meta_line = meta_parts.into_iter().flatten().collect::<Vec<_>>().join("  ·  ");
    draw_text_vcenter(ctx.d2d, &meta_line, &ctx.d2d.caption, rect_f(PAGE_PAD_X, ly, left_w, 24.0), GREEN);
    ly += 30.0;
    if let Some(ov) = item.overview.as_deref().filter(|s| !s.trim().is_empty()) {
        let (_, oh) = measure_text(ctx.d2d, ov.trim(), &ctx.d2d.body, left_w);
        ctx.d2d.draw_text_clipped(ov.trim(), &ctx.d2d.body, rect_f(PAGE_PAD_X, ly, left_w, oh.max(60.0) + 12.0), TEXT_SECONDARY);
        ly += oh.max(60.0) + 18.0;
    }

    let mut ry = y;
    for (lbl, val) in [
        ("Genres", item.genres.iter().map(|g| g.name.as_str()).collect::<Vec<_>>().join(", ")),
        ("Cast", item.cast.iter().take(8).cloned().collect::<Vec<_>>().join(", ")),
        ("Director", item.director.iter().take(4).cloned().collect::<Vec<_>>().join(", ")),
        ("Country", item.country.clone().unwrap_or_default()),
        ("Language", item.original_language.clone().unwrap_or_default().to_ascii_uppercase()),
    ] {
        if val.trim().is_empty() {
            continue;
        }
        let line = format!("{lbl}: {val}");
        let (_, lh) = measure_text(ctx.d2d, &line, &ctx.d2d.caption, right_w);
        ctx.d2d.draw_text_clipped(&line, &ctx.d2d.caption, rect_f(right_x, ry, right_w, lh + 4.0), TEXT_MUTED);
        ry += lh + 10.0;
    }
    y = ly.max(ry) + 18.0;

    // Saga banners
    for col in &item.collections {
        let bw = (w - PAGE_PAD_X * 2.0).max(300.0);
        draw_button(
            ctx,
            state,
            PAGE_PAD_X,
            y,
            bw,
            40.0,
            &format!("✦ Part of {} — Explore Full Universe →", col.title),
            rgba(0xd5, 0x00, 0x32, 0.14),
            rgba(0xd5, 0x00, 0x32, 0.28),
            TEXT_PRIMARY,
            Some(ACCENT),
            8.0,
            &ctx.d2d.caption,
            HitAction::OpenCollection(col.slug.clone()),
        );
        y += 50.0;
    }

    // Saved Moments for this title
    let saved_scenes = if item.is_series() {
        ctx.store.list_scene_bookmarks(None, None, item.slug.as_deref(), None)
    } else {
        ctx.store.list_scene_bookmarks(Some(&item.content_type), Some(&item.id), None, None)
    };
    if !saved_scenes.is_empty() {
        draw_text_vcenter(ctx.d2d, "Saved Moments", &ctx.d2d.subheading, rect_f(PAGE_PAD_X, y, 260.0, 26.0), GOLD);
        y += 32.0;
        let mut sx = PAGE_PAD_X;
        for sc in saved_scenes.iter().take(12) {
            let lbl = format!("▶ {}{}", format_mmss(sc.position), if sc.label.is_empty() { String::new() } else { format!(" · {}", truncate_chars(&sc.label, 18)) });
            let (tw, _) = measure_text(ctx.d2d, &lbl, &ctx.d2d.caption, 280.0);
            let cw = tw + 46.0;
            if sx + cw > w - PAGE_PAD_X {
                sx = PAGE_PAD_X;
                y += 34.0;
            }
            let play_meta = idlix_windows::store::scene_to_play_meta(&serde_json::to_value(sc).unwrap_or_default());
            draw_button(ctx, state, sx, y, cw - 26.0, 28.0, &lbl, rgba(0xf5, 0xc5, 0x18, 0.14), rgba(0xf5, 0xc5, 0x18, 0.28), GOLD, Some(GOLD), 14.0, &ctx.d2d.caption, HitAction::PlayScene { meta: Box::new(play_meta), title: sc.title.clone().unwrap_or_default(), position: sc.position });
            draw_button(ctx, state, sx + cw - 24.0, y + 3.0, 22.0, 22.0, "×", SURFACE_ALT, ACCENT, TEXT_MUTED, None, 11.0, &ctx.d2d.caption, HitAction::RemoveScene(sc.scene_id.clone()));
            sx += cw + 8.0;
        }
        y += 46.0;
    }

    // Series Episodes
    if item.is_series() && !item.seasons.is_empty() {
        draw_text_vcenter(ctx.d2d, "Episodes", &ctx.d2d.subheading, rect_f(PAGE_PAD_X, y, 200.0, 30.0), TEXT_PRIMARY);
        let episodes = state.detail.season_info.as_ref().map(|s| s.episodes.clone()).unwrap_or_default();
        let grid_mode = state.detail.episode_grid_mode.unwrap_or(episodes.len() >= 16);
        draw_button(ctx, state, w - PAGE_PAD_X - 126.0, y, 58.0, 28.0, "List", if !grid_mode { ACCENT } else { SURFACE_ALT }, ACCENT_HOVER, TEXT_PRIMARY, Some(BORDER), 6.0, &ctx.d2d.caption, HitAction::ToggleEpisodeViewMode(false));
        draw_button(ctx, state, w - PAGE_PAD_X - 62.0, y, 58.0, 28.0, "Grid", if grid_mode { ACCENT } else { SURFACE_ALT }, ACCENT_HOVER, TEXT_PRIMARY, Some(BORDER), 6.0, &ctx.d2d.caption, HitAction::ToggleEpisodeViewMode(true));
        y += 38.0;

        let mut sx = PAGE_PAD_X;
        for s in &item.seasons {
            let num = s.number();
            let lbl = if num == 0 { "Specials".into() } else { format!("Season {num}") };
            let cw = draw_pill_chip(ctx, state, sx, y, &lbl, state.detail.selected_season == num, 28.0, HitAction::SelectSeason(num));
            sx += cw + 8.0;
            if sx > w - PAGE_PAD_X - 100.0 {
                sx = PAGE_PAD_X;
                y += 35.0;
            }
        }
        y += 42.0;

        if state.detail.season_loading {
            draw_text_vcenter(ctx.d2d, "Loading episodes…", &ctx.d2d.body, rect_f(PAGE_PAD_X, y, 300.0, 36.0), TEXT_MUTED);
            y += 50.0;
        } else if grid_mode {
            let bw = 64.0;
            let bh = 38.0;
            let gap = 10.0;
            let per_row = (((w - PAGE_PAD_X * 2.0) + gap) / (bw + gap)).floor().max(1.0) as usize;
            for (i, ep) in episodes.iter().enumerate() {
                let c = i % per_row;
                let r = i / per_row;
                let x = PAGE_PAD_X + c as f32 * (bw + gap);
                let ry = y + r as f32 * (bh + gap);
                let watched = ctx.store.is_watched("episode", &ep.id);
                let num = ep.episode_number.unwrap_or(i as i64 + 1);
                let lbl = if watched { format!("{num} ✓") } else { num.to_string() };
                draw_button(
                    ctx,
                    state,
                    x,
                    ry,
                    bw,
                    bh,
                    &lbl,
                    if watched { rgba(0x46, 0xd3, 0x69, 0.2) } else { SURFACE_ALT },
                    ACCENT,
                    if watched { GREEN } else { TEXT_PRIMARY },
                    Some(if watched { GREEN } else { BORDER }),
                    6.0,
                    &ctx.d2d.caption,
                    HitAction::PlaySeasonEpisode { index: i },
                );
            }
            let rows = (episodes.len() + per_row - 1) / per_row;
            y += rows as f32 * (bh + gap) + 22.0;
        } else {
            let rw = (w - PAGE_PAD_X * 2.0).max(320.0);
            let rh = 96.0;
            let s_num = state.detail.selected_season;
            for (i, ep) in episodes.iter().enumerate() {
                if y + rh <= TOP_BAR_H - 4.0 || y >= state.client_h + 4.0 {
                    y += rh + 10.0;
                    continue;
                }
                let play_act = HitAction::PlaySeasonEpisode { index: i };
                let hovered = state.hovered_target.as_ref() == Some(&play_act);
                let card_r = rrect(PAGE_PAD_X, y, rw, rh, 12.0);
                ctx.d2d.fill_rounded_rect(card_r, if hovered { SURFACE_ALT } else { SURFACE });
                ctx.d2d.stroke_rounded_rect(card_r, if hovered { FOCUS_RING } else { HAIRLINE }, 1.0);

                let thumb_r = rect_f(PAGE_PAD_X + 10.0, y + 10.0, 134.0, 76.0);
                let _ = draw_tmdb_image(ctx, ep.still_path.as_deref().or(item.backdrop_path.as_deref()), ImageKind::Still, thumb_r, 8.0, true, 1.0);
                if let Some(prog) = ctx.store.get_progress("episode", &ep.id) {
                    let frac = prog.fraction() as f32;
                    fill_rect(ctx.d2d, rect_f(thumb_r.left, thumb_r.bottom - 5.0, 134.0, 4.0), rgba(0xff, 0xff, 0xff, 0.25));
                    fill_rect(ctx.d2d, rect_f(thumb_r.left, thumb_r.bottom - 5.0, 134.0 * frac, 4.0), ACCENT);
                }

                let ep_num = ep.episode_number.unwrap_or(i as i64 + 1);
                let tx = PAGE_PAD_X + 158.0;
                let tw = rw - 220.0;
                draw_text_vcenter(ctx.d2d, &format!("{ep_num}. {}", truncate_chars(&ep.name, 52)), &ctx.d2d.body, rect_f(tx, y + 10.0, tw, 24.0), TEXT_PRIMARY);
                let rt = format_runtime(ep.runtime);
                let watched = ctx.store.is_watched("episode", &ep.id);
                let sub = format!(
                    "{}{}{}",
                    if ep.has_video { "" } else { "Coming Soon · " },
                    rt,
                    if watched { "  ·  Watched" } else { "" }
                );
                if !sub.trim().is_empty() {
                    draw_text_vcenter(ctx.d2d, sub.trim(), &ctx.d2d.badge, rect_f(tx, y + 36.0, tw, 18.0), if watched { GREEN } else { TEXT_MUTED });
                }
                if let Some(ov) = ep.overview.as_deref().filter(|s| !s.trim().is_empty()) {
                    draw_text_vcenter(ctx.d2d, &truncate_chars(ov.trim(), 120), &ctx.d2d.caption, rect_f(tx, y + 56.0, tw, 28.0), TEXT_SECONDARY);
                }
                state.add_hit(rect_f(PAGE_PAD_X, y, rw - 54.0, rh), play_act);

                draw_button(
                    ctx,
                    state,
                    PAGE_PAD_X + rw - 44.0,
                    y + 32.0,
                    32.0,
                    32.0,
                    if watched { "✓" } else { "○" },
                    if watched { rgba(0x46, 0xd3, 0x69, 0.2) } else { SURFACE_ALT },
                    ACCENT,
                    if watched { GREEN } else { TEXT_MUTED },
                    Some(if watched { GREEN } else { BORDER }),
                    16.0,
                    &ctx.d2d.body,
                    HitAction::ToggleEpisodeWatched {
                        episode_id: ep.id.clone(),
                        season_number: s_num,
                        episode_number: ep_num,
                    },
                );
                y += rh + 10.0;
            }
            y += 16.0;
        }
    }

    // More Like This
    let related = state.detail.related.clone();
    if !related.is_empty() {
        draw_text_vcenter(ctx.d2d, "More Like This", &ctx.d2d.subheading, rect_f(PAGE_PAD_X, y, 280.0, 28.0), TEXT_PRIMARY);
        y += 38.0;
        y = render_poster_grid(ctx, state, &related, y, w, |_| None);
    }
    y
}

// ---------------------------------------------------------------------------
// Player Overlay (Top Slim Bar + Loading/Error Panel)
// ---------------------------------------------------------------------------

fn render_player_overlay(
    ctx: &RenderCtx<'_>,
    state: &mut AppState,
    ov: &PlayerOverlayState,
) {
    let w = state.client_w.max(320.0);
    let h = state.client_h.max(240.0);

    // Slim top control bar when not fullscreen
    if !state.is_fullscreen {
        fill_rect(ctx.d2d, rect_f(0.0, 0.0, w, PLAYER_BAR_H), rgba(0x0c, 0x0c, 0x0f, 1.0));
        fill_rect(ctx.d2d, rect_f(0.0, PLAYER_BAR_H - 1.0, w, 1.0), BORDER);

        draw_button(ctx, state, 12.0, 7.0, 82.0, 30.0, "← Back", SURFACE_ALT, ACCENT, TEXT_PRIMARY, Some(BORDER), 6.0, &ctx.d2d.caption, HitAction::PlayerLeave);
        draw_button(ctx, state, 100.0, 7.0, 92.0, 30.0, "Episodes (E)", SURFACE_ALT, ACCENT, TEXT_PRIMARY, Some(BORDER), 6.0, &ctx.d2d.caption, HitAction::PlayerEpisodes);
        draw_text_vcenter(ctx.d2d, &truncate_chars(&state.player_title, 48), &ctx.d2d.caption, rect_f(198.0, 7.0, (w - 720.0).max(100.0), 30.0), TEXT_PRIMARY);

        let mut rx = w - WIN_CONTROLS_W - 18.0;
        rx -= 36.0;
        draw_button(ctx, state, rx, 7.0, 34.0, 30.0, "⛶", SURFACE_ALT, ACCENT, TEXT_PRIMARY, Some(BORDER), 6.0, &ctx.d2d.body, HitAction::PlayerToggleFullscreen);
        rx -= 104.0;
        draw_button(ctx, state, rx, 7.0, 96.0, 30.0, "☆ Scene", SURFACE_ALT, rgba(0xf5, 0xc5, 0x18, 0.24), GOLD, Some(BORDER), 6.0, &ctx.d2d.caption, HitAction::PlayerBookmarkScene);

        if ov.active_quality > 0 {
            rx -= 64.0;
            ctx.d2d.fill_rounded_rect(rrect(rx, 11.0, 56.0, 22.0, 4.0), SURFACE_ALT);
            draw_text_centered(ctx.d2d, &format!("{}p", ov.active_quality), &ctx.d2d.badge, rect_f(rx, 11.0, 56.0, 22.0), GREEN);
        }
        if ov.skip_intro_visible {
            rx -= 118.0;
            draw_button(ctx, state, rx, 7.0, 110.0, 30.0, "Skip Intro »", ACCENT, ACCENT_HOVER, TEXT_PRIMARY, None, 6.0, &ctx.d2d.caption, HitAction::PlayerSkipIntro);
        }
        if ov.skip_outro_visible {
            rx -= 118.0;
            draw_button(ctx, state, rx, 7.0, 110.0, 30.0, "Skip Outro (N)", ACCENT, ACCENT_HOVER, TEXT_PRIMARY, None, 6.0, &ctx.d2d.caption, HitAction::PlayerSkipOutro);
        }
        if let Some(next_title) = &ov.up_next_text {
            let lbl = format!("Next: {} ({}s)", truncate_chars(next_title, 18), ov.up_next_countdown);
            let (tw, _) = measure_text(ctx.d2d, &lbl, &ctx.d2d.caption, 260.0);
            let bw = tw + 20.0;
            rx -= bw + 34.0;
            draw_button(ctx, state, rx, 7.0, bw, 30.0, &lbl, GREEN, rgba(0x5e, 0xe8, 0x82, 1.0), BG, None, 6.0, &ctx.d2d.caption, HitAction::PlayerPlayUpNext);
            draw_button(ctx, state, rx + bw + 4.0, 7.0, 24.0, 30.0, "×", SURFACE_ALT, ACCENT, TEXT_MUTED, None, 6.0, &ctx.d2d.caption, HitAction::PlayerDismissUpNext);
        }

        // Integrated Windows minimize / maximize-restore / close controls
        render_window_controls(ctx, state, w, PLAYER_BAR_H);
    }

    if ov.drawer_open {
        let drawer_top = if state.is_fullscreen { 0.0 } else { PLAYER_BAR_H };
        let drawer_h = (h - drawer_top).max(1.0);
        let dw = 360.0_f32.min(w * 0.42);
        let dx = w - dw;
        fill_rect(ctx.d2d, rect_f(dx, drawer_top, dw, drawer_h), rgba(0x11, 0x11, 0x16, 0.97));
        fill_rect(ctx.d2d, rect_f(dx, drawer_top, 1.0, drawer_h), BORDER);
        let header = if ov.series_title.trim().is_empty() {
            "Episodes".to_string()
        } else {
            truncate_chars(ov.series_title.trim(), 26)
        };
        draw_text_vcenter(ctx.d2d, &header, &ctx.d2d.subheading, rect_f(dx + 16.0, drawer_top + 12.0, dw - 90.0, 30.0), TEXT_PRIMARY);
        draw_button(ctx, state, dx + dw - 82.0, drawer_top + 10.0, 66.0, 30.0, if ov.auto_next { "Auto: On" } else { "Auto: Off" }, SURFACE_ALT, ACCENT, TEXT_PRIMARY, Some(BORDER), 5.0, &ctx.d2d.caption, HitAction::PlayerToggleAutoNext);

        let mut content_y = drawer_top + 54.0;
        if !ov.seasons.is_empty() {
            let chip_h = 26.0;
            let gap = 6.0;
            let mut cx = dx + 12.0;
            let mut cy = content_y;
            for season in &ov.seasons {
                let label = match season.episode_count {
                    Some(n) if n > 0 => format!("{} ({n})", season.label),
                    _ => season.label.clone(),
                };
                let (tw, _) = measure_text(ctx.d2d, &label, &ctx.d2d.caption, 160.0);
                let cw = (tw + 22.0).max(54.0);
                if cx + cw > dx + dw - 12.0 && cx > dx + 12.0 {
                    cx = dx + 12.0;
                    cy += chip_h + gap;
                }
                draw_pill_chip(
                    ctx,
                    state,
                    cx,
                    cy,
                    &label,
                    season.number == ov.drawer_season,
                    chip_h,
                    HitAction::PlayerSeason(season.number),
                );
                cx += cw + gap;
            }
            content_y = cy + chip_h + 10.0;
        }

        if ov.season_loading {
            let msg = format!("Loading Season {} episodes…", ov.drawer_season);
            draw_text_vcenter(ctx.d2d, &msg, &ctx.d2d.body, rect_f(dx + 16.0, content_y + 4.0, dw - 32.0, 30.0), TEXT_MUTED);
        } else if let Some(err) = ov.season_error.as_deref() {
            draw_text_vcenter(ctx.d2d, &truncate_chars(err, 56), &ctx.d2d.caption, rect_f(dx + 16.0, content_y + 4.0, dw - 32.0, 48.0), ACCENT);
        } else if ov.episodes.is_empty() {
            draw_text_vcenter(ctx.d2d, "No episodes available in this season.", &ctx.d2d.caption, rect_f(dx + 16.0, content_y + 4.0, dw - 32.0, 36.0), TEXT_MUTED);
        } else {
            let max_rows = ((h - content_y - 8.0) / 50.0).max(0.0) as usize;
            for (i, (title, playable, _watched)) in ov.episodes.iter().enumerate().take(max_rows) {
                let y = content_y + i as f32 * 50.0;
                let label = format!("{}{} {}", if i == ov.current_episode { "▶ " } else { "" }, i + 1, truncate_chars(title, 27));
                draw_button(ctx, state, dx + 12.0, y, dw - 24.0, 42.0, &label, if i == ov.current_episode { rgba(0xd5, 0, 0x32, 0.22) } else { SURFACE_ALT }, ACCENT, if *playable { TEXT_PRIMARY } else { TEXT_MUTED }, Some(BORDER), 6.0, &ctx.d2d.caption, HitAction::PlayerEpisode(i));
            }
        }
    }

    // Loading / Error Direct2D overlay (visible while child mpv HWND is parked)
    let show_status = ov.loading || !ov.error_text.is_empty();
    if show_status {
        let top = if state.is_fullscreen { 0.0 } else { PLAYER_BAR_H };
        fill_rect(ctx.d2d, rect_f(0.0, top, w, h - top), rgba(0x0a, 0x0a, 0x0d, 1.0));
        let cy = top + (h - top) * 0.5;
        if !ov.error_text.is_empty() {
            draw_text_centered(ctx.d2d, "Playback Error", &ctx.d2d.subheading, rect_f(PAGE_PAD_X, cy - 86.0, w - PAGE_PAD_X * 2.0, 32.0), ACCENT);
            draw_text_centered(ctx.d2d, &truncate_chars(&ov.error_text, 220), &ctx.d2d.body, rect_f(PAGE_PAD_X, cy - 42.0, w - PAGE_PAD_X * 2.0, 56.0), TEXT_SECONDARY);
            draw_button(ctx, state, w * 0.5 - 118.0, cy + 28.0, 110.0, 38.0, "Retry", ACCENT, ACCENT_HOVER, TEXT_PRIMARY, None, 6.0, &ctx.d2d.body, HitAction::PlayerRetry);
            draw_button(ctx, state, w * 0.5 + 8.0, cy + 28.0, 110.0, 38.0, "Back", SURFACE_ALT, rgba(0x36, 0x36, 0x3c, 1.0), TEXT_PRIMARY, Some(BORDER), 6.0, &ctx.d2d.body, HitAction::PlayerLeave);
        } else {
            let card_w = (w - PAGE_PAD_X * 2.0).clamp(320.0, 500.0);
            let card_h = 224.0;
            let cx = (w - card_w) * 0.5;
            let cy_top = cy - card_h * 0.5;
            let card = rrect(cx, cy_top, card_w, card_h, 12.0);
            ctx.d2d.fill_rounded_rect(card, SURFACE);
            ctx.d2d.stroke_rounded_rect(card, BORDER, 1.0);

            // Subtle centered accent bar at top of loading card
            ctx.d2d
                .fill_rounded_rect(rrect(w * 0.5 - 22.0, cy_top + 22.0, 44.0, 3.0, 1.5), ACCENT);

            let inner_x = cx + 24.0;
            let inner_w = (card_w - 48.0).max(160.0);
            let mut ty = cy_top + 40.0;

            let title = state.player_title.trim();
            if !title.is_empty() {
                draw_text_centered(
                    ctx.d2d,
                    &truncate_chars(title, 54),
                    &ctx.d2d.caption,
                    rect_f(inner_x, ty, inner_w, 22.0),
                    TEXT_SECONDARY,
                );
                ty += 28.0;
            } else {
                ty += 12.0;
            }

            let msg = if ov.status_text.trim().is_empty() {
                "Preparing playback…"
            } else {
                ov.status_text.trim()
            };
            draw_text_centered(
                ctx.d2d,
                &truncate_chars(msg, 46),
                &ctx.d2d.subheading,
                rect_f(inner_x, ty, inner_w, 32.0),
                TEXT_PRIMARY,
            );
            ty += 38.0;

            if let Some(detail) = ov
                .status_detail
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                draw_text_centered(
                    ctx.d2d,
                    &truncate_chars(detail, 72),
                    &ctx.d2d.caption,
                    rect_f(inner_x, ty, inner_w, 22.0),
                    TEXT_MUTED,
                );
            }

            draw_button(
                ctx,
                state,
                w * 0.5 - 58.0,
                cy_top + card_h - 56.0,
                116.0,
                34.0,
                "Cancel",
                SURFACE_ALT,
                ACCENT,
                TEXT_PRIMARY,
                Some(BORDER),
                6.0,
                &ctx.d2d.caption,
                HitAction::PlayerLeave,
            );
        }
    }
}
