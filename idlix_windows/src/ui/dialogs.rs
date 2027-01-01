#![allow(dead_code)]

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Once;

use idlix_windows::models::AppSettings;
use idlix_windows::store::Store;
use serde_json::json;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreateSolidBrush, DeleteObject, FillRect, GetStockObject, SetBkColor, SetBkMode,
    SetTextColor, DEFAULT_CHARSET, DEFAULT_GUI_FONT, HBRUSH, HDC, HFONT, OUT_DEFAULT_PRECIS,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, IsDialogMessageW,
    LoadCursorW, MessageBoxW, PostQuitMessage, RegisterClassW, SendMessageW, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, BM_GETCHECK, BM_SETCHECK,
    BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL,
    CBN_SELCHANGE, CBS_DROPDOWNLIST, CS_HREDRAW, CS_VREDRAW, ES_AUTOHSCROLL, GWLP_USERDATA,
    IDC_ARROW, LBN_DBLCLK, LB_ADDSTRING, LB_GETCURSEL, LB_GETTEXT, LB_GETTEXTLEN, LB_SETCURSEL,
    LBS_NOTIFY, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MSG, SWP_NOZORDER,
    SW_SHOW, WM_CLOSE, WM_COMMAND, WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX,
    WM_CTLCOLORSTATIC, WM_DESTROY, WM_ERASEBKGND, WM_SETFONT, WINDOW_STYLE, WNDCLASSW, WS_BORDER,
    WS_CAPTION, WS_CHILD, WS_EX_DLGMODALFRAME, WS_POPUP, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    WS_VSCROLL,
};

use super::theme::{colorref, enable_dark_titlebar, BG, SURFACE_ALT, TEXT_PRIMARY, TEXT_SECONDARY};

// --- comdlg32.dll FFI (avoids modifying Cargo.toml) --------------------------

const OFN_HIDEREADONLY: u32 = 0x0000_0004;
const OFN_OVERWRITEPROMPT: u32 = 0x0000_0002;
const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;

#[repr(C)]
struct OpenFileNameW {
    l_struct_size: u32,
    hwnd_owner: *mut c_void,
    h_instance: *mut c_void,
    lpstr_filter: *const u16,
    lpstr_custom_filter: *mut u16,
    n_max_custom_filter: u32,
    n_filter_index: u32,
    lpstr_file: *mut u16,
    n_max_file: u32,
    lpstr_file_title: *mut u16,
    n_max_file_title: u32,
    lpstr_initial_dir: *const u16,
    lpstr_title: *const u16,
    flags: u32,
    n_file_offset: u16,
    n_file_extension: u16,
    lpstr_def_ext: *const u16,
    l_cust_data: isize,
    lpfn_hook: *const c_void,
    lp_template_name: *const u16,
    pv_reserved: *mut c_void,
    dw_reserved: u32,
    flags_ex: u32,
}

