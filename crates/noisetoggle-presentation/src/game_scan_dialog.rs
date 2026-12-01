//! Native Win32 port of the modal `GameScanForm` from NoiseToggle v0.1.19.
//!
//! The scan itself happens before this dialog is shown. Each tuple is
//! `(display name, process name, executable path)`, and the returned values are
//! the selected process names.

use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreatePen, CreateSolidBrush,
    DEFAULT_CHARSET, DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    DeleteObject, DrawTextW, FillRect, GetDC, GetStockObject, HBRUSH, HDC, HFONT, HGDIOBJ,
    InvalidateRect, NULL_BRUSH, OUT_DEFAULT_PRECIS, PS_SOLID, ReleaseDC, RoundRect, SelectObject,
    SetBkColor, SetBkMode, SetTextColor, TRANSPARENT, UpdateWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    CDDS_ITEMPREPAINT, CDDS_PREPAINT, CDIS_SELECTED, CDRF_DODEFAULT, CDRF_NOTIFYITEMDRAW,
    DRAWITEMSTRUCT, EM_SETCUEBANNER, ICC_LISTVIEW_CLASSES, INITCOMMONCONTROLSEX,
    InitCommonControlsEx, LVCF_WIDTH, LVCOLUMNW, LVHITTESTINFO, LVHT_ONITEMSTATEICON, LVIF_STATE,
    LVIF_TEXT, LVIS_STATEIMAGEMASK, LVITEMW, LVM_DELETEALLITEMS, LVM_GETITEMSTATE, LVM_HITTEST,
    LVM_INSERTCOLUMNW, LVM_INSERTITEMW, LVM_SETBKCOLOR, LVM_SETEXTENDEDLISTVIEWSTYLE,
    LVM_SETITEMSTATE, LVM_SETTEXTBKCOLOR, LVM_SETTEXTCOLOR, LVS_EX_CHECKBOXES,
    LVS_EX_FULLROWSELECT, LVS_NOCOLUMNHEADER, LVS_REPORT, LVS_SHOWSELALWAYS, LVS_SINGLESEL,
    NM_CLICK, NM_CUSTOMDRAW, NMHDR, NMITEMACTIVATE, NMLVCUSTOMDRAW, ODS_DISABLED, ODS_FOCUS,
    ODS_SELECTED, ODT_BUTTON, SetWindowTheme,
};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, GetKeyState, IsWindowEnabled, SetFocus, VK_CONTROL, VK_ESCAPE, VK_MENU,
    VK_RETURN, VK_SHIFT,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    BN_CLICKED, BS_OWNERDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    EN_CHANGE, ES_AUTOHSCROLL, GWLP_USERDATA, GetClientRect, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, HMENU, ICON_BIG,
    ICON_SMALL, IDC_ARROW, IsDialogMessageW, IsWindow, LoadCursorW, PostQuitMessage,
    RegisterClassW, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SendMessageW,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
    TranslateMessage, UnregisterClassW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DRAWITEM, WM_ERASEBKGND, WM_GETFONT,
    WM_GETICON, WM_KEYDOWN, WM_KILLFOCUS, WM_NCDESTROY, WM_NOTIFY, WM_PAINT, WM_PRINT,
    WM_PRINTCLIENT, WM_SETFOCUS, WM_SETFONT, WM_SETICON, WM_SETREDRAW, WNDCLASSW, WS_CAPTION,
    WS_CHILD, WS_CLIPCHILDREN, WS_EX_CONTROLPARENT, WS_EX_DLGMODALFRAME, WS_POPUP, WS_SYSMENU,
    WS_TABSTOP, WS_VISIBLE,
};
use windows::core::{PCWSTR, PWSTR, w};

use crate::settings_general::{Rgb, palette};

const CLIENT_WIDTH: i32 = 560;
const CLIENT_HEIGHT: i32 = 462;
const UNCHECKED_STATE: u32 = 1 << 12;
const CHECKED_STATE: u32 = 2 << 12;
const FONT_FAMILY: &str = "Segoe UI Variable Text";

const ID_SEARCH: i32 = 1001;
const ID_LIST: i32 = 1002;
const ID_ADD: i32 = 1003;
const ID_CANCEL: i32 = 1004;
const ID_TITLE: i32 = 1005;
const ID_COUNT: i32 = 1006;

const FW_NORMAL: i32 = 400;
const FW_BOLD: i32 = 700;

const SEARCH_SUBCLASS_ID: usize = 0x4E51;
const LIST_SUBCLASS_ID: usize = 0x4E52;

static CLASS_SEQUENCE: AtomicU32 = AtomicU32::new(0);

#[derive(Clone)]
struct Candidate {
    display_name: String,
    process_name: String,
    path: String,
}

struct State {
    candidates: Vec<Candidate>,
    checked: HashSet<String>,
    rows: Vec<Option<usize>>,
    search: HWND,
    count: HWND,
    list: HWND,
    add: HWND,
    cancel: HWND,
    normal_font: HFONT,
    bold_font: HFONT,
    window_brush: HBRUSH,
    field_brush: HBRUSH,
    selected: Vec<String>,
    accepted: bool,
}

