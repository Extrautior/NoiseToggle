use std::cell::RefCell;
use std::mem::size_of;
use std::time::Instant;

use noisetoggle_config::WaveLinkSettings;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateRoundRectRgn, DeleteDC,
    DeleteObject, EndPaint, InvalidateRect, PAINTSTRUCT, SRCCOPY, SelectObject, SetWindowRgn,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW,
    GetWindowRect, HWND_TOPMOST, KillTimer, LWA_ALPHA, RegisterClassW, SWP_NOACTIVATE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, SetWindowPos,
    WINDOW_EX_STYLE, WM_ERASEBKGND, WM_PAINT, WM_TIMER, WNDCLASS_STYLES, WNDCLASSW, WS_EX_LAYERED,
    WS_POPUP,
};
use windows::core::{Result, w};

use crate::graphics_shapes::Graphics;
use crate::hud_paint;
use crate::hud_window::{
    ANIMATION_INTERVAL_MS, Animation, DWM_ROUND, HUD_HEIGHT, HUD_WIDTH, HudGeometry, HudModel,
    Rect, enumerate_monitors, presentation_flags, should_repaint,
};

const ANIMATE: usize = 1;
const AUTO_HIDE: usize = 2;

struct HudData {
    model: HudModel,
    settings: WaveLinkSettings,
    geometry: HudGeometry,
    alpha: f64,
    animation: Option<(Animation, Instant)>,
}

pub struct HudWindow {
    hwnd: HWND,
    state: Box<RefCell<HudData>>,
}

impl HudWindow {
    pub fn new(settings: &WaveLinkSettings) -> Result<Self> {
        let state = Box::new(RefCell::new(HudData {
            model: HudModel::default(),
            settings: settings.clone(),
            geometry: geometry(settings.hud_monitor),
            alpha: 0.0,
            animation: None,
        }));
        let initial = state.borrow().geometry.entry;
        let class = w!("NoiseToggle.WaveLinkHud");
        let instance = unsafe { GetModuleHandleW(None)? }.into();
        let flags = presentation_flags();
        let hwnd = unsafe {
            RegisterClassW(&WNDCLASSW {
                style: WNDCLASS_STYLES(flags.class_style),
                lpfnWndProc: Some(wndproc),
                hInstance: instance,
                lpszClassName: class,
                ..WNDCLASSW::default()
            });
            CreateWindowExW(
                WINDOW_EX_STYLE(flags.ex_style) | WS_EX_LAYERED,
                class,
                w!("NoiseToggle Wave Link"),
                WS_POPUP,
                initial.0,
                initial.1,
                HUD_WIDTH,
                HUD_HEIGHT,
                None,
                None,
                Some(instance),
                None,
            )?
        };
        unsafe {
            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                (&*state as *const RefCell<HudData>) as isize,
            );
            let corner = DWM_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&corner as *const i32).cast(),
                size_of::<i32>() as u32,
            );
            let region = CreateRoundRectRgn(0, 0, HUD_WIDTH + 1, HUD_HEIGHT + 1, 30, 30);
            if !region.is_invalid() && SetWindowRgn(hwnd, Some(region), true) == 0 {
                let _ = DeleteObject(region.into());
            }
        }
        set_opacity(hwnd, 0.0);
        position(hwnd, initial, true);
        Ok(Self { hwnd, state })
    }

    pub fn configure(&mut self, settings: &WaveLinkSettings) {
        let next_geometry = geometry(settings.hud_monitor);
        let (position_at_rest, opacity) = {
            let mut state = self.state.borrow_mut();
            state.settings = settings.clone();
            state.geometry = next_geometry;
            if state.alpha > 0.0 {
                state.alpha = settings.hud_opacity;
            }
            (state.animation.is_none(), state.alpha)
        };
        if position_at_rest {
            position(self.hwnd, next_geometry.resting, false);
        }
        set_opacity(self.hwnd, opacity);
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
    }

    pub fn update(&mut self, model: HudModel) {
        let repaint = {
            let mut state = self.state.borrow_mut();
            state.model = model;
            // Keep the model fresh, but do not repaint a fully hidden,
            // still window: the worker streams a model every 100 ms and the
            // layered topmost window would otherwise be redrawn while invisible.
            should_repaint(state.alpha, state.animation.is_some())
        };
        if repaint {
            let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
        }
    }

    pub fn show(&mut self, hold_ms: Option<u64>) {
        let monitor = self.state.borrow().settings.hud_monitor;
        let next_geometry = geometry(monitor);
        let (location, duration) = {
            let mut state = self.state.borrow_mut();
            if !state.settings.show_hud {
                return;
            }
            state.geometry = next_geometry;
            let location = if state.alpha <= 0.001 {
                Some(next_geometry.entry)
            } else if state.animation.is_none() {
                Some(next_geometry.resting)
            } else {
                None
            };
            (
                location,
                hold_ms.unwrap_or(state.settings.hud_auto_hide_milliseconds as u64),
            )
        };
        position(
            self.hwnd,
            location.unwrap_or_else(|| window_position(self.hwnd)),
            true,
        );
        begin(self.hwnd, &self.state, true);
        // Model updates received while hidden were stored without a repaint, so
        // paint the current model as the fade-in starts.
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
        unsafe {
            let _ = KillTimer(Some(self.hwnd), AUTO_HIDE);
            SetTimer(Some(self.hwnd), AUTO_HIDE, duration as u32, None);
        }
    }
}