#[link(name = "comdlg32")]
extern "system" {
    fn GetOpenFileNameW(lpofn: *mut OpenFileNameW) -> i32;
    fn GetSaveFileNameW(lpofn: *mut OpenFileNameW) -> i32;
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn run_file_dialog(
    owner: HWND,
    title: &str,
    filter_utf16: &[u16],
    def_ext: Option<&str>,
    initial_name: &str,
    save: bool,
) -> Option<PathBuf> {
    let mut file_buf = vec![0u16; 4096];
    if !initial_name.is_empty() {
        let init: Vec<u16> = initial_name.encode_utf16().collect();
        let copy_len = init.len().min(file_buf.len() - 1);
        file_buf[..copy_len].copy_from_slice(&init[..copy_len]);
    }
    let title_w = wide_null(title);
    let def_ext_w = def_ext.map(wide_null);
    let flags = OFN_NOCHANGEDIR
        | OFN_PATHMUSTEXIST
        | OFN_HIDEREADONLY
        | if save {
            OFN_OVERWRITEPROMPT
        } else {
            OFN_FILEMUSTEXIST
        };
    let mut ofn = OpenFileNameW {
        l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
        hwnd_owner: owner.0,
        h_instance: std::ptr::null_mut(),
        lpstr_filter: filter_utf16.as_ptr(),
        lpstr_custom_filter: std::ptr::null_mut(),
        n_max_custom_filter: 0,
        n_filter_index: 1,
        lpstr_file: file_buf.as_mut_ptr(),
        n_max_file: file_buf.len() as u32,
        lpstr_file_title: std::ptr::null_mut(),
        n_max_file_title: 0,
        lpstr_initial_dir: std::ptr::null(),
        lpstr_title: title_w.as_ptr(),
        flags,
        n_file_offset: 0,
        n_file_extension: 0,
        lpstr_def_ext: def_ext_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        l_cust_data: 0,
        lpfn_hook: std::ptr::null(),
        lp_template_name: std::ptr::null(),
        pv_reserved: std::ptr::null_mut(),
        dw_reserved: 0,
        flags_ex: 0,
    };
    let ok = unsafe {
        if save {
            GetSaveFileNameW(&mut ofn)
        } else {
            GetOpenFileNameW(&mut ofn)
        }
    };
    if ok == 0 {
        return None;
    }
    let end = file_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(file_buf.len());
    let path_str = String::from_utf16_lossy(&file_buf[..end]);
    if path_str.trim().is_empty() {
        None
    } else {
        Some(PathBuf::from(path_str))
    }
}

pub fn pick_subtitle_file(owner: HWND) -> Option<PathBuf> {
    let filter: Vec<u16> = "Subtitles\0*.srt;*.vtt;*.ass;*.ssa;*.sub\0All Files\0*.*\0\0"
        .encode_utf16()
        .collect();
    run_file_dialog(owner, "Import Subtitle", &filter, None, "", false)
}

pub fn pick_open_json_file(owner: HWND) -> Option<PathBuf> {
    let filter: Vec<u16> = "JSON Files\0*.json\0All Files\0*.*\0\0"
        .encode_utf16()
        .collect();
    run_file_dialog(owner, "Import IDLIX Library", &filter, Some("json"), "", false)
}

pub fn pick_save_json_file(owner: HWND, default_name: &str) -> Option<PathBuf> {
    let filter: Vec<u16> = "JSON Files\0*.json\0All Files\0*.*\0\0"
        .encode_utf16()
        .collect();
    run_file_dialog(
        owner,
        "Export IDLIX Library",
        &filter,
        Some("json"),
        default_name,
        true,
    )
}

// --- shared message / Win32 modal helpers ------------------------------------

fn message_box(owner: HWND, title: &str, text: &str, icon: windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_STYLE) {
    let title_w = wide_null(title);
    let text_w = wide_null(text);
    unsafe {
        let _ = MessageBoxW(
            if owner.0.is_null() { None } else { Some(owner) },
            PCWSTR(text_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_OK | icon,
        );
    }
}

fn message(owner: HWND, title: &str, text: &str) {
    message_box(owner, title, text, MB_ICONINFORMATION);
}

const MODAL_CLASS: PCWSTR = w!("IdlixModalDialogClass");
const IDOK: u16 = 1;
const IDCANCEL: u16 = 2;

const BG_REF: COLORREF = colorref(BG);
const INPUT_REF: COLORREF = colorref(SURFACE_ALT);
const TEXT_REF: COLORREF = colorref(TEXT_PRIMARY);
const TEXT_SEC_REF: COLORREF = colorref(TEXT_SECONDARY);

struct ModalTheme {
    bg_brush: HBRUSH,
    input_brush: HBRUSH,
    font: HFONT,
    owns_font: bool,
}

impl ModalTheme {
    unsafe fn new() -> Self {
        let bg_brush = CreateSolidBrush(BG_REF);
        let input_brush = CreateSolidBrush(INPUT_REF);
        let font = CreateFontW(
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
            windows::Win32::Graphics::Gdi::CLIP_DEFAULT_PRECIS,
            windows::Win32::Graphics::Gdi::CLEARTYPE_QUALITY,
            0,
            w!("Plus Jakarta Sans"),
        );
        let (font, owns_font) = if font.0.is_null() {
            (HFONT(GetStockObject(DEFAULT_GUI_FONT).0), false)
        } else {
            (font, true)
        };
        Self {
            bg_brush,
            input_brush,
            font,
            owns_font,
        }
    }
}

impl Drop for ModalTheme {
    fn drop(&mut self) {
        unsafe {
            if !self.bg_brush.0.is_null() {
                let _ = DeleteObject(self.bg_brush.into());
            }
            if !self.input_brush.0.is_null() {
                let _ = DeleteObject(self.input_brush.into());
            }
            if self.owns_font && !self.font.0.is_null() {
                let _ = DeleteObject(self.font.into());
            }
        }
    }
}

trait ModalHandler {
    fn theme(&self) -> &ModalTheme;
    fn is_done(&self) -> bool;
    fn set_done(&mut self);
    fn on_command(&mut self, hwnd: HWND, id: u16, notif: u16, ctrl: HWND);
    fn on_close(&mut self, _hwnd: HWND) {
        self.set_done();
    }
}

struct ModalBox<'a> {
    handler: &'a mut dyn ModalHandler,
}

fn ensure_modal_class() {
    static INIT: Once = Once::new();
    INIT.call_once(|| unsafe {
        let instance = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(modal_wnd_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH::default(),
            lpszClassName: MODAL_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    });
}

unsafe extern "system" fn modal_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ModalBox<'_>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let handler: &mut dyn ModalHandler = (*ptr).handler;
    match msg {
        WM_ERASEBKGND => {
            let dc = HDC(wparam.0 as *mut _);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            FillRect(dc, &rc, handler.theme().bg_brush);
            LRESULT(1)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let dc = HDC(wparam.0 as *mut _);
            let _ = SetTextColor(dc, if msg == WM_CTLCOLORSTATIC { TEXT_SEC_REF } else { TEXT_REF });
            let _ = SetBkMode(dc, TRANSPARENT);
            let _ = SetBkColor(dc, BG_REF);
            LRESULT(handler.theme().bg_brush.0 as isize)
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let dc = HDC(wparam.0 as *mut _);
            let _ = SetTextColor(dc, TEXT_REF);
            let _ = SetBkColor(dc, INPUT_REF);
            LRESULT(handler.theme().input_brush.0 as isize)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xffff) as u16;
            let notif = ((wparam.0 >> 16) & 0xffff) as u16;
            handler.on_command(hwnd, id, notif, HWND(lparam.0 as *mut _));
            LRESULT(0)
        }
        WM_CLOSE => {
            handler.on_close(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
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
        let _ = SetWindowPos(hwnd, None, x.max(0), y.max(0), w, h, SWP_NOZORDER);
    }
}

fn run_modal_window(
    owner: HWND,
    title: &str,
    client_w: i32,
    client_h: i32,
    build: impl FnOnce(HWND, &ModalTheme),
    handler: &mut dyn ModalHandler,
) {
    ensure_modal_class();
    let instance = unsafe { HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0) };
    let title_w = wide_null(title);
    let win_w = client_w + 16;
    let win_h = client_h + 39;
    let dlg = unsafe {
        CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            MODAL_CLASS,
            PCWSTR(title_w.as_ptr()),
            WS_POPUP | WS_CAPTION | WS_SYSMENU,
            0,
            0,
            win_w,
            win_h,
            if owner.0.is_null() { None } else { Some(owner) },
            None,
            Some(instance),
            None,
        )
    };
    let Ok(dlg) = dlg else {
        return;
    };
    enable_dark_titlebar(dlg);
    let mut modal_box = ModalBox { handler };
    unsafe {
        SetWindowLongPtrW(dlg, GWLP_USERDATA, &mut modal_box as *mut _ as isize);
    }
    build(dlg, modal_box.handler.theme());
    center_over_owner(dlg, owner, win_w, win_h);
    let had_owner = !owner.0.is_null();
    unsafe {
        if had_owner {
            let _ = EnableWindow(owner, false);
        }
        let _ = ShowWindow(dlg, SW_SHOW);
        let mut msg = MSG::default();
        while !modal_box.handler.is_done() {
            let ret = GetMessageW(&mut msg, None, 0, 0);
            if ret.0 == 0 {
                PostQuitMessage(msg.wParam.0 as i32);
                break;
            }
            if ret.0 < 0 {
                break;
            }
            if !IsDialogMessageW(dlg, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if had_owner {
            let _ = EnableWindow(owner, true);
            let _ = SetForegroundWindow(owner);
        }
        SetWindowLongPtrW(dlg, GWLP_USERDATA, 0);
        let _ = DestroyWindow(dlg);
    }
}

unsafe fn set_font(hwnd: HWND, font: HFONT) {
    let _ = SendMessageW(hwnd, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
}

unsafe fn create_control(
    parent: HWND,
    class: PCWSTR,
    text: &str,
    style: windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE,
    ex_style: windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: u16,
    font: HFONT,
) -> HWND {
    let text_w = wide_null(text);
    let instance = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
    let hwnd = CreateWindowExW(
        ex_style,
        class,
        PCWSTR(text_w.as_ptr()),
        WS_CHILD | WS_VISIBLE | style,
        x,
        y,
        w,
        h,
        Some(parent),
        Some(windows::Win32::UI::WindowsAndMessaging::HMENU(id as usize as *mut _)),
        Some(instance),
        None,
    )
    .unwrap_or_default();
    if !hwnd.0.is_null() {
        set_font(hwnd, font);
    }
    hwnd
}

unsafe fn make_label(parent: HWND, text: &str, x: i32, y: i32, w: i32, h: i32, id: u16, font: HFONT) -> HWND {
    const SS_LEFT_BIT: u32 = 0x0000_0000;
    const SS_NOTIFY_BIT: u32 = 0x0000_0100;
    create_control(
        parent,
        w!("STATIC"),
        text,
        WINDOW_STYLE(SS_LEFT_BIT | SS_NOTIFY_BIT),
        Default::default(),
        x,
        y,
        w,
        h,
        id,
        font,
    )
}

unsafe fn make_edit(parent: HWND, initial: &str, x: i32, y: i32, w: i32, h: i32, id: u16, font: HFONT) -> HWND {
    create_control(
        parent,
        w!("EDIT"),
        initial,
        WS_TABSTOP | WS_BORDER | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        Default::default(),
        x,
        y,
        w,
        h,
        id,
        font,
    )
}

unsafe fn make_button(
    parent: HWND,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: u16,
    default: bool,
    font: HFONT,
) -> HWND {
    let style = WS_TABSTOP
        | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(if default {
            BS_DEFPUSHBUTTON
        } else {
            BS_PUSHBUTTON
        } as u32);
    create_control(parent, w!("BUTTON"), text, style, Default::default(), x, y, w, h, id, font)
}

unsafe fn make_checkbox(
    parent: HWND,
    label: &str,
    checked: bool,
    x: i32,
    y: i32,
    w: i32,
    id: u16,
    label_id: u16,
    font: HFONT,
) -> HWND {
    let cb = create_control(
        parent,
        w!("BUTTON"),
        "",
        WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
        Default::default(),
        x,
        y + 1,
        18,
        18,
        id,
        font,
    );
    let _ = make_label(parent, label, x + 24, y, (w - 24).max(40), 22, label_id, font);
    set_checked(cb, checked);
    cb
}

unsafe fn make_combo(
    parent: HWND,
    items: &[&str],
    selected: usize,
    x: i32,
    y: i32,
    w: i32,
    id: u16,
    font: HFONT,
) -> HWND {
    let combo = create_control(
        parent,
        w!("COMBOBOX"),
        "",
        WS_TABSTOP
            | WS_VSCROLL
            | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
        Default::default(),
        x,
        y,
        w,
        220,
        id,
        font,
    );
    for item in items {
        let wide = wide_null(item);
        let _ = SendMessageW(combo, CB_ADDSTRING, None, Some(LPARAM(wide.as_ptr() as isize)));
    }
    let _ = SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(selected)), None);
    combo
}

unsafe fn get_window_text(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize + 1];
    let copied = GetWindowTextW(hwnd, &mut buf);
    String::from_utf16_lossy(&buf[..copied.max(0) as usize])
}