impl Drop for State {
    fn drop(&mut self) {
        unsafe {
            for font in [self.normal_font, self.bold_font] {
                if !font.0.is_null() {
                    let _ = DeleteObject(HGDIOBJ(font.0));
                }
            }
            for brush in [self.window_brush, self.field_brush] {
                if !brush.0.is_null() {
                    let _ = DeleteObject(HGDIOBJ(brush.0));
                }
            }
        }
    }
}

struct WindowLifetime {
    hwnd: HWND,
}

impl Drop for WindowLifetime {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(Some(self.hwnd)).as_bool() {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

struct ClassLifetime {
    instance: HINSTANCE,
    name: Vec<u16>,
}

impl Drop for ClassLifetime {
    fn drop(&mut self) {
        unsafe {
            let _ = UnregisterClassW(PCWSTR(self.name.as_ptr()), Some(self.instance));
        }
    }
}

struct OwnerDisable {
    owner: HWND,
    disabled: bool,
}

impl Drop for OwnerDisable {
    fn drop(&mut self) {
        unsafe {
            if self.disabled && IsWindow(Some(self.owner)).as_bool() {
                let _ = EnableWindow(self.owner, true);
                let _ = SetForegroundWindow(self.owner);
            }
        }
    }
}

/// Shows the modal scan dialog owned by `owner`. Cancel, close, and window
/// creation failure all return an empty vector. Accepted process names retain
/// their original casing.
pub fn show(owner: HWND, games: &[(String, String, String)]) -> Vec<String> {
    unsafe { show_inner(owner, games) }.unwrap_or_default()
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn scaled(value: i32, dpi: u32) -> i32 {
    ((value as i64 * dpi as i64 + 48) / 96) as i32
}

fn fold(text: &str) -> String {
    text.to_lowercase()
}

fn process_key(text: &str) -> String {
    text.to_lowercase()
}

fn read_text(hwnd: HWND) -> String {
    unsafe {
        let length = GetWindowTextLengthW(hwnd).max(0) as usize;
        let mut buffer = vec![0u16; length + 1];
        let read = GetWindowTextW(hwnd, &mut buffer).max(0) as usize;
        String::from_utf16_lossy(&buffer[..read])
    }
}

fn set_text(hwnd: HWND, text: &str) {
    let text = wide(text);
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(text.as_ptr()));
    }
}

unsafe fn show_inner(owner: HWND, games: &[(String, String, String)]) -> Option<Vec<String>> {
    let instance: HINSTANCE = unsafe { GetModuleHandleW(None) }.ok()?.into();
    let class_name_text = format!(
        "NoiseToggle.GameScanForm.{}",
        CLASS_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    );
    let class_name = wide(&class_name_text);

    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    let ex_style = WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT;
    let dpi = if unsafe { IsWindow(Some(owner)) }.as_bool() {
        unsafe { GetDpiForWindow(owner) }.max(96)
    } else {
        unsafe { GetDpiForSystem() }.max(96)
    };

    let mut frame = RECT {
        left: 0,
        top: 0,
        right: scaled(CLIENT_WIDTH, dpi),
        bottom: scaled(CLIENT_HEIGHT, dpi),
    };
    unsafe { AdjustWindowRectExForDpi(&mut frame, style, false, ex_style, dpi) }.ok()?;
    let width = frame.right - frame.left;
    let height = frame.bottom - frame.top;
    let (x, y) = center_position(owner, width, height);

    let window_class = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: instance,
        lpszClassName: PCWSTR(class_name.as_ptr()),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        ..Default::default()
    };
    if unsafe { RegisterClassW(&window_class) } == 0 {
        return None;
    }
    let class_lifetime = ClassLifetime {
        instance,
        name: class_name.clone(),
    };

