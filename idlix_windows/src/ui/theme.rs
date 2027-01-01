#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use windows::core::{w, Result};
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
    D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_BRUSH_PROPERTIES,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_BRUSH_PROPERTIES,
    D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_GAMMA_2_2,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteFontFace, IDWriteTextFormat,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_GLYPH_METRICS,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{AddFontResourceExW, RemoveFontResourceExW, FR_PRIVATE};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

pub const BG: D2D1_COLOR_F = color(0x0b, 0x0b, 0x0d);
pub const SURFACE: D2D1_COLOR_F = color(0x15, 0x15, 0x18);
pub const SURFACE_ALT: D2D1_COLOR_F = color(0x1f, 0x1f, 0x24);
pub const BORDER: D2D1_COLOR_F = color(0x27, 0x27, 0x2c);
pub const GLASS: D2D1_COLOR_F = rgba(0xff, 0xff, 0xff, 0.08);
pub const GLASS_HOVER: D2D1_COLOR_F = rgba(0xff, 0xff, 0xff, 0.16);
pub const HAIRLINE: D2D1_COLOR_F = rgba(0xff, 0xff, 0xff, 0.10);
pub const FOCUS_RING: D2D1_COLOR_F = rgba(0xff, 0xff, 0xff, 0.85);
pub const ACCENT: D2D1_COLOR_F = color(0xd5, 0x00, 0x32);
pub const ACCENT_HOVER: D2D1_COLOR_F = color(0xee, 0x17, 0x49);
pub const TEXT_PRIMARY: D2D1_COLOR_F = color(0xfa, 0xfa, 0xfa);
pub const TEXT_SECONDARY: D2D1_COLOR_F = color(0xb8, 0xb8, 0xbf);
pub const TEXT_MUTED: D2D1_COLOR_F = color(0x7e, 0x7e, 0x87);
pub const GREEN: D2D1_COLOR_F = color(0x46, 0xd3, 0x69);
pub const GOLD: D2D1_COLOR_F = color(0xf5, 0xc5, 0x18);

const fn color(r: u8, g: u8, b: u8) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: 1.0,
    }
}

pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

pub const fn colorref(c: D2D1_COLOR_F) -> COLORREF {
    COLORREF(
        ((c.r * 255.0) as u32) | (((c.g * 255.0) as u32) << 8) | (((c.b * 255.0) as u32) << 16),
    )
}

fn pack_color_key(c: D2D1_COLOR_F) -> u32 {
    let ch = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    (ch(c.r) << 24) | (ch(c.g) << 16) | (ch(c.b) << 8) | ch(c.a)
}

/// Compute a centered aspect-fill (cover) source rect inside a bitmap of size
/// `(src_w, src_h)` for a destination rectangle of size `(dst_w, dst_h)`.
pub fn compute_cover_source_rect(src_w: f32, src_h: f32, dst_w: f32, dst_h: f32) -> D2D_RECT_F {
    if src_w <= 0.0 || src_h <= 0.0 || dst_w <= 0.0 || dst_h <= 0.0 {
        return D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: src_w.max(0.0),
            bottom: src_h.max(0.0),
        };
    }
    let src_aspect = src_w / src_h;
    let dst_aspect = dst_w / dst_h;
    if src_aspect > dst_aspect {
        let crop_w = src_h * dst_aspect;
        let left = (src_w - crop_w) * 0.5;
        D2D_RECT_F {
            left,
            top: 0.0,
            right: left + crop_w,
            bottom: src_h,
        }
    } else {
        let crop_h = src_w / dst_aspect;
        let top = (src_h - crop_h) * 0.5;
        D2D_RECT_F {
            left: 0.0,
            top,
            right: src_w,
            bottom: top + crop_h,
        }
    }
}

pub struct FontRegistrar(Vec<Vec<u16>>);

impl FontRegistrar {
    pub fn new() -> Self {
        let mut roots = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                roots.push(dir.join("assets/fonts"));
            }
        }
        roots.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/fonts"));
        let mut registered = Vec::new();
        for root in roots {
            for face in ["Regular", "SemiBold", "Bold"] {
                let path = root.join(format!("PlusJakartaSans-{face}.ttf"));
                if !path.is_file() {
                    continue;
                }
                let wide: Vec<u16> = path
                    .to_string_lossy()
                    .encode_utf16()
                    .chain(Some(0))
                    .collect();
                if unsafe {
                    AddFontResourceExW(windows::core::PCWSTR(wide.as_ptr()), FR_PRIVATE, None)
                } != 0
                {
                    registered.push(wide);
                }
            }
        }
        Self(registered)
    }
}