unsafe fn get_combo_sel(hwnd: HWND) -> usize {
    let r = SendMessageW(hwnd, CB_GETCURSEL, None, None).0;
    if r < 0 { 0 } else { r as usize }
}

unsafe fn set_combo_sel(hwnd: HWND, idx: usize) {
    let _ = SendMessageW(hwnd, CB_SETCURSEL, Some(WPARAM(idx)), None);
}

unsafe fn is_checked(hwnd: HWND) -> bool {
    SendMessageW(hwnd, BM_GETCHECK, None, None).0 == 1
}

unsafe fn set_checked(hwnd: HWND, checked: bool) {
    let _ = SendMessageW(hwnd, BM_SETCHECK, Some(WPARAM(if checked { 1 } else { 0 })), None);
}

// --- Settings dialog ----------------------------------------------------------

const HWDEC_OPTIONS: [(&str, &str); 5] = [
    ("auto", "Auto (d3d11va, auto-safe)"),
    ("d3d11va", "D3D11VA"),
    ("d3d11va-copy", "D3D11VA Copy"),
    ("auto-safe", "Auto Safe"),
    ("no", "Software (no)"),
];
const QUALITY_OPTIONS: [(i64, &str); 5] = [
    (1080, "1080p"),
    (720, "720p"),
    (480, "480p"),
    (360, "360p"),
    (0, "Unlimited (0)"),
];
const SKIP_OPTIONS: [(i64, &str); 4] = [(0, "Off"), (60, "60s"), (85, "85s (Default)"), (90, "90s")];
const SKIP_OUTRO_OPTIONS: [(i64, &str); 4] = [(0, "Off"), (60, "Last 60s"), (90, "Last 90s (Default)"), (120, "Last 120s")];
const SUB_LANG_OPTIONS: [(&str, &str); 3] = [
    ("id", "Indonesian (id)"),
    ("en", "English (en)"),
    ("off", "Off (off)"),
];
const AUDIO_LANG_OPTIONS: [(&str, &str); 4] = [
    ("en", "English (en)"),
    ("id", "Indonesian (id)"),
    ("ja", "Japanese (ja)"),
    ("ko", "Korean (ko)"),
];
const SUB_ASS_OPTIONS: [(&str, &str); 3] = [
    ("strip", "Strip styling (strip)"),
    ("force", "Force styling (force)"),
    ("no", "Keep original (no)"),
];