    let counterpart = if unsafe { IsWindow(Some(owner)) }.as_bool() {
        Some(owner)
    } else {
        None
    };
    let title = wide("Scan installed games");
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            style,
            x,
            y,
            width,
            height,
            counterpart,
            None,
            Some(instance),
            None,
        )
    }
    .ok()?;
    let window_lifetime = WindowLifetime { hwnd };
    configure_dark_frame(hwnd);

    let mut state = (unsafe { build(hwnd, instance, dpi, games) })?;
    let state_pointer = (&mut *state) as *mut State;
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_pointer as isize);
        inherit_owner_icon(owner, hwnd);
    }

    let mut owner_disable = OwnerDisable {
        owner,
        disabled: false,
    };
    if unsafe { IsWindow(Some(owner)).as_bool() && IsWindowEnabled(owner).as_bool() } {
        let _ = unsafe { EnableWindow(owner, false) };
        owner_disable.disabled = true;
    }

    let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
    unsafe {
        let _ = SetForegroundWindow(hwnd);
        let initial_focus = if IsWindowEnabled(state.search).as_bool() {
            state.search
        } else {
            state.cancel
        };
        let _ = SetFocus(Some(initial_focus));
        let _ = UpdateWindow(hwnd);
    }

    let mut message = Default::default();
    while unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 == -1 {
            break;
        }
        if result.0 == 0 {
            unsafe { PostQuitMessage(message.wParam.0 as i32) };
            break;
        }
        if message.message == WM_KEYDOWN {
            let key = message.wParam.0 as u16;
            let unmodified = !dialog_modifier_pressed();
            if key == VK_ESCAPE.0 && unmodified {
                unsafe { finish(hwnd, &mut state, false) };
                continue;
            }
            if key == VK_RETURN.0 && unmodified {
                if !state.candidates.is_empty() {
                    unsafe { finish(hwnd, &mut state, true) };
                }
                continue;
            }
        }
        if unsafe { IsDialogMessageW(hwnd, &message) }.as_bool() {
            continue;
        }
        let _ = unsafe { TranslateMessage(&message) };
        unsafe { DispatchMessageW(&message) };
    }

    let accepted = state.accepted;
    let selected = std::mem::take(&mut state.selected);
    drop(owner_disable);
    drop(window_lifetime);
    drop(state);
    drop(class_lifetime);

    if accepted {
        Some(selected)
    } else {
        Some(Vec::new())
    }
}

fn configure_dark_frame(hwnd: HWND) {
    let dark = 1i32;
    let rounded = DWMWCP_ROUND;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const i32).cast(),
            size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &rounded as *const _ as *const c_void,
            size_of_val(&rounded) as u32,
        );
        for (attribute, color) in [
            (DWMWA_CAPTION_COLOR, palette::WINDOW),
            (DWMWA_BORDER_COLOR, palette::BORDER),
            (DWMWA_TEXT_COLOR, palette::PRIMARY_TEXT),
        ] {
            let value = windows::Win32::Foundation::COLORREF(
                color.0 as u32 | ((color.1 as u32) << 8) | ((color.2 as u32) << 16),
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                attribute,
                (&value as *const windows::Win32::Foundation::COLORREF).cast(),
                size_of::<windows::Win32::Foundation::COLORREF>() as u32,
            );
        }
    }
}

fn dialog_modifier_pressed() -> bool {
    [VK_SHIFT, VK_CONTROL, VK_MENU]
        .into_iter()
        .any(|key| unsafe { GetKeyState(key.0 as i32) } < 0)
}

fn center_position(owner: HWND, width: i32, height: i32) -> (i32, i32) {
    let mut bounds = RECT::default();
    if unsafe { IsWindow(Some(owner)) }.as_bool()
        && unsafe { GetWindowRect(owner, &mut bounds) }.is_ok()
    {
        (
            bounds.left + (bounds.right - bounds.left - width) / 2,
            bounds.top + (bounds.bottom - bounds.top - height) / 2,
        )
    } else {
        unsafe {
            (
                (GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CXSCREEN) - width)
                    / 2,
                (GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CYSCREEN) - height)
                    / 2,
            )
        }
    }
}

unsafe fn inherit_owner_icon(owner: HWND, hwnd: HWND) {
    for icon_kind in [ICON_BIG, ICON_SMALL] {
        let icon = unsafe {
            SendMessageW(
                owner,
                WM_GETICON,
                Some(WPARAM(icon_kind as usize)),
                Some(LPARAM(0)),
            )
        };
        if icon.0 != 0 {
            let _ = unsafe {
                SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(icon_kind as usize)),
                    Some(LPARAM(icon.0)),
                )
            };
        }
    }
}