impl Drop for HudWindow {
    fn drop(&mut self) {
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn geometry(monitor: i32) -> HudGeometry {
    HudGeometry::for_monitor(monitor, &enumerate_monitors())
        .unwrap_or_else(|| HudGeometry::for_work_area(Rect::default()))
}

fn window_position(hwnd: HWND) -> (i32, i32) {
    let mut rect = RECT::default();
    let _ = unsafe { GetWindowRect(hwnd, &mut rect) };
    (rect.left, rect.top)
}

fn position(hwnd: HWND, (x, y): (i32, i32), show: bool) {
    let mut flags = SWP_NOACTIVATE | SWP_NOSIZE;
    if show {
        flags |= SWP_SHOWWINDOW;
    }
    let _ = unsafe { SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, 0, 0, flags) };
}

fn set_opacity(hwnd: HWND, alpha: f64) {
    let value = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    let _ = unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), value, LWA_ALPHA) };
}

fn begin(hwnd: HWND, data: &RefCell<HudData>, appearing: bool) {
    let (_, y) = window_position(hwnd);
    {
        let mut data = data.borrow_mut();
        let animation = Animation::begin(
            appearing,
            data.alpha,
            y,
            data.geometry,
            data.settings.hud_opacity,
        );
        data.animation = Some((animation, Instant::now()));
    }
    unsafe { SetTimer(Some(hwnd), ANIMATE, ANIMATION_INTERVAL_MS as u32, None) };
}

fn animate(hwnd: HWND, data: &RefCell<HudData>) {
    let (x, frame) = {
        let Ok(mut data) = data.try_borrow_mut() else {
            return;
        };
        let Some((animation, last)) = &mut data.animation else {
            return;
        };
        let frame = animation.tick(last.elapsed().as_millis() as u64);
        *last = Instant::now();
        data.alpha = frame.opacity;
        if frame.done {
            data.animation = None;
        }
        (data.geometry.resting.0, frame)
    };
    set_opacity(hwnd, frame.opacity);
    position(hwnd, (x, frame.y), false);
    if frame.done {
        let _ = unsafe { KillTimer(Some(hwnd), ANIMATE) };
    }
}

fn paint_window(hwnd: HWND, model: &HudModel) {
    unsafe {
        let mut paint = PAINTSTRUCT::default();
        let target = BeginPaint(hwnd, &mut paint);
        let buffer = CreateCompatibleDC(Some(target));
        let bitmap = CreateCompatibleBitmap(target, HUD_WIDTH, HUD_HEIGHT);
        if !buffer.is_invalid() && !bitmap.is_invalid() {
            let original = SelectObject(buffer, bitmap.into());
            if let Ok(graphics) = Graphics::from_hdc(buffer) {
                hud_paint::paint(&graphics, model);
            }
            let _ = BitBlt(
                target,
                0,
                0,
                HUD_WIDTH,
                HUD_HEIGHT,
                Some(buffer),
                0,
                0,
                SRCCOPY,
            );
            SelectObject(buffer, original);
        } else if let Ok(graphics) = Graphics::from_hdc(target) {
            hud_paint::paint(&graphics, model);
        }
        if !bitmap.is_invalid() {
            let _ = DeleteObject(bitmap.into());
        }
        if !buffer.is_invalid() {
            let _ = DeleteDC(buffer);
        }
        let _ = EndPaint(hwnd, &paint);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pointer = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<HudData>;
    if let Some(data) = unsafe { pointer.as_ref() } {
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let model = data.borrow().model.clone();
                paint_window(hwnd, &model);
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == ANIMATE => {
                animate(hwnd, data);
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == AUTO_HIDE => {
                let _ = unsafe { KillTimer(Some(hwnd), AUTO_HIDE) };
                begin(hwnd, data, false);
                return LRESULT(0);
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}