const ID_SET_HWDEC: u16 = 101;
const ID_SET_QUALITY: u16 = 102;
const ID_SET_SKIP: u16 = 103;
const ID_SET_SUB_LANG: u16 = 104;
const ID_SET_AUDIO_LANG: u16 = 105;
const ID_SET_SUB_ASS: u16 = 106;
const ID_SET_LOW_RAM: u16 = 107;
const ID_SET_LOW_RAM_LBL: u16 = 108;
const ID_SET_VOL_BOOST: u16 = 109;
const ID_SET_VOL_BOOST_LBL: u16 = 110;
const ID_SET_AUTOPLAY: u16 = 111;
const ID_SET_AUTOPLAY_LBL: u16 = 112;
const ID_SET_CACHE_LBL: u16 = 113;
const ID_SET_CLEAR_CACHE: u16 = 114;
const ID_SET_EXPORT: u16 = 115;
const ID_SET_IMPORT: u16 = 116;
const ID_SET_RESET: u16 = 117;

fn find_str_idx(options: &[(&str, &str)], val: &str) -> usize {
    options
        .iter()
        .position(|(k, _)| k.eq_ignore_ascii_case(val.trim()))
        .unwrap_or(0)
}

fn find_i64_idx(options: &[(i64, &str)], val: i64, default_idx: usize) -> usize {
    options
        .iter()
        .position(|(k, _)| *k == val)
        .unwrap_or(default_idx)
}

fn format_cache_stats(stats: (usize, u64)) -> String {
    format!(
        "Poster cache: {} items ({:.1} MB)",
        stats.0,
        stats.1 as f64 / 1_048_576.0
    )
}

struct SettingsState<'a> {
    theme: ModalTheme,
    store: &'a Store,
    on_clear_cache: &'a mut dyn FnMut() -> (usize, u64),
    done: bool,
    result: Option<AppSettings>,
    hwdec: HWND,
    max_quality: HWND,
    skip_intro: HWND,
    skip_outro: HWND,
    sub_lang: HWND,
    audio_lang: HWND,
    sub_ass: HWND,
    low_ram: HWND,
    vol_boost: HWND,
    autoplay: HWND,
    cache_label: HWND,
}

impl<'a> SettingsState<'a> {
    unsafe fn apply_settings(&self, s: &AppSettings) {
        set_combo_sel(self.hwdec, find_str_idx(&HWDEC_OPTIONS, &s.hwdec));
        set_combo_sel(self.max_quality, find_i64_idx(&QUALITY_OPTIONS, s.max_quality, 0));
        set_combo_sel(self.skip_intro, find_i64_idx(&SKIP_OPTIONS, s.skip_intro_secs, 2));
        set_combo_sel(self.skip_outro, find_i64_idx(&SKIP_OUTRO_OPTIONS, s.skip_outro_secs, 2));
        let sub_key = if !s.sub_enabled || s.sub_lang.eq_ignore_ascii_case("off") {
            "off"
        } else {
            &s.sub_lang
        };
        set_combo_sel(self.sub_lang, find_str_idx(&SUB_LANG_OPTIONS, sub_key));
        set_combo_sel(self.audio_lang, find_str_idx(&AUDIO_LANG_OPTIONS, &s.audio_lang));
        set_combo_sel(self.sub_ass, find_str_idx(&SUB_ASS_OPTIONS, &s.sub_ass_override));
        set_checked(self.low_ram, s.low_ram_mode);
        set_checked(self.vol_boost, s.volume_boost);
        set_checked(self.autoplay, s.autoplay_next);
    }

    unsafe fn collect_and_save(&self) -> AppSettings {
        let hwdec = HWDEC_OPTIONS[get_combo_sel(self.hwdec).min(HWDEC_OPTIONS.len() - 1)].0;
        let max_quality =
            QUALITY_OPTIONS[get_combo_sel(self.max_quality).min(QUALITY_OPTIONS.len() - 1)].0;
        let skip_intro_secs =
            SKIP_OPTIONS[get_combo_sel(self.skip_intro).min(SKIP_OPTIONS.len() - 1)].0;
        let skip_outro_secs = SKIP_OUTRO_OPTIONS[get_combo_sel(self.skip_outro).min(SKIP_OUTRO_OPTIONS.len() - 1)].0;
        let sub_lang =
            SUB_LANG_OPTIONS[get_combo_sel(self.sub_lang).min(SUB_LANG_OPTIONS.len() - 1)].0;
        let sub_enabled = sub_lang != "off";
        let audio_lang =
            AUDIO_LANG_OPTIONS[get_combo_sel(self.audio_lang).min(AUDIO_LANG_OPTIONS.len() - 1)].0;
        let sub_ass_override =
            SUB_ASS_OPTIONS[get_combo_sel(self.sub_ass).min(SUB_ASS_OPTIONS.len() - 1)].0;
        let low_ram_mode = is_checked(self.low_ram);
        let volume_boost = is_checked(self.vol_boost);
        let autoplay_next = is_checked(self.autoplay);

        self.store.update_setting("hwdec", &json!(hwdec));
        self.store.update_setting("max_quality", &json!(max_quality));
        self.store
            .update_setting("skip_intro_secs", &json!(skip_intro_secs));
        self.store.update_setting("skip_outro_secs", &json!(skip_outro_secs));
        self.store.update_setting("sub_lang", &json!(sub_lang));
        self.store.update_setting("sub_enabled", &json!(sub_enabled));
        self.store.update_setting("audio_lang", &json!(audio_lang));
        self.store
            .update_setting("sub_ass_override", &json!(sub_ass_override));
        self.store
            .update_setting("low_ram_mode", &json!(low_ram_mode));
        self.store
            .update_setting("volume_boost", &json!(volume_boost));
        self.store
            .update_setting("autoplay_next", &json!(autoplay_next))
    }
}