unsafe fn build(
    hwnd: HWND,
    instance: HINSTANCE,
    dpi: u32,
    games: &[(String, String, String)],
) -> Option<Box<State>> {
    let controls = INITCOMMONCONTROLSEX {
        dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_LISTVIEW_CLASSES,
    };
    unsafe {
        let _ = InitCommonControlsEx(&controls);
    }

    let normal_font = unsafe { create_font(dpi, 9.75, FW_NORMAL) };
    let bold_font = unsafe { create_font(dpi, 11.25, FW_BOLD) };
    let window_brush = unsafe { CreateSolidBrush(colorref(palette::WINDOW)) };
    let field_brush = unsafe { CreateSolidBrush(colorref(palette::FIELD)) };
    let candidates = games
        .iter()
        .map(|(display_name, process_name, path)| Candidate {
            display_name: display_name.clone(),
            process_name: process_name.clone(),
            path: path.clone(),
        })
        .collect();
    let mut state = Box::new(State {
        candidates,
        checked: HashSet::new(),
        rows: Vec::new(),
        search: HWND::default(),
        count: HWND::default(),
        list: HWND::default(),
        add: HWND::default(),
        cancel: HWND::default(),
        normal_font,
        bold_font,
        window_brush,
        field_brush,
        selected: Vec::new(),
        accepted: false,
    });

    let mut last = None;
    let _title = unsafe {
        child(
            hwnd,
            instance,
            "STATIC",
            "Detected games/apps",
            ID_TITLE,
            bounds(dpi, 18, 14, 300, 24),
            WS_CHILD | WS_VISIBLE,
            WINDOW_EX_STYLE(0),
            state.bold_font,
            &mut last,
        )?
    };
    state.search = unsafe {
        child(
            hwnd,
            instance,
            "EDIT",
            "",
            ID_SEARCH,
            bounds(dpi, 18, 44, 524, 28),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            WINDOW_EX_STYLE(0),
            state.normal_font,
            &mut last,
        )?
    };
    let placeholder = wide("Search by game name or .exe");
    unsafe {
        let _ = SetWindowTheme(state.search, w!(" "), PCWSTR::null());
        SendMessageW(
            state.search,
            EM_SETCUEBANNER,
            Some(WPARAM(0)),
            Some(LPARAM(placeholder.as_ptr() as isize)),
        );
        let _ = SetWindowSubclass(
            state.search,
            Some(search_subclass_proc),
            SEARCH_SUBCLASS_ID,
            0,
        );
    }
    state.count = unsafe {
        child(
            hwnd,
            instance,
            "STATIC",
            "",
            ID_COUNT,
            bounds(dpi, 18, 79, 524, 20),
            WS_CHILD | WS_VISIBLE,
            WINDOW_EX_STYLE(0),
            state.normal_font,
            &mut last,
        )?
    };
    state.list = unsafe {
        child(
            hwnd,
            instance,
            "SysListView32",
            "",
            ID_LIST,
            bounds(dpi, 18, 104, 524, 288),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WINDOW_STYLE(LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS | LVS_NOCOLUMNHEADER),
            WINDOW_EX_STYLE(0),
            state.normal_font,
            &mut last,
        )?
    };
    unsafe {
        SendMessageW(
            state.list,
            LVM_SETEXTENDEDLISTVIEWSTYLE,
            Some(WPARAM(0)),
            Some(LPARAM((LVS_EX_CHECKBOXES | LVS_EX_FULLROWSELECT) as isize)),
        );
    }
    unsafe {
        let _ = SendMessageW(
            state.list,
            LVM_SETBKCOLOR,
            Some(WPARAM(0)),
            Some(LPARAM(colorref(palette::FIELD).0 as isize)),
        );
        let _ = SendMessageW(
            state.list,
            LVM_SETTEXTBKCOLOR,
            Some(WPARAM(0)),
            Some(LPARAM(colorref(palette::FIELD).0 as isize)),
        );
        let _ = SendMessageW(
            state.list,
            LVM_SETTEXTCOLOR,
            Some(WPARAM(0)),
            Some(LPARAM(colorref(palette::PRIMARY_TEXT).0 as isize)),
        );
        let _ = SetWindowTheme(state.list, w!("DarkMode_Explorer"), PCWSTR::null());
        let _ = SetWindowSubclass(state.list, Some(list_subclass_proc), LIST_SUBCLASS_ID, 0);
    }
    let mut column = LVCOLUMNW {
        mask: LVCF_WIDTH,
        cx: scaled(500, dpi),
        ..Default::default()
    };
    unsafe {
        SendMessageW(
            state.list,
            LVM_INSERTCOLUMNW,
            Some(WPARAM(0)),
            Some(LPARAM((&mut column) as *mut LVCOLUMNW as isize)),
        );
    }

    state.add = unsafe {
        child(
            hwnd,
            instance,
            "BUTTON",
            "Add selected",
            ID_ADD,
            bounds(dpi, 332, 412, 98, 30),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
            WINDOW_EX_STYLE(0),
            state.normal_font,
            &mut last,
        )?
    };
    state.cancel = unsafe {
        child(
            hwnd,
            instance,
            "BUTTON",
            "Cancel",
            ID_CANCEL,
            bounds(dpi, 440, 412, 98, 30),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
            WINDOW_EX_STYLE(0),
            state.normal_font,
            &mut last,
        )?
    };

    unsafe { apply_filter(&mut state) };
    if state.candidates.is_empty() {
        unsafe { insert_placeholder(&mut state, "No new games/apps found") };
        unsafe {
            let _ = EnableWindow(state.search, false);
            let _ = EnableWindow(state.list, false);
            let _ = EnableWindow(state.add, false);
        }
    }
    Some(state)
}

fn bounds(dpi: u32, x: i32, y: i32, width: i32, height: i32) -> (i32, i32, i32, i32) {
    (
        scaled(x, dpi),
        scaled(y, dpi),
        scaled(width, dpi),
        scaled(height, dpi),
    )
}

unsafe fn create_font(dpi: u32, points: f32, weight: i32) -> HFONT {
    let height = -((points * dpi as f32 / 72.0).round() as i32);
    let face = wide(FONT_FAMILY);
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            PCWSTR(face.as_ptr()),
        )
    }
}

fn colorref(color: Rgb) -> COLORREF {
    COLORREF(color.0 as u32 | ((color.1 as u32) << 8) | ((color.2 as u32) << 16))
}

