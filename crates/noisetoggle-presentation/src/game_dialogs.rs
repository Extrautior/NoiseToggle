//! Native Win32 port of the modal `RunningProcessPickerForm` from NoiseToggle
//! v0.1.19. The caller supplies `(normalized process name, main window title)`
//! tuples, keeping process enumeration outside the presentation layer.
//!
//! Presentation redesign: matte graphite window, field-coloured owner-drawn
//! list, restrained blue selection and primary action, Segoe UI Variable Text.
//! The native LISTBOX keeps its selection, scroll and keyboard behaviour; the
//! owner-disabled modal lifetime is unchanged.

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicU32, Ordering};

use noisetoggle_config::{GameRule, ordinal_ignore_case_cmp, ordinal_ignore_case_eq};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreatePen, CreateSolidBrush,
    DEFAULT_CHARSET, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    DeleteObject, DrawTextW, FillRect, GetDC, GetMonitorInfoW, GetStockObject, HBRUSH, HDC, HFONT,
    HGDIOBJ, InvalidateRect, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow, NULL_BRUSH,
    OUT_DEFAULT_PRECIS, PS_SOLID, ReleaseDC, RoundRect, SelectObject, SetBkColor, SetBkMode,
    SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED, ODT_BUTTON, ODT_LISTBOX, SetWindowTheme,
};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, IsWindowEnabled, SetActiveWindow, SetFocus,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use crate::icon::AppIcon;
use crate::settings_general::{Rgb, palette, scale};

const CLIENT_WIDTH: i32 = 420;
const CLIENT_HEIGHT: i32 = 420;
const BUTTON_WIDTH: i32 = 104;
const BUTTON_HEIGHT: i32 = 30;
const LIST_ROW_HEIGHT: i32 = 34;
const FONT_FAMILY: &str = "Segoe UI Variable Text";

const PROCESS_LIST_ID: usize = 100;
const HEADING_ID: usize = 101;
const SUBTITLE_ID: usize = 102;
const ADD_BUTTON_ID: usize = IDOK.0 as usize;
const CANCEL_BUTTON_ID: usize = IDCANCEL.0 as usize;

const FW_NORMAL: i32 = 400;
const FW_BOLD: i32 = 700;
const LIST_SUBCLASS_ID: usize = 0x4E50;

static CLASS_SEQUENCE: AtomicU32 = AtomicU32::new(0);

struct PickerItem {
    process_name: String,
    window_title: String,
}

impl PickerItem {
    fn display_text(&self) -> String {
        format!("{} - {}", self.process_name, self.window_title)
    }
}

struct State {
    items: Vec<PickerItem>,
    list: HWND,
    heading: HWND,
    subtitle: HWND,
    fonts: [HFONT; 2],
    window_brush: HBRUSH,
    field_brush: HBRUSH,
    selected: Option<GameRule>,
    _icon: AppIcon,
}

