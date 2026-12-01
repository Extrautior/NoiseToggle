//! Native Win32 port of the modal `BridgeMaintenanceForm` (auto-start, no buttons).
//!
//! Presentation redesign: matte graphite surface, Segoe UI Variable Text and a
//! restrained blue progress track painted on the window. The operation still
//! runs once on the posted start message, reports through the scoped callback,
//! then presents completion or failure in the same window.

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use noisetoggle_core::maintenance_action::BroadcastBridgeMaintenanceAction;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET,
    DEFAULT_QUALITY, DeleteObject, EndPaint, FillRect, HBRUSH, HDC, HFONT, InvalidateRect,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, SetBkMode, SetTextColor, TRANSPARENT, UpdateWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

use crate::graphics_shapes::Graphics;
use crate::icon::AppIcon;
use crate::settings_controls::SettingsControls;
use crate::settings_general::{Rgb, palette, rect, scale};

const START_MAINTENANCE: u32 = WM_APP + 1;
const PROGRESS_TIMER_ID: usize = 0x4E56;
const PROGRESS_FRAME_MS: u32 = 16;
const CLIENT_WIDTH: i32 = 520;
const CLIENT_HEIGHT: i32 = 164;
const RESULT_HEIGHT: i32 = 250;
const ID_DONE: i32 = 103;
const FONT_FAMILY: &str = "Segoe UI Variable Text";

const FW_NORMAL: i32 = 400;
const FW_BOLD: i32 = 700;

static CLASS_SEQUENCE: AtomicU32 = AtomicU32::new(0);

type Perform = Box<dyn FnOnce(&mut dyn FnMut(&str)) -> Result<String, String> + Send>;

struct State {
    action: BroadcastBridgeMaintenanceAction,
    perform: Option<Perform>,
    title: HWND,
    status: HWND,
    progress: RECT,
    progress_started: Instant,
    result: Option<Result<(), ()>>,
    controls: SettingsControls,
    fonts: [HFONT; 2],
    window_brush: HBRUSH,
    _icon: AppIcon,
    started: bool,
}

impl Drop for State {
    fn drop(&mut self) {
        unsafe {
            for font in self.fonts {
                if !font.0.is_null() {
                    let _ = DeleteObject(font.into());
                }
            }
            if !self.window_brush.0.is_null() {
                let _ = DeleteObject(self.window_brush.into());
            }
        }
    }
}

/// Destroys the native window before the scoped `State` allocation is released.
struct WindowLifetime {
    hwnd: HWND,
}

impl Drop for WindowLifetime {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(Some(self.hwnd)).as_bool() {
                // Any synchronous WM_NCDESTROY call must observe no borrowed state.
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

/// Shows progress, runs `perform` once and waits for acknowledgement of the result.
pub fn run(
    action: BroadcastBridgeMaintenanceAction,
    perform: impl FnOnce(&mut dyn FnMut(&str)) -> Result<String, String> + Send + 'static,
) -> Result<(), String> {
    unsafe { show(action, Box::new(perform)) }
}

fn texts(action: BroadcastBridgeMaintenanceAction) -> (&'static str, &'static str, &'static str) {
    match action {
        BroadcastBridgeMaintenanceAction::Install => (
            "Installing NVIDIA Broadcast bridge",
            "Preparing the native bridge",
            "install",
        ),
        BroadcastBridgeMaintenanceAction::Restore => (
            "Restoring NVIDIA Broadcast",
            "Preparing the clean backup",
            "restore",
        ),
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn colorref(color: Rgb) -> COLORREF {
    COLORREF(color.0 as u32 | ((color.1 as u32) << 8) | ((color.2 as u32) << 16))
}

unsafe fn show(action: BroadcastBridgeMaintenanceAction, perform: Perform) -> Result<(), String> {
    let instance: HINSTANCE = unsafe { GetModuleHandleW(None) }
        .map_err(|error| error.message())?
        .into();
    let class_name = format!(
        "NoiseToggle.BridgeMaintenanceForm.{}",
        CLASS_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    );
    let class = wide(&class_name);
    let caption = wide(texts(action).0);

    let style = WS_POPUP | WS_CAPTION | WS_CLIPCHILDREN;
    let ex_style = WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT | WS_EX_APPWINDOW;
    let dpi = unsafe { GetDpiForSystem() }.max(96);
    let mut frame = RECT {
        left: 0,
        top: 0,
        right: scale(CLIENT_WIDTH, dpi),
        bottom: scale(CLIENT_HEIGHT, dpi),
    };
    unsafe { AdjustWindowRectExForDpi(&mut frame, style, false, ex_style, dpi) }
        .map_err(|error| error.message())?;
    let width = frame.right - frame.left;
    let height = frame.bottom - frame.top;

    let wc = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: instance,
        lpszClassName: PCWSTR(class.as_ptr()),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        ..Default::default()
    };
    if unsafe { RegisterClassW(&wc) } == 0 {
        return Err("unable to register the maintenance window class".into());
    }

    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            PCWSTR(class.as_ptr()),
            PCWSTR(caption.as_ptr()),
            style,
            (GetSystemMetrics(SM_CXSCREEN) - width) / 2,
            (GetSystemMetrics(SM_CYSCREEN) - height) / 2,
            width,
            height,
            None,
            None,
            Some(instance),
            None,
        )
    }
    .map_err(|error| error.message())?;
    configure_dark_frame(hwnd);