fn fill(hdc: HDC, bounds: &RECT, color: Rgb) {
    if hdc.is_invalid() || bounds.right <= bounds.left || bounds.bottom <= bounds.top {
        return;
    }
    let brush = unsafe { CreateSolidBrush(colorref(color)) };
    if brush.0.is_null() {
        return;
    }
    unsafe {
        let _ = FillRect(hdc, bounds, brush);
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

fn draw_control_frame(hwnd: HWND, hdc: HDC) {
    if hdc.is_invalid() {
        return;
    }
    let mut bounds = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut bounds) }.is_err()
        || bounds.right <= bounds.left
        || bounds.bottom <= bounds.top
    {
        return;
    }
    let border = if unsafe { GetFocus() } == hwnd {
        palette::FOCUS
    } else {
        palette::FIELD_BORDER
    };
    let edges = [
        RECT {
            left: bounds.left,
            top: bounds.top,
            right: bounds.right,
            bottom: bounds.top + 1,
        },
        RECT {
            left: bounds.left,
            top: bounds.bottom - 1,
            right: bounds.right,
            bottom: bounds.bottom,
        },
        RECT {
            left: bounds.left,
            top: bounds.top,
            right: bounds.left + 1,
            bottom: bounds.bottom,
        },
        RECT {
            left: bounds.right - 1,
            top: bounds.top,
            right: bounds.right,
            bottom: bounds.bottom,
        },
    ];
    for edge in edges {
        fill(hdc, &edge, border);
    }
}

unsafe fn draw_dialog_button(item: &DRAWITEMSTRUCT, primary: bool) {
    let disabled = item.itemState.0 & ODS_DISABLED.0 != 0;
    let pressed = item.itemState.0 & ODS_SELECTED.0 != 0;
    let focused = item.itemState.0 & ODS_FOCUS.0 != 0 || unsafe { GetFocus() } == item.hwndItem;

    fill(item.hDC, &item.rcItem, palette::WINDOW);
    let (fill_color, border_color, text_color) = if disabled {
        (palette::FIELD, palette::BORDER, palette::FAINT_TEXT)
    } else if primary {
        (
            palette::PRIMARY_FILL,
            palette::PRIMARY_FILL,
            palette::ON_ACCENT,
        )
    } else if pressed {
        (palette::HOVER, palette::FIELD_BORDER, palette::PRIMARY_TEXT)
    } else {
        (palette::FIELD, palette::FIELD_BORDER, palette::PRIMARY_TEXT)
    };

    let width = item.rcItem.right - item.rcItem.left;
    let height = item.rcItem.bottom - item.rcItem.top;
    if width <= 1 || height <= 1 {
        return;
    }

    let dpi = unsafe { GetDpiForWindow(item.hwndItem) }.max(96);
    let bounds = RECT {
        left: item.rcItem.left,
        top: item.rcItem.top,
        right: item.rcItem.left + width,
        bottom: item.rcItem.top + height,
    };
    paint_button_surface(item.hDC, &bounds, fill_color, border_color, dpi);
    if focused && !disabled {
        paint_button_focus(item.hDC, &bounds, dpi);
    }

    let mut label = wide(&read_text(item.hwndItem));
    if label.len() > 1 {
        let font = HFONT(
            unsafe { SendMessageW(item.hwndItem, WM_GETFONT, Some(WPARAM(0)), Some(LPARAM(0))) }.0
                as *mut c_void,
        );
        unsafe {
            if !font.0.is_null() {
                SelectObject(item.hDC, HGDIOBJ(font.0));
            }
            let _ = SetBkMode(item.hDC, TRANSPARENT);
            let _ = SetTextColor(item.hDC, colorref(text_color));
            let mut text_rect = RECT {
                left: 6,
                top: 0,
                right: width - 6,
                bottom: height,
            };
            let _ = DrawTextW(
                item.hDC,
                &mut label,
                &mut text_rect,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
    }
}

fn paint_button_surface(hdc: HDC, bounds: &RECT, fill_color: Rgb, border_color: Rgb, dpi: u32) {
    let brush = unsafe { CreateSolidBrush(colorref(fill_color)) };
    let pen = unsafe { CreatePen(PS_SOLID, 1, colorref(border_color)) };
    if brush.0.is_null() || pen.0.is_null() {
        unsafe {
            if !brush.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(brush.0));
            }
            if !pen.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(pen.0));
            }
        }
        return;
    }
    let diameter = scaled(14, dpi);
    unsafe {
        let old_brush = SelectObject(hdc, HGDIOBJ(brush.0));
        let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = RoundRect(
            hdc,
            bounds.left,
            bounds.top,
            bounds.right - 1,
            bounds.bottom - 1,
            diameter,
            diameter,
        );
        SelectObject(hdc, old_brush);
        SelectObject(hdc, old_pen);
        let _ = DeleteObject(HGDIOBJ(brush.0));
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}