impl Default for FontRegistrar {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for FontRegistrar {
    fn drop(&mut self) {
        for path in &self.0 {
            unsafe {
                let _ =
                    RemoveFontResourceExW(windows::core::PCWSTR(path.as_ptr()), FR_PRIVATE.0, None);
            }
        }
    }
}

pub fn enable_dark_titlebar(hwnd: HWND) {
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE,
    };
    unsafe {
        let enabled = 1u32;
        if DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &enabled as *const _ as _,
            4,
        )
        .is_err()
        {
            let _ =
                DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(19), &enabled as *const _ as _, 4);
        }
    }
}

/// Extend DWM frame 1px into the top of the client area so a borderless
/// `WS_OVERLAPPEDWINDOW` (with custom `WM_NCCALCSIZE`) preserves Windows 11
/// rounded corners, drop shadow, and Aero Snap animations.
pub fn extend_frame_into_client(hwnd: HWND) {
    use windows::Win32::Graphics::Dwm::DwmExtendFrameIntoClientArea;
    use windows::Win32::UI::Controls::MARGINS;
    unsafe {
        let margins = MARGINS {
            cxLeftWidth: 0,
            cxRightWidth: 0,
            cyTopHeight: 1,
            cyBottomHeight: 0,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
    }
}

pub struct D2DResources {
    pub factory: ID2D1Factory,
    pub write: IDWriteFactory,
    pub target: Option<ID2D1HwndRenderTarget>,
    low_ram: bool,
    brush_cache: RefCell<HashMap<u32, ID2D1SolidColorBrush>>,
    pub brand: IDWriteTextFormat,
    pub heading: IDWriteTextFormat,
    pub subheading: IDWriteTextFormat,
    pub body: IDWriteTextFormat,
    pub caption: IDWriteTextFormat,
    pub badge: IDWriteTextFormat,
    pub rank_numeral: IDWriteTextFormat,
}

impl D2DResources {
    pub fn new(low_ram: bool) -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let brand = write.CreateTextFormat(
                w!("Plus Jakarta Sans"),
                None,
                DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                30.0,
                w!("en-us"),
            )?;
            let heading = write.CreateTextFormat(
                w!("Plus Jakarta Sans"),
                None,
                DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                28.0,
                w!("en-us"),
            )?;
            let subheading = write.CreateTextFormat(
                w!("Plus Jakarta Sans"),
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                20.0,
                w!("en-us"),
            )?;
            let body = write.CreateTextFormat(
                w!("Plus Jakarta Sans"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                16.0,
                w!("en-us"),
            )?;
            let caption = write.CreateTextFormat(
                w!("Plus Jakarta Sans"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                13.0,
                w!("en-us"),
            )?;
            let badge = write.CreateTextFormat(
                w!("Plus Jakarta Sans"),
                None,
                DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                12.0,
                w!("en-us"),
            )?;
            let rank_numeral = write.CreateTextFormat(
                w!("Plus Jakarta Sans"),
                None,
                DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                96.0,
                w!("en-us"),
            )?;
            Ok(Self {
                factory,
                write,
                target: None,
                low_ram,
                brush_cache: RefCell::new(HashMap::new()),
                brand,
                heading,
                subheading,
                body,
                caption,
                badge,
                rank_numeral,
            })
        }
    }

    pub fn ensure_target(&mut self, hwnd: HWND) -> Result<()> {
        if self.target.is_some() {
            return Ok(());
        }
        let mut rect = RECT::default();
        unsafe {
            GetClientRect(hwnd, &mut rect)?;
        }
        let props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U {
                width: (rect.right - rect.left).max(1) as u32,
                height: (rect.bottom - rect.top).max(1) as u32,
            },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let base = D2D1_RENDER_TARGET_PROPERTIES {
            // Always use hardware Direct2D (with automatic software fallback and
            // vsync via D2D1_PRESENT_OPTIONS_NONE) to avoid hover flickering.
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT::default(),
            // Use 96 DPI so Direct2D DIPs match physical pixels returned by
            // GetClientRect / WM_SIZE / mouse input under PerMonitorV2.
            dpiX: 96.0,
            dpiY: 96.0,
            usage: Default::default(),
            minLevel: Default::default(),
        };
        self.brush_cache.get_mut().clear();
        self.target = Some(unsafe { self.factory.CreateHwndRenderTarget(&base, &props)? });
        Ok(())
    }

    pub fn low_ram(&self) -> bool {
        self.low_ram
    }

    pub fn set_low_ram_mode(&mut self, low_ram: bool) {
        if self.low_ram != low_ram {
            self.low_ram = low_ram;
            self.discard_target();
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        if let Some(target) = &self.target {
            unsafe {
                target.Resize(&D2D_SIZE_U {
                    width: width.max(1),
                    height: height.max(1),
                })?;
            }
        }
        Ok(())
    }

    /// Release the render target and all cached device-dependent brushes
    /// (call on minimize / `D2DERR_RECREATE_TARGET` to reclaim GPU/RAM).
    pub fn discard_target(&mut self) {
        self.brush_cache.get_mut().clear();
        self.target = None;
    }

    fn solid_brush(
        &self,
        target: &ID2D1HwndRenderTarget,
        color: D2D1_COLOR_F,
    ) -> Option<ID2D1SolidColorBrush> {
        let key = pack_color_key(color);
        if let Some(b) = self.brush_cache.borrow().get(&key) {
            return Some(b.clone());
        }
        let brush = unsafe { target.CreateSolidColorBrush(&color, None).ok()? };
        let mut cache = self.brush_cache.borrow_mut();
        if cache.len() >= 128 {
            cache.clear();
        }
        cache.insert(key, brush.clone());
        Some(brush)
    }

    pub fn fill_rounded_rect(&self, rect: D2D1_ROUNDED_RECT, color: D2D1_COLOR_F) {
        if let Some(t) = &self.target {
            if let Some(b) = self.solid_brush(t, color) {
                unsafe {
                    t.FillRoundedRectangle(&rect, &b);
                }
            }
        }
    }

    pub fn stroke_rounded_rect(&self, rect: D2D1_ROUNDED_RECT, color: D2D1_COLOR_F, width: f32) {
        if let Some(t) = &self.target {
            if let Some(b) = self.solid_brush(t, color) {
                unsafe {
                    t.DrawRoundedRectangle(&rect, &b, width, None);
                }
            }
        }
    }

    pub fn draw_line(
        &self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: D2D1_COLOR_F,
        width: f32,
    ) {
        if let Some(t) = &self.target {
            if let Some(b) = self.solid_brush(t, color) {
                let mut pts = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES::default();
                pts.startPoint.X = x0;
                pts.startPoint.Y = y0;
                pts.endPoint.X = x1;
                pts.endPoint.Y = y1;
                unsafe {
                    t.DrawLine(pts.startPoint, pts.endPoint, &b, width, None);
                }
            }
        }
    }

    pub fn stroke_rect(&self, rect: D2D_RECT_F, color: D2D1_COLOR_F, width: f32) {
        if let Some(t) = &self.target {
            if let Some(b) = self.solid_brush(t, color) {
                unsafe {
                    t.DrawRectangle(&rect, &b, width, None);
                }
            }
        }
    }

    pub fn draw_text_clipped(
        &self,
        text: &str,
        format: &IDWriteTextFormat,
        rect: D2D_RECT_F,
        color: D2D1_COLOR_F,
    ) {
        if let Some(t) = &self.target {
            if let Some(b) = self.solid_brush(t, color) {
                let wide: Vec<u16> = text.encode_utf16().collect();
                unsafe {
                    t.DrawText(
                        &wide,
                        format,
                        &rect,
                        &b,
                        Default::default(),
                        Default::default(),
                    );
                }
            }
        }
    }

    fn draw_linear_gradient(
        &self,
        rect: D2D_RECT_F,
        start_x: f32,
        start_y: f32,
        end_x: f32,
        end_y: f32,
        start_color: D2D1_COLOR_F,
        end_color: D2D1_COLOR_F,
    ) {
        let Some(t) = &self.target else {
            return;
        };
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return;
        }
        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: start_color,
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: end_color,
            },
        ];
        unsafe {
            let Ok(collection) =
                t.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
            else {
                return;
            };
            let mut props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES::default();
            props.startPoint.X = start_x;
            props.startPoint.Y = start_y;
            props.endPoint.X = end_x;
            props.endPoint.Y = end_y;
            if let Ok(brush) = t.CreateLinearGradientBrush(&props, None, &collection) {
                t.FillRectangle(&rect, &brush);
            }
        }
    }

    pub fn draw_vertical_gradient(
        &self,
        rect: D2D_RECT_F,
        top: D2D1_COLOR_F,
        bottom: D2D1_COLOR_F,
    ) {
        self.draw_linear_gradient(
            rect, rect.left, rect.top, rect.left, rect.bottom, top, bottom,
        );
    }

    pub fn draw_horizontal_gradient(
        &self,
        rect: D2D_RECT_F,
        left: D2D1_COLOR_F,
        right: D2D1_COLOR_F,
    ) {
        self.draw_linear_gradient(
            rect, rect.left, rect.top, rect.right, rect.top, left, right,
        );
    }

    /// Upload premultiplied BGRA8 pixel bytes into a device-dependent `ID2D1Bitmap`.
    pub fn upload_bgra_bitmap(
        &self,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> std::result::Result<ID2D1Bitmap, String> {
        if width == 0 || height == 0 {
            return Err("bitmap dimensions must be non-zero".into());
        }
        let pitch = width
            .checked_mul(4)
            .ok_or_else(|| "bitmap pitch overflow".to_string())?;
        let required = (pitch as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| "bitmap byte size overflow".to_string())?;
        if pixels.len() < required {
            return Err(format!(
                "bitmap buffer too small: got {} bytes, need {required}",
                pixels.len()
            ));
        }
        let target = self
            .target
            .as_ref()
            .ok_or_else(|| "render target is not initialized".to_string())?;
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        unsafe {
            target
                .CreateBitmap(
                    D2D_SIZE_U { width, height },
                    Some(pixels.as_ptr() as *const _),
                    pitch,
                    &props,
                )
                .map_err(|e| format!("CreateBitmap failed: {e}"))
        }
    }

    /// Draw a bitmap scaled with aspect-fill (cover) and clipped strictly to `dest`.
    pub fn draw_bitmap_clipped(&self, bitmap: &ID2D1Bitmap, dest: D2D_RECT_F, opacity: f32) {
        let Some(t) = &self.target else {
            return;
        };
        let dst_w = dest.right - dest.left;
        let dst_h = dest.bottom - dest.top;
        if dst_w <= 0.0 || dst_h <= 0.0 || opacity <= 0.0 {
            return;
        }
        let size = unsafe { bitmap.GetSize() };
        let src = compute_cover_source_rect(size.width, size.height, dst_w, dst_h);
        unsafe {
            t.PushAxisAlignedClip(&dest, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            t.DrawBitmap(
                bitmap,
                Some(&dest),
                opacity.clamp(0.0, 1.0),
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                Some(&src),
            );
            t.PopAxisAlignedClip();
        }
    }

    /// Draw a bitmap inside a rounded rectangle using an aspect-fill (cover) bitmap brush.
    pub fn draw_bitmap_rounded(
        &self,
        bitmap: &ID2D1Bitmap,
        dest: D2D_RECT_F,
        radius: f32,
        opacity: f32,
    ) {
        let Some(t) = &self.target else {
            return;
        };
        let dst_w = dest.right - dest.left;
        let dst_h = dest.bottom - dest.top;
        if dst_w <= 0.0 || dst_h <= 0.0 || opacity <= 0.0 {
            return;
        }
        let clamped_r = radius.max(0.0).min(dst_w * 0.5).min(dst_h * 0.5);
        if clamped_r <= 0.0 {
            self.draw_bitmap_clipped(bitmap, dest, opacity);
            return;
        }
        let size = unsafe { bitmap.GetSize() };
        if size.width <= 0.0 || size.height <= 0.0 {
            return;
        }
        let scale = (dst_w / size.width).max(dst_h / size.height);
        let draw_w = size.width * scale;
        let draw_h = size.height * scale;
        let tx = dest.left + (dst_w - draw_w) * 0.5;
        let ty = dest.top + (dst_h - draw_h) * 0.5;
        let bmp_props = D2D1_BITMAP_BRUSH_PROPERTIES {
            extendModeX: D2D1_EXTEND_MODE_CLAMP,
            extendModeY: D2D1_EXTEND_MODE_CLAMP,
            interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
        };
        let mut brush_props = D2D1_BRUSH_PROPERTIES::default();
        brush_props.opacity = opacity.clamp(0.0, 1.0);
        brush_props.transform.M11 = scale;
        brush_props.transform.M12 = 0.0;
        brush_props.transform.M21 = 0.0;
        brush_props.transform.M22 = scale;
        brush_props.transform.M31 = tx;
        brush_props.transform.M32 = ty;
        let rounded = D2D1_ROUNDED_RECT {
            rect: dest,
            radiusX: clamped_r,
            radiusY: clamped_r,
        };
        unsafe {
            if let Ok(brush) = t.CreateBitmapBrush(bitmap, Some(&bmp_props), Some(&brush_props)) {
                t.FillRoundedRectangle(&rounded, &brush);
            } else {
                self.draw_bitmap_clipped(bitmap, dest, opacity);
            }
        }
    }

    fn resolve_rank_font_face(&self) -> Result<IDWriteFontFace> {
        unsafe {
            let mut collection = None;
            self.write
                .GetSystemFontCollection(&mut collection, false)?;
            let collection = collection.ok_or_else(|| {
                windows::core::Error::from(windows::Win32::Foundation::E_FAIL)
            })?;
            let mut idx = 0u32;
            let mut exists = windows::core::BOOL(0);
            for family_name in [w!("Plus Jakarta Sans"), w!("Segoe UI"), w!("Arial")] {
                if collection
                    .FindFamilyName(family_name, &mut idx, &mut exists)
                    .is_ok()
                    && exists.as_bool()
                {
                    let family = collection.GetFontFamily(idx)?;
                    let font = family.GetFirstMatchingFont(
                        DWRITE_FONT_WEIGHT_BOLD,
                        DWRITE_FONT_STRETCH_NORMAL,
                        DWRITE_FONT_STYLE_NORMAL,
                    )?;
                    return font.CreateFontFace();
                }
            }
            let family = collection.GetFontFamily(0)?;
            let font = family.GetFirstMatchingFont(
                DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_FONT_STRETCH_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
            )?;
            font.CreateFontFace()
        }
    }

    /// Draw large outlined Top 10 rank numerals using true DirectWrite glyph outlines
    /// (hollow interior with crisp vector stroke).
    pub fn draw_outlined_rank_numeral(
        &self,
        text: &str,
        rect: D2D_RECT_F,
        fill: D2D1_COLOR_F,
        stroke: D2D1_COLOR_F,
        stroke_width: f32,
    ) {
        let Some(t) = &self.target else {
            return;
        };
        if text.is_empty() || rect.right <= rect.left || rect.bottom <= rect.top {
            return;
        }
        let Ok(font_face) = self.resolve_rank_font_face() else {
            self.draw_text_clipped(text, &self.rank_numeral, rect, stroke);
            return;
        };
        let em_size = unsafe { self.rank_numeral.GetFontSize() }.max(16.0);
        let code_points: Vec<u32> = text.chars().map(|c| c as u32).collect();
        let mut glyph_indices = vec![0u16; code_points.len()];
        let mut glyph_metrics = vec![DWRITE_GLYPH_METRICS::default(); code_points.len()];
        unsafe {
            if font_face
                .GetGlyphIndices(
                    code_points.as_ptr(),
                    code_points.len() as u32,
                    glyph_indices.as_mut_ptr(),
                )
                .is_err()
            {
                self.draw_text_clipped(text, &self.rank_numeral, rect, stroke);
                return;
            }
            let mut face_metrics = Default::default();
            font_face.GetMetrics(&mut face_metrics);
            let units_per_em = (face_metrics.designUnitsPerEm as f32).max(1.0);
            let scale = em_size / units_per_em;
            let advances: Vec<f32> = if font_face
                .GetDesignGlyphMetrics(
                    glyph_indices.as_ptr(),
                    glyph_indices.len() as u32,
                    glyph_metrics.as_mut_ptr(),
                    false,
                )
                .is_ok()
            {
                // Slightly tightened tracking matches Netflix-style Top 10 numerals.
                let tracking = if code_points.len() > 1 { 0.88 } else { 1.0 };
                glyph_metrics
                    .iter()
                    .map(|m| (m.advanceWidth as f32) * scale * tracking)
                    .collect()
            } else {
                vec![em_size * 0.56; code_points.len()]
            };

            let Ok(path_geom) = self.factory.CreatePathGeometry() else {
                return;
            };
            let Ok(sink) = path_geom.Open() else {
                return;
            };
            let outline_ok = font_face
                .GetGlyphRunOutline(
                    em_size,
                    glyph_indices.as_ptr(),
                    Some(advances.as_ptr()),
                    None,
                    glyph_indices.len() as u32,
                    false,
                    false,
                    &sink,
                )
                .is_ok();
            let close_ok = sink.Close().is_ok();
            if !outline_ok || !close_ok {
                return;
            }
            let Ok(bounds) = path_geom.GetBounds(None) else {
                return;
            };
            let dx = rect.left - bounds.left + stroke_width;
            let dy = rect.bottom - bounds.bottom - stroke_width;
            let mut mat = D2D1_BRUSH_PROPERTIES::default().transform;
            mat.M11 = 1.0;
            mat.M12 = 0.0;
            mat.M21 = 0.0;
            mat.M22 = 1.0;
            mat.M31 = dx;
            mat.M32 = dy;
            let Ok(transformed) = self.factory.CreateTransformedGeometry(&path_geom, &mat) else {
                return;
            };
            if fill.a > 0.0 {
                if let Some(fill_brush) = self.solid_brush(t, fill) {
                    t.FillGeometry(&transformed, &fill_brush, None);
                }
            }
            if stroke.a > 0.0 && stroke_width > 0.0 {
                if let Some(stroke_brush) = self.solid_brush(t, stroke) {
                    t.DrawGeometry(&transformed, &stroke_brush, stroke_width, None);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_source_rect_crops_centered() {
        // Wide image (16:9 = 1600x900) into square (200x200) -> crops left/right symmetrically.
        let r = compute_cover_source_rect(1600.0, 900.0, 200.0, 200.0);
        assert!((r.top - 0.0).abs() < 0.01);
        assert!((r.bottom - 900.0).abs() < 0.01);
        assert!((r.left - 350.0).abs() < 0.01);
        assert!((r.right - 1250.0).abs() < 0.01);

        // Tall image (500x1000) into wide box (400x200) -> crops top/bottom symmetrically.
        let r2 = compute_cover_source_rect(500.0, 1000.0, 400.0, 200.0);
        assert!((r2.left - 0.0).abs() < 0.01);
        assert!((r2.right - 500.0).abs() < 0.01);
        assert!((r2.top - 375.0).abs() < 0.01);
        assert!((r2.bottom - 625.0).abs() < 0.01);
    }

    #[test]
    fn color_key_clamps_and_packs() {
        assert_eq!(pack_color_key(BG), 0x0B0B_0DFF);
        assert_eq!(pack_color_key(ACCENT), 0xD500_32FF);
        assert_eq!(pack_color_key(rgba(255, 128, 0, 0.0)), 0xFF80_0000);
        assert_eq!(
            pack_color_key(D2D1_COLOR_F {
                r: 2.0,
                g: -1.0,
                b: 0.5,
                a: 1.0
            }),
            0xFF00_80FF
        );
    }

    #[test]
    fn d2d_resources_initializes_and_discards() {
        if let Ok(mut d2d) = D2DResources::new(true) {
            assert!(d2d.target.is_none());
            assert!(d2d.upload_bgra_bitmap(0, 10, &[]).is_err());
            assert!(d2d.upload_bgra_bitmap(2, 2, &[0u8; 8]).is_err());
            assert!(d2d.upload_bgra_bitmap(2, 2, &[0u8; 16]).is_err()); // no render target
            d2d.discard_target();
            assert!(d2d.target.is_none());
        }
    }
}