impl Drop for State {
    fn drop(&mut self) {
        unsafe {
            for font in self.fonts {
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

/// Unregisters the per-call window class after the window and its children are gone.
struct ClassRegistration {
    name: Vec<u16>,
    instance: HINSTANCE,
}

impl Drop for ClassRegistration {
    fn drop(&mut self) {
        unsafe {
            let _ = UnregisterClassW(PCWSTR(self.name.as_ptr()), Some(self.instance));
        }
    }
}

/// Mirrors `Form.ShowDialog(owner)`: the owner is disabled for the modal lifetime
/// and restored only if it was enabled before the picker opened.
struct OwnerLifetime {
    owner: HWND,
    restore: bool,
}

impl OwnerLifetime {
    unsafe fn disable(owner: HWND) -> Self {
        let restore = unsafe {
            !owner.is_invalid()
                && IsWindow(Some(owner)).as_bool()
                && IsWindowEnabled(owner).as_bool()
        };
        if restore {
            unsafe {
                let _ = EnableWindow(owner, false);
            }
        }
        Self { owner, restore }
    }
}

impl Drop for OwnerLifetime {
    fn drop(&mut self) {
        if self.restore {
            unsafe {
                if IsWindow(Some(self.owner)).as_bool() {
                    let _ = EnableWindow(self.owner, true);
                    let _ = SetActiveWindow(self.owner);
                }
            }
        }
    }
}

/// Destroys the native window before its borrowed `State` allocation is released.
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

/// Shows the original fixed-size running-process picker and returns the selected
/// rule. Cancellation, an empty list, or a failed dialog creation all return
/// `None`.
pub fn pick_process(owner: HWND, processes: &[(String, String)]) -> Option<GameRule> {
    pick_process_with_text(owner, processes, &PickerText::APP_RULE)
}

/// Window caption, heading and one-line explanation of the running-app picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PickerText {
    pub caption: &'static str,
    pub heading: &'static str,
    pub subtitle: &'static str,
}

impl PickerText {
    /// The App rules "Add running app" picker.
    pub const APP_RULE: Self = Self {
        caption: "Add running app",
        heading: "Select a running game or app",
        subtitle: "Choose a process to save as an app rule.",
    };

    /// Settings > Integrations > Discord screen share.
    pub const SCREEN_SHARE_EXCLUSION: Self = Self {
        caption: "Exclude app from screen share",
        heading: "Select a running app",
        subtitle: "Its audio is left out of Discord screen share.",
    };
}

/// The running-process picker with caller-supplied wording. The selected
/// process is returned as a default rule; callers that only need the name
/// read `process_name`.
pub fn pick_process_with_text(
    owner: HWND,
    processes: &[(String, String)],
    text: &PickerText,
) -> Option<GameRule> {
    unsafe { show(owner, processes, text) }
}

unsafe fn show(owner: HWND, processes: &[(String, String)], text: &PickerText) -> Option<GameRule> {
    let instance: HINSTANCE = unsafe { GetModuleHandleW(None) }.ok()?.into();
    let icon = AppIcon::load(include_bytes!("../../../assets/noisetoggle.ico"));
    let class_name = format!(
        "NoiseToggle.RunningProcessPickerForm.{}",
        CLASS_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    );
    let class_name = wide(&class_name);
    let caption = wide(text.caption);

    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    let ex_style = WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT;
    let dpi = owner_dpi(owner);
    let (width, height) = window_size(dpi)?;
    let (x, y) = centered_position(owner, width, height);

    let window_class = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: instance,
        hIcon: icon.handle(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    if unsafe { RegisterClassW(&window_class) } == 0 {
        return None;
    }
    let class = ClassRegistration {
        name: class_name,
        instance,
    };

    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            PCWSTR(class.name.as_ptr()),
            PCWSTR(caption.as_ptr()),
            style,
            x,
            y,
            width,
            height,
            Some(owner),
            None,
            Some(instance),
            None,
        )
    }
    .ok()?;
    configure_dark_frame(hwnd);

    // Drops run in reverse order: window, owner, state, class registration.
    let mut state: Option<Box<State>>;
    let owner_lifetime = unsafe { OwnerLifetime::disable(owner) };
    let window = WindowLifetime { hwnd };
    state = Some(Box::new(unsafe {
        build(hwnd, instance, processes, icon, text)?
    }));
    let state_pointer = state
        .as_mut()
        .map_or(std::ptr::null_mut(), |state| &mut **state);
    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_pointer as isize) };

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetFocus(Some(state.as_ref()?.list));
    }
    unsafe { run_modal_loop(hwnd) };

    let selected = state.as_ref().and_then(|state| state.selected.clone());
    drop(window);
    drop(owner_lifetime);
    drop(state);
    drop(class);
    selected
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
            let color = colorref(color);
            let _ = DwmSetWindowAttribute(
                hwnd,
                attribute,
                (&color as *const COLORREF).cast(),
                size_of_val(&color) as u32,
            );
        }
    }
}