impl<'a> ModalHandler for SettingsState<'a> {
    fn theme(&self) -> &ModalTheme {
        &self.theme
    }
    fn is_done(&self) -> bool {
        self.done
    }
    fn set_done(&mut self) {
        self.done = true;
    }
    fn on_command(&mut self, hwnd: HWND, id: u16, _notif: u16, _ctrl: HWND) {
        unsafe {
            match id {
                ID_SET_LOW_RAM_LBL => set_checked(self.low_ram, !is_checked(self.low_ram)),
                ID_SET_VOL_BOOST_LBL => set_checked(self.vol_boost, !is_checked(self.vol_boost)),
                ID_SET_AUTOPLAY_LBL => set_checked(self.autoplay, !is_checked(self.autoplay)),
                ID_SET_CLEAR_CACHE => {
                    let stats = (self.on_clear_cache)();
                    let txt = wide_null(&format_cache_stats(stats));
                    let _ = SetWindowTextW(self.cache_label, PCWSTR(txt.as_ptr()));
                }
                ID_SET_EXPORT => {
                    if let Some(path) = pick_save_json_file(hwnd, "idlix-library-backup.json") {
                        match self.store.export_library_bundle(&path) {
                            Ok(summary) => {
                                let c = &summary.counts;
                                message(
                                    hwnd,
                                    "Export Complete",
                                    &format!(
                                        "Saved backup to:\n{}\n\nWatchlist: {}\nBookmarks: {} ({} folders)\nScenes: {}\nHistory: {}\nRecent watched: {}\nWatched flags: {}\nMissing requests: {}",
                                        summary.path,
                                        c.wishlist,
                                        c.bookmarks,
                                        c.bookmark_folders,
                                        c.scenes,
                                        c.history,
                                        c.recent_watched,
                                        c.watched,
                                        c.missing_requests
                                    ),
                                );
                            }
                            Err(e) => {
                                message_box(hwnd, "Export Failed", &e, MB_ICONERROR);
                            }
                        }
                    }
                }
                ID_SET_IMPORT => {
                    if let Some(path) = pick_open_json_file(hwnd) {
                        match self.store.import_library_bundle(&path) {
                            Ok(c) => {
                                self.apply_settings(&self.store.load_settings());
                                message(
                                    hwnd,
                                    "Import Complete",
                                    &format!(
                                        "Merged backup from:\n{}\n\nWatchlist: +{}\nBookmarks: +{} (+{} folders)\nScenes: +{}\nHistory: +{}\nRecent watched: +{}\nWatched flags: +{}\nMissing requests: +{}\nPrefs sections: {}",
                                        path.display(),
                                        c.wishlist,
                                        c.bookmarks,
                                        c.bookmark_folders,
                                        c.scenes,
                                        c.history,
                                        c.recent_watched,
                                        c.watched,
                                        c.missing_requests,
                                        c.prefs
                                    ),
                                );
                            }
                            Err(e) => {
                                message_box(hwnd, "Import Failed", &e, MB_ICONERROR);
                            }
                        }
                    }
                }
                ID_SET_RESET => {
                    self.apply_settings(&AppSettings::default());
                }
                IDOK => {
                    self.result = Some(self.collect_and_save());
                    self.done = true;
                }
                IDCANCEL => {
                    self.result = None;
                    self.done = true;
                }
                _ => {}
            }
        }
    }
}