fn paint_button_focus(hdc: HDC, bounds: &RECT, dpi: u32) {
    let pen = unsafe { CreatePen(PS_SOLID, 1, colorref(palette::FOCUS)) };
    if pen.0.is_null() {
        return;
    }
    let inset = scaled(2, dpi);
    let diameter = scaled(10, dpi);
    unsafe {
        let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
        let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = RoundRect(
            hdc,
            bounds.left + inset,
            bounds.top + inset,
            bounds.right - inset,
            bounds.bottom - inset,
            diameter,
            diameter,
        );
        SelectObject(hdc, old_brush);
        SelectObject(hdc, old_pen);
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}

unsafe extern "system" fn search_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    _refdata: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let _ =
            unsafe { RemoveWindowSubclass(hwnd, Some(search_subclass_proc), SEARCH_SUBCLASS_ID) };
        return unsafe { DefSubclassProc(hwnd, msg, wp, lp) };
    }

    let result = unsafe { DefSubclassProc(hwnd, msg, wp, lp) };
    match msg {
        WM_SETFOCUS | WM_KILLFOCUS => {
            let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
        }
        WM_PAINT => {
            let hdc = unsafe { GetDC(Some(hwnd)) };
            if !hdc.is_invalid() {
                draw_control_frame(hwnd, hdc);
                let _ = unsafe { ReleaseDC(Some(hwnd), hdc) };
            }
        }
        WM_PRINT | WM_PRINTCLIENT => {
            let hdc = HDC(wp.0 as *mut c_void);
            draw_control_frame(hwnd, hdc);
        }
        _ => {}
    }
    result
}

unsafe extern "system" fn list_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    _refdata: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let _ = unsafe { RemoveWindowSubclass(hwnd, Some(list_subclass_proc), LIST_SUBCLASS_ID) };
        return unsafe { DefSubclassProc(hwnd, msg, wp, lp) };
    }

    let result = unsafe { DefSubclassProc(hwnd, msg, wp, lp) };
    match msg {
        WM_SETFOCUS | WM_KILLFOCUS => {
            let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
        }
        WM_PAINT => {
            let hdc = unsafe { GetDC(Some(hwnd)) };
            if !hdc.is_invalid() {
                draw_control_frame(hwnd, hdc);
                let _ = unsafe { ReleaseDC(Some(hwnd), hdc) };
            }
        }
        WM_PRINT | WM_PRINTCLIENT => {
            let hdc = HDC(wp.0 as *mut c_void);
            draw_control_frame(hwnd, hdc);
        }
        _ => {}
    }
    result
}