unsafe fn build(
    hwnd: HWND,
    instance: HINSTANCE,
    processes: &[(String, String)],
    icon: AppIcon,
    text: &PickerText,
) -> Option<State> {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let fonts = [unsafe { create_font(dpi, 11.25, FW_BOLD) }, unsafe {
        create_font(dpi, 9.75, FW_NORMAL)
    }];
    let window_brush = unsafe { CreateSolidBrush(colorref(palette::WINDOW)) };
    let field_brush = unsafe { CreateSolidBrush(colorref(palette::FIELD)) };
    let mut state = State {
        items: prepare_items(processes),
        list: HWND::default(),
        heading: HWND::default(),
        subtitle: HWND::default(),
        fonts,
        window_brush,
        field_brush,
        selected: None,
        _icon: icon,
    };

    unsafe {
        let _ = SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_BIG as usize)),
            Some(LPARAM(state._icon.handle().0 as isize)),
        );
        let _ = SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_SMALL as usize)),
            Some(LPARAM(state._icon.handle().0 as isize)),
        );
    }

    let mut previous = None;
    unsafe {
        state.heading = create_child(
            hwnd,
            instance,
            w!("STATIC"),
            text.heading,
            scaled_rect(20, 14, 380, 24, dpi),
            HEADING_ID,
            state.fonts[0],
            WS_CHILD | WS_VISIBLE,
            WINDOW_EX_STYLE(0),
            &mut previous,
        )?;
        state.subtitle = create_child(
            hwnd,
            instance,
            w!("STATIC"),
            text.subtitle,
            scaled_rect(20, 41, 380, 20, dpi),
            SUBTITLE_ID,
            state.fonts[1],
            WS_CHILD | WS_VISIBLE,
            WINDOW_EX_STYLE(0),
            &mut previous,
        )?;
        state.list = create_child(
            hwnd,
            instance,
            w!("LISTBOX"),
            "",
            scaled_rect(20, 68, 380, 296, dpi),
            PROCESS_LIST_ID,
            state.fonts[1],
            WS_CHILD
                | WS_VISIBLE
                | WS_VSCROLL
                | WS_TABSTOP
                | WINDOW_STYLE(LBS_NOTIFY as u32)
                | WINDOW_STYLE(LBS_HASSTRINGS as u32)
                | WINDOW_STYLE(LBS_OWNERDRAWFIXED as u32)
                | WINDOW_STYLE(LBS_NOINTEGRALHEIGHT as u32),
            WINDOW_EX_STYLE(0),
            &mut previous,
        )?;
        let _ = SendMessageW(
            state.list,
            LB_SETITEMHEIGHT,
            Some(WPARAM(0)),
            Some(LPARAM(scale(LIST_ROW_HEIGHT, dpi) as isize)),
        );
        let _ = SetWindowTheme(state.list, w!("DarkMode_Explorer"), PCWSTR::null());
        let _ = SetWindowSubclass(state.list, Some(list_subclass_proc), LIST_SUBCLASS_ID, 0);
        let _add = create_child(
            hwnd,
            instance,
            w!("BUTTON"),
            "Add",
            scaled_rect(192, 376, BUTTON_WIDTH, BUTTON_HEIGHT, dpi),
            ADD_BUTTON_ID,
            state.fonts[1],
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
            WINDOW_EX_STYLE(0),
            &mut previous,
        )?;
        let _cancel = create_child(
            hwnd,
            instance,
            w!("BUTTON"),
            "Cancel",
            scaled_rect(296, 376, BUTTON_WIDTH, BUTTON_HEIGHT, dpi),
            CANCEL_BUTTON_ID,
            state.fonts[1],
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
            WINDOW_EX_STYLE(0),
            &mut previous,
        )?;
    }

    populate_list(state.list, &state.items);
    Some(state)
}

fn prepare_items(processes: &[(String, String)]) -> Vec<PickerItem> {
    let mut items: Vec<PickerItem> = Vec::new();
    for (process_name, window_title) in processes {
        if window_title.trim().is_empty() {
            continue;
        }
        if items
            .iter()
            .any(|item| ordinal_ignore_case_eq(&item.process_name, process_name))
        {
            continue;
        }
        items.push(PickerItem {
            process_name: process_name.clone(),
            window_title: window_title.clone(),
        });
    }
    items.sort_by(|left, right| ordinal_ignore_case_cmp(&left.process_name, &right.process_name));
    items
}

fn populate_list(list: HWND, items: &[PickerItem]) {
    unsafe {
        let _ = SendMessageW(list, LB_RESETCONTENT, Some(WPARAM(0)), Some(LPARAM(0)));
        for item in items {
            let text = wide(&item.display_text());
            let _ = SendMessageW(
                list,
                LB_ADDSTRING,
                Some(WPARAM(0)),
                Some(LPARAM(text.as_ptr() as isize)),
            );
        }
    }
}

fn accept_selection(state: &mut State) -> bool {
    let selected =
        unsafe { SendMessageW(state.list, LB_GETCURSEL, Some(WPARAM(0)), Some(LPARAM(0))) }.0;
    if selected < 0 {
        return false;
    }
    let Some(item) = state.items.get(selected as usize) else {
        return false;
    };
    state.selected = Some(picker_rule(&item.process_name));
    true
}