pub fn show_settings_dialog(
    owner: HWND,
    store: &Store,
    cache_stats: (usize, u64),
    on_clear_cache: &mut dyn FnMut() -> (usize, u64),
) -> Option<AppSettings> {
    let initial = store.load_settings();
    let theme = unsafe { ModalTheme::new() };
    let mut state = SettingsState {
        theme,
        store,
        on_clear_cache,
        done: false,
        result: None,
        hwdec: HWND::default(),
        max_quality: HWND::default(),
        skip_intro: HWND::default(),
        skip_outro: HWND::default(),
        sub_lang: HWND::default(),
        audio_lang: HWND::default(),
        sub_ass: HWND::default(),
        low_ram: HWND::default(),
        vol_boost: HWND::default(),
        autoplay: HWND::default(),
        cache_label: HWND::default(),
    };
    let s_ref = &mut state as *mut SettingsState<'_>;
    run_modal_window(
        owner,
        "IDLIX Settings",
        500,
        540,
        |dlg, theme| unsafe {
            let st = &mut *s_ref;
            let f = theme.font;
            let lbl_x = 20;
            let lbl_w = 180;
            let ctl_x = 210;
            let ctl_w = 270;
            let mut y = 20;
            let row = 38;

            let hwdec_labels: Vec<&str> = HWDEC_OPTIONS.iter().map(|(_, l)| *l).collect();
            let qual_labels: Vec<&str> = QUALITY_OPTIONS.iter().map(|(_, l)| *l).collect();
            let skip_labels: Vec<&str> = SKIP_OPTIONS.iter().map(|(_, l)| *l).collect();
            let skip_outro_labels: Vec<&str> = SKIP_OUTRO_OPTIONS.iter().map(|(_, l)| *l).collect();
            let sub_labels: Vec<&str> = SUB_LANG_OPTIONS.iter().map(|(_, l)| *l).collect();
            let audio_labels: Vec<&str> = AUDIO_LANG_OPTIONS.iter().map(|(_, l)| *l).collect();
            let ass_labels: Vec<&str> = SUB_ASS_OPTIONS.iter().map(|(_, l)| *l).collect();

            make_label(dlg, "Hardware Decoding", lbl_x, y + 3, lbl_w, 22, 0, f);
            st.hwdec = make_combo(dlg, &hwdec_labels, 0, ctl_x, y, ctl_w, ID_SET_HWDEC, f);
            y += row;

            make_label(dlg, "Max Stream Quality", lbl_x, y + 3, lbl_w, 22, 0, f);
            st.max_quality = make_combo(dlg, &qual_labels, 0, ctl_x, y, ctl_w, ID_SET_QUALITY, f);
            y += row;

            make_label(dlg, "Skip Intro Length", lbl_x, y + 3, lbl_w, 22, 0, f);
            st.skip_intro = make_combo(dlg, &skip_labels, 2, ctl_x, y, ctl_w, ID_SET_SKIP, f);
            y += row;

            make_label(dlg, "Skip Outro Window", lbl_x, y + 3, lbl_w, 22, 0, f);
            st.skip_outro = make_combo(dlg, &skip_outro_labels, 2, ctl_x, y, ctl_w, 119, f);
            y += row;

            make_label(dlg, "Subtitle Language", lbl_x, y + 3, lbl_w, 22, 0, f);
            st.sub_lang = make_combo(dlg, &sub_labels, 0, ctl_x, y, ctl_w, ID_SET_SUB_LANG, f);
            y += row;

            make_label(dlg, "Audio Language", lbl_x, y + 3, lbl_w, 22, 0, f);
            st.audio_lang = make_combo(dlg, &audio_labels, 0, ctl_x, y, ctl_w, ID_SET_AUDIO_LANG, f);
            y += row;

            make_label(dlg, "Subtitle Styling (ASS)", lbl_x, y + 3, lbl_w, 22, 0, f);
            st.sub_ass = make_combo(dlg, &ass_labels, 0, ctl_x, y, ctl_w, ID_SET_SUB_ASS, f);
            y += row + 6;

            st.low_ram = make_checkbox(
                dlg,
                "Low RAM mode (smaller demuxer cache, 2 decode threads)",
                initial.low_ram_mode,
                lbl_x,
                y,
                460,
                ID_SET_LOW_RAM,
                ID_SET_LOW_RAM_LBL,
                f,
            );
            y += 28;
            st.vol_boost = make_checkbox(
                dlg,
                "Volume boost (+6 dB gain)",
                initial.volume_boost,
                lbl_x,
                y,
                460,
                ID_SET_VOL_BOOST,
                ID_SET_VOL_BOOST_LBL,
                f,
            );
            y += 28;
            st.autoplay = make_checkbox(
                dlg,
                "Autoplay next episode",
                initial.autoplay_next,
                lbl_x,
                y,
                460,
                ID_SET_AUTOPLAY,
                ID_SET_AUTOPLAY_LBL,
                f,
            );
            y += 38;

            st.cache_label = make_label(
                dlg,
                &format_cache_stats(cache_stats),
                lbl_x,
                y + 5,
                320,
                22,
                ID_SET_CACHE_LBL,
                f,
            );
            make_button(dlg, "Clear Cache", 355, y, 125, 28, ID_SET_CLEAR_CACHE, false, f);
            y += 42;

            make_button(
                dlg,
                "Export Library (.json)",
                lbl_x,
                y,
                220,
                30,
                ID_SET_EXPORT,
                false,
                f,
            );
            make_button(
                dlg,
                "Import Library (.json)",
                260,
                y,
                220,
                30,
                ID_SET_IMPORT,
                false,
                f,
            );
            y += 48;

            make_button(dlg, "Reset Defaults", lbl_x, y, 130, 32, ID_SET_RESET, false, f);
            make_button(dlg, "Cancel", 290, y, 90, 32, IDCANCEL, false, f);
            make_button(dlg, "Save", 390, y, 90, 32, IDOK, true, f);

            st.apply_settings(&initial);
        },
        &mut state,
    );
    state.result
}

// --- Shortcuts dialog ---------------------------------------------------------

pub fn show_shortcuts_dialog(owner: HWND) {
    message(
        owner,
        "Keyboard Shortcuts",
        "Playback:\n\
         Space            Play / Pause\n\
         Left / Right     Seek -10s / +10s\n\
         Up / Down        Volume +5 / -5\n\
         M                Mute / Unmute\n\
         E                Toggle Episodes drawer\n\
         S                Skip Intro\n\
         N                Skip Outro / Next Episode\n\
         A                Toggle Auto-Next Episode\n\
         F / F11          Toggle Fullscreen\n\
         B                Bookmark Scene\n\
         Esc / Backspace  Exit Fullscreen / Back\n\
         \n\
         Navigation:\n\
         Ctrl+K / /       Search\n\
         Alt+Left         Navigate Back\n\
         F5 / Ctrl+R      Refresh\n\
         Ctrl+,           Settings\n\
         ?                Keyboard Shortcuts\n\
         Ctrl+Q           Quit",
    );
}

// --- Text input prompt --------------------------------------------------------

struct TextPromptState {
    theme: ModalTheme,
    edit: HWND,
    done: bool,
    result: Option<String>,
}

impl ModalHandler for TextPromptState {
    fn theme(&self) -> &ModalTheme {
        &self.theme
    }
    fn is_done(&self) -> bool {
        self.done
    }
    fn set_done(&mut self) {
        self.done = true;
    }
    fn on_command(&mut self, _hwnd: HWND, id: u16, _notif: u16, _ctrl: HWND) {
        unsafe {
            match id {
                IDOK => {
                    self.result = Some(get_window_text(self.edit));
                    self.done = true;
                }
                IDCANCEL => {
                    self.result = None;
                    self.done = true;
                }
                _ => {}
            }
        }
    }
}