    // Declaration order matters: on an unwind the window guard drops first, then State.
    let mut state: Option<Box<State>>;
    let window = WindowLifetime { hwnd };
    state = Some(Box::new(unsafe { build(hwnd, instance, action, perform) }?));
    let state_pointer = state
        .as_mut()
        .map_or(std::ptr::null_mut(), |state| &mut **state);
    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_pointer as isize) };

    let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
    let _ = unsafe { UpdateWindow(hwnd) };
    unsafe { PostMessageW(Some(hwnd), START_MAINTENANCE, WPARAM(0), LPARAM(0)) }
        .map_err(|error| error.message())?;

    let mut message = MSG::default();
    loop {
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 == -1 {
            return Err("unable to read the maintenance window message queue".into());
        }
        if result.0 == 0 {
            break;
        }
        if unsafe { IsDialogMessageW(hwnd, &message) }.as_bool() {
            continue;
        }
        let _ = unsafe { TranslateMessage(&message) };
        unsafe { DispatchMessageW(&message) };
    }

    drop(window);
    drop(state);
    let _ = unsafe { UnregisterClassW(PCWSTR(class.as_ptr()), Some(instance)) };
    Ok(())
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
    action: BroadcastBridgeMaintenanceAction,
    perform: Perform,
) -> Result<State, String> {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as i32;
    let title_font = unsafe { font(dpi, 11.25, FW_BOLD) };
    let status_font = unsafe { font(dpi, 9.75, FW_NORMAL) };
    let window_brush = unsafe { CreateSolidBrush(colorref(palette::WINDOW)) };
    let icon = AppIcon::load(include_bytes!("../../../assets/noisetoggle.ico"));
    unsafe {
        let _ = SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_BIG as usize)),
            Some(LPARAM(icon.handle().0 as isize)),
        );
        let _ = SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_SMALL as usize)),
            Some(LPARAM(icon.handle().0 as isize)),
        );
    }

    let mut state = State {
        action,
        perform: Some(perform),
        title: HWND::default(),
        status: HWND::default(),
        progress: scaled_rect(dpi, 28, 126, 464, 8),
        progress_started: Instant::now(),
        result: None,
        controls: SettingsControls::new(hwnd, dpi as u32),
        fonts: [title_font, status_font],
        window_brush,
        _icon: icon,
        started: false,
    };

    unsafe {
        state.title = child(
            hwnd,
            instance,
            "STATIC",
            texts(action).1,
            scaled_bounds(dpi, 28, 26, 464, 30),
            101,
            title_font,
            WS_CHILD | WS_VISIBLE,
        )?;
        state.status = child(
            hwnd,
            instance,
            "STATIC",
            "Starting...",
            scaled_bounds(dpi, 28, 70, 464, 40),
            102,
            status_font,
            WS_CHILD | WS_VISIBLE,
        )?;
        let _ = SetTimer(Some(hwnd), PROGRESS_TIMER_ID, PROGRESS_FRAME_MS, None);
    }
    Ok(state)
}