fn picker_rule(process_name: &str) -> GameRule {
    GameRule {
        process_name: process_name.to_owned(),
        broadcast_noise_removal_enabled: false,
        krisp_enabled: true,
    }
}

unsafe fn run_modal_loop(hwnd: HWND) {
    let mut message = MSG::default();
    while unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 == -1 {
            break;
        }
        if result.0 == 0 {
            unsafe { PostQuitMessage(message.wParam.0 as i32) };
            break;
        }
        if unsafe { IsDialogMessageW(hwnd, &message) }.as_bool() {
            continue;
        }
        let _ = unsafe { TranslateMessage(&message) };
        unsafe { DispatchMessageW(&message) };
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn create_child(
    parent: HWND,
    instance: HINSTANCE,
    class: PCWSTR,
    text: &str,
    bounds: RECT,
    id: usize,
    font: HFONT,
    style: WINDOW_STYLE,
    ex_style: WINDOW_EX_STYLE,
    previous: &mut Option<HWND>,
) -> Option<HWND> {
    let text = wide(text);
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            class,
            PCWSTR(text.as_ptr()),
            style,
            bounds.left,
            bounds.top,
            bounds.right - bounds.left,
            bounds.bottom - bounds.top,
            Some(parent),
            Some(HMENU(id as *mut c_void)),
            Some(instance),
            None,
        )
    }
    .ok()?;
    unsafe {
        let _ = SendMessageW(
            hwnd,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
        if let Some(previous) = *previous {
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
    *previous = Some(hwnd);
    Some(hwnd)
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

fn owner_dpi(owner: HWND) -> u32 {
    unsafe {
        let dpi = if owner.is_invalid() || !IsWindow(Some(owner)).as_bool() {
            GetDpiForSystem()
        } else {
            GetDpiForWindow(owner)
        };
        dpi.max(96)
    }
}

fn window_size(dpi: u32) -> Option<(i32, i32)> {
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    let ex_style = WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT;
    let mut frame = RECT {
        left: 0,
        top: 0,
        right: scale(CLIENT_WIDTH, dpi),
        bottom: scale(CLIENT_HEIGHT, dpi),
    };
    unsafe { AdjustWindowRectExForDpi(&mut frame, style, false, ex_style, dpi) }.ok()?;
    Some((frame.right - frame.left, frame.bottom - frame.top))
}

fn scaled_rect(x: i32, y: i32, width: i32, height: i32, dpi: u32) -> RECT {
    RECT {
        left: scale(x, dpi),
        top: scale(y, dpi),
        right: scale(x + width, dpi),
        bottom: scale(y + height, dpi),
    }
}

fn centered_position(owner: HWND, width: i32, height: i32) -> (i32, i32) {
    unsafe {
        let owner_valid = !owner.is_invalid() && IsWindow(Some(owner)).as_bool();
        if owner_valid {
            let mut owner_rect = RECT::default();
            if GetWindowRect(owner, &mut owner_rect).is_ok() {
                return (
                    owner_rect.left + (owner_rect.right - owner_rect.left - width) / 2,
                    owner_rect.top + (owner_rect.bottom - owner_rect.top - height) / 2,
                );
            }
        }

        let monitor = MonitorFromWindow(GetDesktopWindow(), MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            return (
                info.rcWork.left + (info.rcWork.right - info.rcWork.left - width) / 2,
                info.rcWork.top + (info.rcWork.bottom - info.rcWork.top - height) / 2,
            );
        }
        (
            (GetSystemMetrics(SM_CXSCREEN) - width) / 2,
            (GetSystemMetrics(SM_CYSCREEN) - height) / 2,
        )
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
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

fn read_text(hwnd: HWND) -> String {
    unsafe {
        let length = GetWindowTextLengthW(hwnd).max(0) as usize;
        let mut buffer = vec![0u16; length + 1];
        let read = GetWindowTextW(hwnd, &mut buffer).max(0) as usize;
        String::from_utf16_lossy(&buffer[..read])
    }
}

fn select_font(hwnd: HWND, hdc: HDC) {
    let font = HFONT(
        unsafe { SendMessageW(hwnd, WM_GETFONT, Some(WPARAM(0)), Some(LPARAM(0))) }.0
            as *mut c_void,
    );
    if !font.0.is_null() {
        unsafe {
            SelectObject(hdc, HGDIOBJ(font.0));
        }
    }
}

unsafe fn draw_picker_row(item: &DRAWITEMSTRUCT) {
    let dpi = unsafe { GetDpiForWindow(item.hwndItem) }.max(96);
    let selected = item.itemState.0 & ODS_SELECTED.0 != 0;
    let background = if selected {
        palette::SELECTED
    } else {
        palette::FIELD
    };
    fill(item.hDC, &item.rcItem, background);

    if selected && item.itemID != u32::MAX {
        let bar = RECT {
            left: item.rcItem.left,
            top: item.rcItem.top,
            right: item.rcItem.left + scale(3, dpi),
            bottom: item.rcItem.bottom,
        };
        let focused = unsafe { GetFocus() } == item.hwndItem;
        fill(
            item.hDC,
            &bar,
            if focused {
                palette::ACCENT
            } else {
                palette::PRIMARY_FILL
            },
        );
    }

    if item.itemID == u32::MAX {
        return;
    }
    let length = unsafe {
        SendMessageW(
            item.hwndItem,
            LB_GETTEXTLEN,
            Some(WPARAM(item.itemID as usize)),
            Some(LPARAM(0)),
        )
    }
    .0;
    if length <= 0 {
        return;
    }
    let mut buffer = vec![0u16; length as usize + 1];
    let copied = unsafe {
        SendMessageW(
            item.hwndItem,
            LB_GETTEXT,
            Some(WPARAM(item.itemID as usize)),
            Some(LPARAM(buffer.as_mut_ptr() as isize)),
        )
    }
    .0;
    if copied <= 0 {
        return;
    }
    buffer.truncate(copied as usize);

    let mut text_bounds = RECT {
        left: item.rcItem.left + scale(16, dpi),
        top: item.rcItem.top,
        right: item.rcItem.right - scale(12, dpi),
        bottom: item.rcItem.bottom,
    };
    select_font(item.hwndItem, item.hDC);
    unsafe {
        let _ = SetBkMode(item.hDC, TRANSPARENT);
        let _ = SetTextColor(item.hDC, colorref(palette::PRIMARY_TEXT));
        let _ = DrawTextW(
            item.hDC,
            &mut buffer,
            &mut text_bounds,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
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
    let south_east = RECT {
        left: item.rcItem.left,
        top: item.rcItem.top,
        right: item.rcItem.left + width,
        bottom: item.rcItem.top + height,
    };
    paint_button_surface(item.hDC, &south_east, fill_color, border_color, dpi);
    if focused && !disabled {
        paint_button_focus(item.hDC, &south_east, dpi);
    }

    let mut label = wide(&read_text(item.hwndItem));
    if label.len() > 1 {
        select_font(item.hwndItem, item.hDC);
        unsafe {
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
    let diameter = scale(14, dpi);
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
    let inset = scale(2, dpi);
    let diameter = scale(10, dpi);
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

unsafe fn draw_list_chrome(hwnd: HWND, hdc: HDC) {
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

    let count = unsafe { SendMessageW(hwnd, LB_GETCOUNT, Some(WPARAM(0)), Some(LPARAM(0))) }.0;
    if count != 0 {
        return;
    }
    select_font(hwnd, hdc);
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    unsafe {
        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextColor(hdc, colorref(palette::SECONDARY_TEXT));
        let mut text = wide("No running apps found");
        let mut text_bounds = RECT {
            left: bounds.left + scale(16, dpi),
            top: bounds.top,
            right: bounds.right - scale(16, dpi),
            bottom: bounds.bottom,
        };
        let _ = DrawTextW(
            hdc,
            &mut text,
            &mut text_bounds,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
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
                unsafe { draw_list_chrome(hwnd, hdc) };
                let _ = unsafe { ReleaseDC(Some(hwnd), hdc) };
            }
        }
        WM_PRINT | WM_PRINTCLIENT => {
            unsafe { draw_list_chrome(hwnd, HDC(wp.0 as *mut c_void)) };
        }
        _ => {}
    }
    result
}

unsafe fn state_ptr(hwnd: HWND) -> *mut State {
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = wp.0 & 0xffff;
            let notification = ((wp.0 >> 16) & 0xffff) as u32;
            let from_list = HWND(lp.0 as *mut c_void);
            let state = unsafe { state_ptr(hwnd) };
            let Some(state) = (unsafe { state.as_mut() }) else {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            };

            if id == ADD_BUTTON_ID && notification == BN_CLICKED {
                if accept_selection(state) {
                    let _ = unsafe { DestroyWindow(hwnd) };
                }
                return LRESULT(0);
            }
            if id == CANCEL_BUTTON_ID && notification == BN_CLICKED {
                let _ = unsafe { DestroyWindow(hwnd) };
                return LRESULT(0);
            }
            if from_list == state.list && notification == LBN_DBLCLK {
                if accept_selection(state) {
                    let _ = unsafe { DestroyWindow(hwnd) };
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        WM_DRAWITEM => {
            let state = unsafe { state_ptr(hwnd) };
            let Some(state) = (unsafe { state.as_ref() }) else {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            };
            if lp.0 == 0 {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            }
            let item = unsafe { &*(lp.0 as *const DRAWITEMSTRUCT) };
            if item.CtlType == ODT_LISTBOX && item.hwndItem == state.list {
                unsafe { draw_picker_row(item) };
                return LRESULT(1);
            }
            if item.CtlType == ODT_BUTTON {
                let primary = item.CtlID as usize == ADD_BUTTON_ID;
                unsafe { draw_dialog_button(item, primary) };
                return LRESULT(1);
            }
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        WM_ERASEBKGND => {
            let state = unsafe { state_ptr(hwnd) };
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
            let state = unsafe { state_ptr(hwnd) };
            let Some(state) = (unsafe { state.as_ref() }) else {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            };
            let hdc = HDC(wp.0 as *mut c_void);
            let control = HWND(lp.0 as *mut c_void);
            let color = if control == state.subtitle {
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
        WM_CTLCOLORLISTBOX => {
            let state = unsafe { state_ptr(hwnd) };
            let Some(state) = (unsafe { state.as_ref() }) else {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            };
            let hdc = HDC(wp.0 as *mut c_void);
            unsafe {
                let _ = SetBkColor(hdc, colorref(palette::FIELD));
                let _ = SetTextColor(hdc, colorref(palette::PRIMARY_TEXT));
            }
            LRESULT(state.field_brush.0 as isize)
        }
        WM_CTLCOLORBTN => {
            let state = unsafe { state_ptr(hwnd) };
            let Some(state) = (unsafe { state.as_ref() }) else {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            };
            LRESULT(state.window_brush.0 as isize)
        }
        DM_GETDEFID => LRESULT((((DC_HASDEFID as usize) << 16) | ADD_BUTTON_ID) as isize),
        WM_CLOSE => {
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_NCDESTROY => {
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_deduplicates_and_sorts_like_linq() {
        let processes = vec![
            ("zeta.exe".into(), "Zeta".into()),
            ("Alpha.exe".into(), "First alpha".into()),
            ("blank.exe".into(), "   ".into()),
            ("alpha.exe".into(), "Second alpha".into()),
            ("beta.exe".into(), "Beta".into()),
        ];
        let items = prepare_items(&processes);
        let names: Vec<_> = items
            .iter()
            .map(|item| item.process_name.as_str())
            .collect();
        assert_eq!(names, ["Alpha.exe", "beta.exe", "zeta.exe"]);
        assert_eq!(items[0].window_title, "First alpha");
    }

    #[test]
    fn keeps_the_original_display_format() {
        let item = PickerItem {
            process_name: "game.exe".into(),
            window_title: "Game Window".into(),
        };
        assert_eq!(item.display_text(), "game.exe - Game Window");
    }

    #[test]
    fn accepted_process_returns_the_original_default_rule() {
        let rule = picker_rule("game.exe");

        assert_eq!(rule.process_name, "game.exe");
        assert!(!rule.broadcast_noise_removal_enabled);
        assert!(rule.krisp_enabled);
    }

    #[test]
    fn fixed_layout_stays_inside_the_client_at_supported_scales() {
        for dpi in [96, 120, 144, 192] {
            let list = scaled_rect(20, 68, 380, 296, dpi);
            let add = scaled_rect(192, 376, BUTTON_WIDTH, BUTTON_HEIGHT, dpi);
            let cancel = scaled_rect(296, 376, BUTTON_WIDTH, BUTTON_HEIGHT, dpi);
            let width = scale(CLIENT_WIDTH, dpi);
            let height = scale(CLIENT_HEIGHT, dpi);
            assert!(list.right <= width && list.bottom <= height);
            assert!(add.right <= cancel.left);
            assert!(cancel.right <= width && cancel.bottom <= height);
        }
    }
}