pub fn prompt_text_input(
    owner: HWND,
    title: &str,
    label: &str,
    initial: &str,
) -> Option<String> {
    let mut state = TextPromptState {
        theme: unsafe { ModalTheme::new() },
        edit: HWND::default(),
        done: false,
        result: None,
    };
    let s_ref = &mut state as *mut TextPromptState;
    run_modal_window(
        owner,
        title,
        400,
        142,
        |dlg, theme| unsafe {
            let st = &mut *s_ref;
            let f = theme.font;
            make_label(dlg, label, 18, 16, 364, 22, 0, f);
            st.edit = make_edit(dlg, initial, 18, 42, 364, 28, 201, f);
            make_button(dlg, "Cancel", 202, 90, 86, 30, IDCANCEL, false, f);
            make_button(dlg, "OK", 296, 90, 86, 30, IDOK, true, f);
            let _ = SetFocus(Some(st.edit));
            let _ = SendMessageW(st.edit, 0x00B1 /* EM_SETSEL */, Some(WPARAM(0)), Some(LPARAM(-1)));
        },
        &mut state,
    );
    state.result
}

// --- Add missing request dialog ----------------------------------------------

struct MissingReqState {
    theme: ModalTheme,
    title_edit: HWND,
    type_combo: HWND,
    year_edit: HWND,
    note_edit: HWND,
    done: bool,
    result: Option<(String, String, String, String)>,
}

impl ModalHandler for MissingReqState {
    fn theme(&self) -> &ModalTheme {
        &self.theme
    }
    fn is_done(&self) -> bool {
        self.done
    }
    fn set_done(&mut self) {
        self.done = true;
    }
    fn on_command(&mut self, hwnd: HWND, id: u16, notif: u16, _ctrl: HWND) {
        unsafe {
            match id {
                302 if notif == CBN_SELCHANGE as u16 => {}
                IDOK => {
                    let title = get_window_text(self.title_edit).trim().to_string();
                    if title.is_empty() {
                        message_box(hwnd, "Missing Title", "Please enter a movie or series title.", MB_ICONWARNING);
                        let _ = SetFocus(Some(self.title_edit));
                        return;
                    }
                    let ct = if get_combo_sel(self.type_combo) == 1 {
                        "tv_series".to_string()
                    } else {
                        "movie".to_string()
                    };
                    let year = get_window_text(self.year_edit).trim().to_string();
                    let note = get_window_text(self.note_edit).trim().to_string();
                    self.result = Some((title, ct, year, note));
                    self.done = true;
                }
                IDCANCEL => {
                    self.result = None;
                    self.done = true;
                }
                _ => {}
            }
        }
    }
}

pub fn show_add_missing_request_dialog(owner: HWND) -> Option<(String, String, String, String)> {
    let mut state = MissingReqState {
        theme: unsafe { ModalTheme::new() },
        title_edit: HWND::default(),
        type_combo: HWND::default(),
        year_edit: HWND::default(),
        note_edit: HWND::default(),
        done: false,
        result: None,
    };
    let s_ref = &mut state as *mut MissingReqState;
    run_modal_window(
        owner,
        "Request Missing Title",
        420,
        248,
        |dlg, theme| unsafe {
            let st = &mut *s_ref;
            let f = theme.font;
            make_label(dlg, "Title", 18, 22, 95, 22, 0, f);
            st.title_edit = make_edit(dlg, "", 120, 18, 280, 26, 301, f);

            make_label(dlg, "Type", 18, 62, 95, 22, 0, f);
            st.type_combo = make_combo(dlg, &["Movie", "TV Series"], 0, 120, 58, 280, 302, f);

            make_label(dlg, "Year", 18, 102, 95, 22, 0, f);
            st.year_edit = make_edit(dlg, "", 120, 98, 280, 26, 303, f);

            make_label(dlg, "Note", 18, 142, 95, 22, 0, f);
            st.note_edit = make_edit(dlg, "", 120, 138, 280, 26, 304, f);

            make_button(dlg, "Cancel", 220, 194, 86, 32, IDCANCEL, false, f);
            make_button(dlg, "OK", 314, 194, 86, 32, IDOK, true, f);
            let _ = SetFocus(Some(st.title_edit));
        },
        &mut state,
    );
    state.result
}

// --- Bookmark folder picker dialog -------------------------------------------

const ID_BM_LIST: u16 = 401;
const ID_BM_NEW: u16 = 402;
const ID_BM_REMOVE: u16 = 403;

struct FolderPickerState {
    theme: ModalTheme,
    list: HWND,
    folders: Vec<String>,
    done: bool,
    result: Option<String>,
}