unsafe fn handle_custom_draw(state: &State, lp: LPARAM) -> LRESULT {
    if lp.0 == 0 {
        return LRESULT(CDRF_DODEFAULT as isize);
    }
    let draw = unsafe { &mut *(lp.0 as *mut NMLVCUSTOMDRAW) };
    match draw.nmcd.dwDrawStage {
        CDDS_PREPAINT => LRESULT(CDRF_NOTIFYITEMDRAW as isize),
        CDDS_ITEMPREPAINT => {
            let row = draw.nmcd.dwItemSpec;
            let placeholder = state
                .rows
                .get(row)
                .is_none_or(|candidate| candidate.is_none());
            let selected = draw.nmcd.uItemState.contains(CDIS_SELECTED);
            draw.clrText = colorref(if placeholder {
                palette::SECONDARY_TEXT
            } else {
                palette::PRIMARY_TEXT
            });
            draw.clrTextBk = colorref(if selected {
                palette::SELECTED
            } else {
                palette::FIELD
            });
            LRESULT(CDRF_DODEFAULT as isize)
        }
        _ => LRESULT(CDRF_DODEFAULT as isize),
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn child(
    parent: HWND,
    instance: HINSTANCE,
    class: &str,
    text: &str,
    id: i32,
    bounds: (i32, i32, i32, i32),
    style: WINDOW_STYLE,
    ex_style: WINDOW_EX_STYLE,
    font: HFONT,
    last: &mut Option<HWND>,
) -> Option<HWND> {
    let class = wide(class);
    let text = wide(text);
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            PCWSTR(class.as_ptr()),
            PCWSTR(text.as_ptr()),
            style,
            bounds.0,
            bounds.1,
            bounds.2,
            bounds.3,
            Some(parent),
            Some(HMENU(id as *mut c_void)),
            Some(instance),
            None,
        )
    }
    .ok()?;
    unsafe {
        SendMessageW(
            hwnd,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
        if let Some(previous) = *last {
            let _ = SetWindowPos(
                hwnd,
                Some(previous),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
    *last = Some(hwnd);
    Some(hwnd)
}

unsafe fn apply_filter(state: &mut State) {
    unsafe { persist_checked(state) };
    let query = read_text(state.search);
    let query = query.trim();
    let needle = fold(query);
    let filtered: Vec<usize> = state
        .candidates
        .iter()
        .enumerate()
        .filter(|(_, candidate)| {
            needle.is_empty()
                || fold(&candidate.display_name).contains(&needle)
                || fold(&candidate.process_name).contains(&needle)
                || fold(&candidate.path).contains(&needle)
        })
        .map(|(index, _)| index)
        .collect();

    unsafe {
        SendMessageW(state.list, WM_SETREDRAW, Some(WPARAM(0)), Some(LPARAM(0)));
        SendMessageW(
            state.list,
            LVM_DELETEALLITEMS,
            Some(WPARAM(0)),
            Some(LPARAM(0)),
        );
    }
    state.rows.clear();
    for &candidate_index in &filtered {
        let candidate = &state.candidates[candidate_index];
        let text = format!("{} ({})", candidate.display_name, candidate.process_name);
        let is_checked = state
            .checked
            .contains(&process_key(&candidate.process_name));
        unsafe { insert_row(state, &text, Some(candidate_index), is_checked) };
    }
    if filtered.is_empty() {
        unsafe { insert_placeholder(state, "No matching games/apps found") };
    }
    unsafe {
        SendMessageW(state.list, WM_SETREDRAW, Some(WPARAM(1)), Some(LPARAM(0)));
        let _ = InvalidateRect(Some(state.list), None, true);
    }
    set_text(
        state.count,
        &format!(
            "{} shown / {} detected",
            filtered.len(),
            state.candidates.len()
        ),
    );
}

unsafe fn persist_checked(state: &mut State) {
    let mut checked_visible = Vec::new();
    let mut unchecked_visible = Vec::new();
    for (row, candidate) in state.rows.iter().enumerate() {
        let Some(candidate_index) = *candidate else {
            continue;
        };
        let key = process_key(&state.candidates[candidate_index].process_name);
        if unsafe { row_is_checked(state.list, row) } {
            checked_visible.push(key);
        } else {
            unchecked_visible.push(key);
        }
    }
    for key in checked_visible {
        state.checked.insert(key);
    }
    for key in unchecked_visible {
        state.checked.remove(&key);
    }
}

unsafe fn insert_placeholder(state: &mut State, text: &str) {
    unsafe { insert_row(state, text, None, false) };
}

unsafe fn insert_row(state: &mut State, text: &str, candidate_index: Option<usize>, checked: bool) {
    let mut text = wide(text);
    let mut item = LVITEMW {
        mask: LVIF_TEXT,
        iItem: state.rows.len() as i32,
        pszText: PWSTR(text.as_mut_ptr()),
        cchTextMax: text.len() as i32,
        ..Default::default()
    };
    unsafe {
        SendMessageW(
            state.list,
            LVM_INSERTITEMW,
            Some(WPARAM(0)),
            Some(LPARAM((&mut item) as *mut LVITEMW as isize)),
        );
        set_row_checked(state.list, state.rows.len(), checked);
    }
    state.rows.push(candidate_index);
}

unsafe fn set_row_checked(list: HWND, row: usize, checked: bool) {
    let image = if checked {
        CHECKED_STATE
    } else {
        UNCHECKED_STATE
    };
    let mut item = LVITEMW {
        mask: LVIF_STATE,
        state: LVIS_STATEIMAGEMASK,
        stateMask: LVIS_STATEIMAGEMASK,
        ..Default::default()
    };
    item.state.0 = image;
    unsafe {
        SendMessageW(
            list,
            LVM_SETITEMSTATE,
            Some(WPARAM(row)),
            Some(LPARAM((&mut item) as *mut LVITEMW as isize)),
        );
    }
}

unsafe fn row_is_checked(list: HWND, row: usize) -> bool {
    let state = unsafe {
        SendMessageW(
            list,
            LVM_GETITEMSTATE,
            Some(WPARAM(row)),
            Some(LPARAM(LVIS_STATEIMAGEMASK.0 as isize)),
        )
    }
    .0 as u32;
    state & LVIS_STATEIMAGEMASK.0 == CHECKED_STATE
}

unsafe fn finish(hwnd: HWND, state: &mut State, accept: bool) {
    if accept {
        unsafe { accept_selection(state) };
        state.accepted = true;
    } else {
        state.selected.clear();
        state.accepted = false;
    }
    let _ = unsafe { DestroyWindow(hwnd) };
}

unsafe fn accept_selection(state: &mut State) {
    unsafe { persist_checked(state) };
    let mut selected_keys = HashSet::new();
    let mut selected = Vec::new();

    for (row, candidate) in state.rows.iter().enumerate() {
        let Some(candidate_index) = *candidate else {
            continue;
        };
        if !unsafe { row_is_checked(state.list, row) } {
            continue;
        }
        let candidate = &state.candidates[candidate_index];
        let key = process_key(&candidate.process_name);
        if selected_keys.insert(key) {
            selected.push(candidate.process_name.clone());
        }
    }
    for candidate in &state.candidates {
        let key = process_key(&candidate.process_name);
        if state.checked.contains(&key) && selected_keys.insert(key) {
            selected.push(candidate.process_name.clone());
        }
    }
    state.selected = selected;
}

unsafe fn state_ptr(hwnd: HWND) -> *mut State {
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let state = unsafe { state_ptr(hwnd) };
    match msg {
        WM_COMMAND => {
            let Some(state) = (unsafe { state.as_mut() }) else {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            };
            let id = (wp.0 & 0xffff) as i32;
            let notification = ((wp.0 >> 16) & 0xffff) as u32;
            if id == ID_SEARCH && notification == EN_CHANGE {
                unsafe { apply_filter(state) };
            } else if id == ID_ADD && notification == BN_CLICKED {
                unsafe { finish(hwnd, state, true) };
            } else if id == ID_CANCEL && notification == BN_CLICKED {
                unsafe { finish(hwnd, state, false) };
            }
            LRESULT(0)
        }
        WM_NOTIFY => {
            let Some(state) = (unsafe { state.as_mut() }) else {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            };
            if lp.0 == 0 {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            }
            let header = unsafe { &*(lp.0 as *const NMHDR) };
            if header.hwndFrom == state.list && header.code == NM_CUSTOMDRAW {
                return unsafe { handle_custom_draw(state, lp) };
            }
            if header.hwndFrom == state.list && header.code == NM_CLICK {
                let activation = unsafe { &*(lp.0 as *const NMITEMACTIVATE) };
                if activation.iItem >= 0 {
                    let mut hit = LVHITTESTINFO {
                        pt: activation.ptAction,
                        ..Default::default()
                    };
                    unsafe {
                        SendMessageW(
                            state.list,
                            LVM_HITTEST,
                            Some(WPARAM(0)),
                            Some(LPARAM((&mut hit) as *mut LVHITTESTINFO as isize)),
                        );
                    }
                    if hit.iItem == activation.iItem && hit.flags.0 & LVHT_ONITEMSTATEICON.0 == 0 {
                        let row = activation.iItem as usize;
                        let checked = !unsafe { row_is_checked(state.list, row) };
                        unsafe { set_row_checked(state.list, row, checked) };
                        let _ = unsafe { SetFocus(Some(state.list)) };
                    }
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        WM_DRAWITEM => {
            let Some(state) = (unsafe { state.as_ref() }) else {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            };
            if lp.0 == 0 {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            }
            let item = unsafe { &*(lp.0 as *const DRAWITEMSTRUCT) };
            if item.CtlType == ODT_BUTTON {
                let primary = item.CtlID as i32 == ID_ADD;
                unsafe { draw_dialog_button(item, primary) };
                return LRESULT(1);
            }
            let _ = state;
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        WM_ERASEBKGND => {
            let Some(state) = (unsafe { state.as_ref() }) else {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            };
            let mut client = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut client);
                FillRect(HDC(wp.0 as *mut c_void), &client, state.window_brush);
            }
            LRESULT(1)
        }
        WM_CTLCOLORSTATIC => {
            let Some(state) = (unsafe { state.as_ref() }) else {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            };
            let hdc = HDC(wp.0 as *mut c_void);
            let control = HWND(lp.0 as *mut c_void);
            let color = if control == state.count {
                palette::SECONDARY_TEXT
            } else {
                palette::PRIMARY_TEXT
            };
            unsafe {
                let _ = SetBkMode(hdc, TRANSPARENT);
                let _ = SetTextColor(hdc, colorref(color));
            }
            LRESULT(state.window_brush.0 as isize)
        }
        WM_CTLCOLOREDIT => {
            let Some(state) = (unsafe { state.as_ref() }) else {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            };
            let hdc = HDC(wp.0 as *mut c_void);
            unsafe {
                let _ = SetBkColor(hdc, colorref(palette::FIELD));
                let _ = SetTextColor(hdc, colorref(palette::PRIMARY_TEXT));
                let _ = SetBkMode(hdc, windows::Win32::Graphics::Gdi::OPAQUE);
            }
            LRESULT(state.field_brush.0 as isize)
        }
        WM_CTLCOLORBTN => {
            let Some(state) = (unsafe { state.as_ref() }) else {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            };
            LRESULT(state.window_brush.0 as isize)
        }
        WM_CLOSE => {
            if let Some(state) = unsafe { state.as_mut() } {
                state.selected.clear();
                state.accepted = false;
            }
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_NCDESTROY => unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wp, lp)
        },
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_controls_fit_the_scaled_client_at_supported_scales() {
        for dpi in [96u32, 120, 144, 192] {
            let width = scaled(CLIENT_WIDTH, dpi);
            let height = scaled(CLIENT_HEIGHT, dpi);
            let list = bounds(dpi, 18, 104, 524, 288);
            let add = bounds(dpi, 332, 412, 98, 30);
            let cancel = bounds(dpi, 440, 412, 98, 30);
            assert!(list.0 + list.2 <= width && list.1 + list.3 <= height);
            assert!(add.0 + add.2 <= cancel.0);
            assert!(cancel.0 + cancel.2 <= width && cancel.1 + cancel.3 <= height);
        }
    }
}