fn scaled_rect(dpi: i32, x: i32, y: i32, width: i32, height: i32) -> RECT {
    RECT {
        left: scale(x, dpi as u32),
        top: scale(y, dpi as u32),
        right: scale(x + width, dpi as u32),
        bottom: scale(y + height, dpi as u32),
    }
}

fn scaled_bounds(dpi: i32, x: i32, y: i32, width: i32, height: i32) -> (i32, i32, i32, i32) {
    let rect = scaled_rect(dpi, x, y, width, height);
    (
        rect.left,
        rect.top,
        rect.right - rect.left,
        rect.bottom - rect.top,
    )
}

#[allow(clippy::too_many_arguments)]
unsafe fn child(
    parent: HWND,
    instance: HINSTANCE,
    class: &str,
    text: &str,
    bounds: (i32, i32, i32, i32),
    id: usize,
    font: HFONT,
    style: WINDOW_STYLE,
) -> Result<HWND, String> {
    let (class, text) = (wide(class), wide(text));
    let handle = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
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
    .map_err(|error| error.message())?;
    let _ = unsafe {
        SendMessageW(
            handle,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        )
    };
    Ok(handle)
}

/// `points` is fractional here; the height is rounded to the nearest device pixel.
unsafe fn font(dpi: i32, points: f32, weight: i32) -> HFONT {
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
            DEFAULT_QUALITY,
            0,
            PCWSTR(face.as_ptr()),
        )
    }
}

unsafe fn state_ptr(hwnd: HWND) -> *mut State {
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State }
}

fn paint_progress(hdc: HDC, rect: &RECT, state: &State) {
    let x = rect.left as f32;
    let y = rect.top as f32;
    let width = (rect.right - rect.left) as f32;
    let height = (rect.bottom - rect.top) as f32;
    if width <= 1.0 || height <= 1.0 {
        return;
    }
    let Ok(graphics) = (unsafe { Graphics::from_hdc(hdc) }) else {
        return;
    };
    let _ = graphics.fill_rounded(palette::FIELD.argb(), x, y, width, height, height / 2.0);
    let segment_width = (width * 0.28).max(24.0);
    let travel = (width - segment_width).max(0.0);
    let elapsed = state.progress_started.elapsed().as_millis() as u32;
    let phase = (elapsed % 1500) as f32 / 1500.0;
    let _ = graphics.fill_rounded(
        palette::PRIMARY_FILL.argb(),
        x + travel * phase,
        y,
        segment_width,
        height,
        height / 2.0,
    );
}

fn paint_window(hwnd: HWND, hdc: HDC, state: &State) {
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut client);
        let _ = FillRect(hdc, &client, state.window_brush);
    }
    if state.result.is_none() {
        paint_progress(hdc, &state.progress, state);
    }
}

unsafe fn run_once(hwnd: HWND) {
    let started = unsafe {
        let state = state_ptr(hwnd);
        let Some(state) = state.as_mut() else {
            return;
        };
        if state.started {
            return;
        }
        state.started = true;
        (state.perform.take(), state.status, state.action)
    };
    let (Some(perform), status, action) = started else {
        let _ = unsafe { DestroyWindow(hwnd) };
        return;
    };

    // The callback is stack-scoped and cannot be retained by the native dialog.
    let mut report = |message: &str| {
        let text = wide(message);
        let _ = unsafe { SetWindowTextW(status, PCWSTR(text.as_ptr())) };
        unsafe { pump() };
    };
    unsafe { present_result(hwnd, action, perform(&mut report)) };
}