impl FolderPickerState {
    unsafe fn selected_folder(&self) -> Option<String> {
        let idx = SendMessageW(self.list, LB_GETCURSEL, None, None).0;
        if idx < 0 {
            return None;
        }
        let len = SendMessageW(self.list, LB_GETTEXTLEN, Some(WPARAM(idx as usize)), None).0;
        if len <= 0 {
            return None;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let copied = SendMessageW(
            self.list,
            LB_GETTEXT,
            Some(WPARAM(idx as usize)),
            Some(LPARAM(buf.as_mut_ptr() as isize)),
        )
        .0;
        let text = String::from_utf16_lossy(&buf[..copied.max(0) as usize]);
        let trimmed = text.trim().to_string();
        (!trimmed.is_empty()).then_some(trimmed)
    }
}

impl ModalHandler for FolderPickerState {
    fn theme(&self) -> &ModalTheme {
        &self.theme
    }
    fn is_done(&self) -> bool {
        self.done
    }
    fn set_done(&mut self) {
        self.done = true;
    }
    fn on_command(&mut self, hwnd: HWND, id: u16, notif: u16, _ctrl: HWND) {
        unsafe {
            match id {
                ID_BM_LIST if notif == LBN_DBLCLK as u16 => {
                    if let Some(folder) = self.selected_folder() {
                        self.result = Some(folder);
                        self.done = true;
                    }
                }
                ID_BM_NEW => {
                    if let Some(raw) =
                        prompt_text_input(hwnd, "New Bookmark Folder", "Folder name:", "")
                    {
                        let name = raw.trim().to_string();
                        if !name.is_empty() {
                            if let Some(pos) = self
                                .folders
                                .iter()
                                .position(|f| f.eq_ignore_ascii_case(&name))
                            {
                                let _ = SendMessageW(
                                    self.list,
                                    LB_SETCURSEL,
                                    Some(WPARAM(pos)),
                                    None,
                                );
                            } else {
                                let w = wide_null(&name);
                                let idx = SendMessageW(
                                    self.list,
                                    LB_ADDSTRING,
                                    None,
                                    Some(LPARAM(w.as_ptr() as isize)),
                                )
                                .0;
                                self.folders.push(name);
                                if idx >= 0 {
                                    let _ = SendMessageW(
                                        self.list,
                                        LB_SETCURSEL,
                                        Some(WPARAM(idx as usize)),
                                        None,
                                    );
                                }
                            }
                        }
                    }
                }
                ID_BM_REMOVE => {
                    self.result = Some(String::new());
                    self.done = true;
                }
                IDOK => {
                    if let Some(folder) = self.selected_folder() {
                        self.result = Some(folder);
                    } else if let Some(first) = self.folders.first() {
                        self.result = Some(first.clone());
                    } else {
                        self.result = None;
                    }
                    self.done = true;
                }
                IDCANCEL => {
                    self.result = None;
                    self.done = true;
                }
                _ => {}
            }
        }
    }
}

pub fn show_bookmark_folder_picker(
    owner: HWND,
    folders: &[String],
    current: Option<&str>,
) -> Option<String> {
    let mut list_items: Vec<String> = if folders.is_empty() {
        vec!["Favorites".into(), "Rewatch".into(), "Weekend".into()]
    } else {
        folders.to_vec()
    };
    if let Some(cur) = current.map(str::trim).filter(|s| !s.is_empty()) {
        if !list_items.iter().any(|f| f.eq_ignore_ascii_case(cur)) {
            list_items.push(cur.to_string());
        }
    }
    let selected_idx = current
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|cur| list_items.iter().position(|f| f.eq_ignore_ascii_case(cur)))
        .unwrap_or(0);

    let mut state = FolderPickerState {
        theme: unsafe { ModalTheme::new() },
        list: HWND::default(),
        folders: list_items.clone(),
        done: false,
        result: None,
    };
    let s_ref = &mut state as *mut FolderPickerState;
    run_modal_window(
        owner,
        "Choose Bookmark Folder",
        380,
        290,
        |dlg, theme| unsafe {
            let st = &mut *s_ref;
            let f = theme.font;
            make_label(dlg, "Select a folder for this bookmark:", 18, 14, 344, 22, 0, f);
            st.list = create_control(
                dlg,
                w!("LISTBOX"),
                "",
                WS_TABSTOP
                    | WS_BORDER
                    | WS_VSCROLL
                    | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(LBS_NOTIFY as u32),
                Default::default(),
                18,
                40,
                344,
                148,
                ID_BM_LIST,
                f,
            );
            for item in &list_items {
                let w = wide_null(item);
                let _ = SendMessageW(
                    st.list,
                    LB_ADDSTRING,
                    None,
                    Some(LPARAM(w.as_ptr() as isize)),
                );
            }
            let _ = SendMessageW(st.list, LB_SETCURSEL, Some(WPARAM(selected_idx)), None);

            make_button(dlg, "New Folder…", 18, 198, 118, 28, ID_BM_NEW, false, f);
            make_button(dlg, "Remove Bookmark", 218, 198, 144, 28, ID_BM_REMOVE, false, f);

            make_button(dlg, "Cancel", 182, 242, 86, 32, IDCANCEL, false, f);
            make_button(dlg, "OK", 276, 242, 86, 32, IDOK, true, f);
            let _ = SetFocus(Some(st.list));
        },
        &mut state,
    );
    state.result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_filename_w_abi_size() {
        #[cfg(target_arch = "x86_64")]
        assert_eq!(std::mem::size_of::<OpenFileNameW>(), 152);
        #[cfg(target_arch = "x86")]
        assert_eq!(std::mem::size_of::<OpenFileNameW>(), 88);
    }

    #[test]
    fn option_lookup_helpers() {
        assert_eq!(find_str_idx(&HWDEC_OPTIONS, "d3d11va"), 1);
        assert_eq!(find_str_idx(&HWDEC_OPTIONS, "NO"), 4);
        assert_eq!(find_str_idx(&HWDEC_OPTIONS, "unknown"), 0);
        assert_eq!(find_i64_idx(&QUALITY_OPTIONS, 1080, 0), 0);
        assert_eq!(find_i64_idx(&QUALITY_OPTIONS, 720, 0), 1);
        assert_eq!(find_i64_idx(&QUALITY_OPTIONS, 480, 0), 2);
        assert_eq!(find_i64_idx(&QUALITY_OPTIONS, 360, 0), 3);
        assert_eq!(find_i64_idx(&QUALITY_OPTIONS, 0, 0), 4);
        assert_eq!(find_i64_idx(&QUALITY_OPTIONS, 999, 0), 0);
        assert_eq!(find_i64_idx(&SKIP_OPTIONS, 90, 2), 3);
        assert_eq!(find_i64_idx(&SKIP_OPTIONS, 999, 1), 1);
        assert_eq!(
            format_cache_stats((12, 2_097_152)),
            "Poster cache: 12 items (2.0 MB)"
        );
    }
}
