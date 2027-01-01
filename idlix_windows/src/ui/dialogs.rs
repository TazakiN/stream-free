#![allow(dead_code)]

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Once;

use idlix_windows::models::AppSettings;
use idlix_windows::store::Store;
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
    SetWindowPos, ShowWindow, TranslateMessage, BM_GETCHECK, BM_SETCHECK,
    BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL,
    CBN_SELCHANGE, CBS_DROPDOWNLIST, CS_HREDRAW, CS_VREDRAW, ES_AUTOHSCROLL, GWLP_USERDATA,
    IDC_ARROW, LBN_DBLCLK, LB_ADDSTRING, LB_GETCURSEL, LB_GETTEXT, LB_GETTEXTLEN, LB_SETCURSEL,
    LBS_NOTIFY, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MSG, SWP_NOZORDER,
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

pub fn show_settings_dialog(
    owner: HWND,
    store: &Store,
    cache_stats: (usize, u64),
    on_clear_cache: &mut dyn FnMut() -> (usize, u64),
) -> Option<AppSettings> {
    super::settings_dialog::show_settings_dialog(owner, store, cache_stats, on_clear_cache)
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
}