unsafe fn present_result(
    hwnd: HWND,
    action: BroadcastBridgeMaintenanceAction,
    outcome: Result<String, String>,
) {
    let successful = outcome.is_ok();
    let title = if successful {
        "Bridge maintenance complete".to_owned()
    } else {
        format!("NVIDIA Broadcast bridge {} failed", texts(action).2)
    };
    let body = outcome.unwrap_or_else(|error| error);
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let (heading, status, done) = unsafe {
        let state = state_ptr(hwnd);
        let Some(state) = state.as_mut() else {
            return;
        };
        let _ = KillTimer(Some(hwnd), PROGRESS_TIMER_ID);
        let done = state
            .controls
            .push_button(ID_DONE, "OK", rect(404, 188, 88, 36), true);
        state.result = Some(if successful { Ok(()) } else { Err(()) });
        (state.title, state.status, done)
    };
    let instance = unsafe { GetModuleHandleW(None) }.ok();
    let detail = instance.and_then(|instance| unsafe {
        child(
            hwnd,
            instance.into(),
            "EDIT",
            &body,
            scaled_bounds(dpi as i32, 28, 65, 464, 106),
            104,
            (*state_ptr(hwnd)).fonts[1],
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32),
        )
        .ok()
    });
    if detail.is_none() || done.is_invalid() {
        unsafe {
            let text = wide(&body);
            let caption = wide(&title);
            let style = if successful {
                MB_ICONINFORMATION
            } else {
                MB_ICONERROR
            };
            let _ = MessageBoxW(
                Some(hwnd),
                PCWSTR(text.as_ptr()),
                PCWSTR(caption.as_ptr()),
                MB_OK | style,
            );
            let _ = DestroyWindow(hwnd);
        }
        return;
    }
    unsafe {
        crate::settings_controls::set_text(hwnd, &title);
        crate::settings_controls::set_text(heading, &title);
        let _ = ShowWindow(status, SW_HIDE);
        let mut outer = RECT::default();
        if GetWindowRect(hwnd, &mut outer).is_ok() {
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                outer.right - outer.left,
                outer.bottom - outer.top + scale(RESULT_HEIGHT - CLIENT_HEIGHT, dpi),
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        let _ = SetFocus(Some(done));
        let _ = InvalidateRect(Some(hwnd), None, true);
    }
}

unsafe fn pump() {
    let mut message = MSG::default();
    while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.0 != 0 {
        let _ = unsafe { TranslateMessage(&message) };
        unsafe { DispatchMessageW(&message) };
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let state = unsafe { state_ptr(hwnd) };
    match msg {
        START_MAINTENANCE => {
            unsafe { run_once(hwnd) };
            LRESULT(0)
        }
        WM_TIMER => {
            if wp.0 == PROGRESS_TIMER_ID
                && let Some(state) = (unsafe { state.as_ref() })
            {
                let _ = unsafe { InvalidateRect(Some(hwnd), Some(&state.progress), false) };
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let Some(state) = (unsafe { state.as_ref() }) else {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            };
            let mut paint = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut paint) };
            paint_window(hwnd, hdc, state);
            let _ = unsafe { EndPaint(hwnd, &paint) };
            LRESULT(0)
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
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
            let Some(state) = (unsafe { state.as_ref() }) else {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            };
            let hdc = HDC(wp.0 as *mut c_void);
            let control = HWND(lp.0 as *mut c_void);
            let color = if control == state.title && state.result == Some(Err(())) {
                palette::ERROR
            } else if control == state.title {
                palette::PRIMARY_TEXT
            } else {
                palette::SECONDARY_TEXT
            };
            unsafe {
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, colorref(color));
            }
            LRESULT(state.window_brush.0 as isize)
        }
        WM_COMMAND | WM_KEYDOWN | WM_CLOSE => {
            if (unsafe { state.as_ref() }).is_some_and(|state| state.result.is_some())
                && (msg == WM_CLOSE
                    || msg == WM_COMMAND && matches!(wp.0 as i32, ID_DONE | 1 | 2)
                    || msg == WM_KEYDOWN && [VK_ESCAPE.0, VK_RETURN.0].contains(&(wp.0 as u16)))
            {
                let _ = unsafe { DestroyWindow(hwnd) };
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = unsafe { KillTimer(Some(hwnd), PROGRESS_TIMER_ID) };
            unsafe { PostQuitMessage(0) };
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
    fn scaled_progress_and_children_stay_inside_the_client() {
        for dpi in [96, 120, 144, 192] {
            let width = scale(CLIENT_WIDTH, dpi as u32);
            let height = scale(CLIENT_HEIGHT, dpi as u32);
            let progress = scaled_rect(dpi, 28, 126, 464, 8);
            let status = scaled_rect(dpi, 28, 70, 464, 40);
            assert!(progress.right <= width && progress.bottom <= height);
            assert!(status.right <= width && status.bottom <= height);
        }
    }
}
