use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::time::Instant;

use noisetoggle_config::WaveLinkSettings;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, BeginPaint,
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreateRoundRectRgn,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, EndPaint, InvalidateRect, PAINTSTRUCT, SRCCOPY,
    SelectObject, SetWindowRgn,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GCL_STYLE, GWL_EXSTYLE, GWLP_USERDATA,
    GetClassLongPtrW, GetWindowLongPtrW, GetWindowRect, HWND_TOPMOST, KillTimer, LWA_ALPHA,
    RegisterClassW, SW_HIDE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SetClassLongPtrW, SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WINDOW_EX_STYLE, WM_ERASEBKGND, WM_PAINT, WM_TIMER,
    WNDCLASS_STYLES, WNDCLASSW, WS_EX_LAYERED, WS_POPUP,
};
use windows::core::{Result, w};

use crate::graphics_shapes::Graphics;
use crate::hud_theme::{self, HudLayout, HudTheme};
use crate::hud_window::{
    ANIMATION_INTERVAL_MS, Animation, CS_DROPSHADOW, DWM_ROUND, EDGE_MARGIN, ENTRY_OFFSET_Y,
    EXIT_OFFSET_Y, HudGeometry, HudModel, Rect, enumerate_monitors, presentation_flags,
    should_repaint,
};

const ANIMATE: usize = 1;
const AUTO_HIDE: usize = 2;
const PREVIEW_DURATION_MS: u64 = 5_000;
/// DWMWCP_DONOTROUND.
const DWM_DO_NOT_ROUND: i32 = 1;
/// DWMWA_COLOR_NONE / DWMWA_COLOR_DEFAULT for DWMWA_BORDER_COLOR.
const DWM_COLOR_NONE: u32 = 0xFFFF_FFFE;
const DWM_COLOR_DEFAULT: u32 = 0xFFFF_FFFF;

/// A "Preview HUD" request from Settings: show the draft theme/opacity/monitor
/// without applying it. Cleared when the showing's hide animation completes or
/// on the next `configure`/`show`.
struct PreviewState {
    opacity: f64,
}

struct HudData {
    model: HudModel,
    settings: WaveLinkSettings,
    /// Theme currently drawn (the applied theme, or the preview's draft theme).
    theme: HudTheme,
    scale: f32,
    layout: HudLayout,
    geometry: HudGeometry,
    alpha: f64,
    animation: Option<(Animation, Instant)>,
    preview: Option<PreviewState>,
    /// Sample model shown during a preview when the live model has no channel.
    preview_model: Option<HudModel>,
    /// Last premultiplied frame of a per-pixel theme (Modern/Minimal), reused
    /// for opacity changes during the fade so animation does not re-render.
    frame: Option<(i32, i32, Vec<u8>)>,
}

impl HudData {
    fn is_hidden(&self) -> bool {
        self.alpha <= 0.001 && self.animation.is_none()
    }

    /// Opacity this showing fades to (the draft's during a preview).
    fn visible_opacity(&self) -> f64 {
        self.preview
            .as_ref()
            .map_or(self.settings.hud_opacity, |preview| preview.opacity)
    }

    fn display_model(&self) -> &HudModel {
        self.preview_model.as_ref().unwrap_or(&self.model)
    }
}

pub struct HudWindow {
    hwnd: HWND,
    state: Box<RefCell<HudData>>,
}

impl HudWindow {
    pub fn new(settings: &WaveLinkSettings) -> Result<Self> {
        let scale = hud_theme::system_scale();
        let layout = hud_theme::layout(settings.hud_theme, scale);
        let geometry = geometry_for_theme(settings.hud_theme, layout, scale, settings.hud_monitor);
        let state = Box::new(RefCell::new(HudData {
            model: HudModel::default(),
            settings: settings.clone(),
            theme: settings.hud_theme,
            scale,
            layout,
            geometry,
            alpha: 0.0,
            animation: None,
            preview: None,
            preview_model: None,
            frame: None,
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
                layout.width,
                layout.height,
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
        }
        set_shape(hwnd, settings.hud_theme, layout);
        set_opacity(hwnd, &state, 0.0);
        // Classic is shown transparent as in v1.0.1; a per-pixel theme has no
        // frame yet and stays hidden until its first show/preview.
        position(
            hwnd,
            initial,
            !hud_theme::uses_per_pixel_alpha(settings.hud_theme),
        );
        Ok(Self { hwnd, state })
    }

    pub fn configure(&mut self, settings: &WaveLinkSettings) {
        let scale = hud_theme::system_scale();
        let mut state = self.state.borrow_mut();
        state.settings = settings.clone();
        // Resize only while hidden, or at the moment a preview override ends.
        let apply_now = state.is_hidden() || state.preview.is_some();
        if apply_now {
            let layout = hud_theme::layout(settings.hud_theme, scale);
            let geometry =
                geometry_for_theme(settings.hud_theme, layout, scale, settings.hud_monitor);
            let size_changed = layout != state.layout;
            state.preview = None;
            state.preview_model = None;
            state.theme = settings.hud_theme;
            state.scale = scale;
            state.layout = layout;
            state.geometry = geometry;
            if state.alpha > 0.0 {
                state.alpha = settings.hud_opacity;
            }
            let opacity = state.alpha;
            if size_changed {
                set_shape(self.hwnd, settings.hud_theme, layout);
            }
            drop(state);
            position(self.hwnd, geometry.resting, false);
            set_opacity(self.hwnd, &self.state, opacity);
            refresh(self.hwnd, &self.state);
            return;
        }
        // Visible without a preview: keep the running theme's size and only
        // move to the new monitor; the applied theme lands when it hides.
        let geometry =
            geometry_for_theme(state.theme, state.layout, state.scale, settings.hud_monitor);
        state.geometry = geometry;
        if state.alpha > 0.0 {
            state.alpha = settings.hud_opacity;
        }
        let position_at_rest = state.animation.is_none();
        let opacity = state.alpha;
        drop(state);
        if position_at_rest {
            position(self.hwnd, geometry.resting, false);
        }
        set_opacity(self.hwnd, &self.state, opacity);
        refresh(self.hwnd, &self.state);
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
            refresh(self.hwnd, &self.state);
        }
    }

    pub fn show(&mut self, hold_ms: Option<u64>) {
        let scale = hud_theme::system_scale();
        let (location, duration) = {
            let mut state = self.state.borrow_mut();
            // A show ends a preview override: the applied theme/size returns.
            if state.preview.is_some() || state.theme != state.settings.hud_theme {
                let layout = hud_theme::layout(state.settings.hud_theme, scale);
                let geometry = geometry_for_theme(
                    state.settings.hud_theme,
                    layout,
                    scale,
                    state.settings.hud_monitor,
                );
                let size_changed = layout != state.layout;
                state.preview = None;
                state.preview_model = None;
                state.theme = state.settings.hud_theme;
                state.scale = scale;
                state.layout = layout;
                state.geometry = geometry;
                if size_changed {
                    set_shape(self.hwnd, state.settings.hud_theme, layout);
                }
            }
            if !state.settings.show_hud {
                return;
            }
            let geometry = geometry_for_theme(
                state.theme,
                state.layout,
                state.scale,
                state.settings.hud_monitor,
            );
            state.geometry = geometry;
            let location = if state.alpha <= 0.001 {
                Some(geometry.entry)
            } else if state.animation.is_none() {
                Some(geometry.resting)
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
        refresh(self.hwnd, &self.state);
        unsafe {
            let _ = KillTimer(Some(self.hwnd), AUTO_HIDE);
            SetTimer(Some(self.hwnd), AUTO_HIDE, duration as u32, None);
        }
    }

    /// Shows the HUD for about 5 s with the draft theme, opacity and monitor
    /// from Settings (not yet applied). Always shows, even when the draft has
    /// ShowHud off: this is an explicit user request.
    pub fn preview(&mut self, draft: &WaveLinkSettings) {
        let scale = hud_theme::system_scale();
        let layout = hud_theme::layout(draft.hud_theme, scale);
        let geometry = geometry_for_theme(draft.hud_theme, layout, scale, draft.hud_monitor);
        let preview_model = {
            let state = self.state.borrow();
            (state.model.channel_count == 0).then(hud_theme::sample_model)
        };
        let location = {
            let mut state = self.state.borrow_mut();
            let size_changed = layout != state.layout;
            state.theme = draft.hud_theme;
            state.scale = scale;
            state.layout = layout;
            state.geometry = geometry;
            state.preview = Some(PreviewState {
                opacity: draft.hud_opacity,
            });
            state.preview_model = preview_model;
            if size_changed {
                set_shape(self.hwnd, draft.hud_theme, layout);
            }
            if state.alpha <= 0.001 {
                Some(geometry.entry)
            } else if state.animation.is_none() {
                Some(geometry.resting)
            } else {
                None
            }
        };
        position(
            self.hwnd,
            location.unwrap_or_else(|| window_position(self.hwnd)),
            true,
        );
        begin(self.hwnd, &self.state, true);
        refresh(self.hwnd, &self.state);
        unsafe {
            let _ = KillTimer(Some(self.hwnd), AUTO_HIDE);
            SetTimer(Some(self.hwnd), AUTO_HIDE, PREVIEW_DURATION_MS as u32, None);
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

fn scaled(value: i32, scale: f32) -> i32 {
    (value as f32 * scale).round() as i32
}

/// Placement for a theme. Classic keeps the unscaled v1.0.1 offsets; Modern
/// and Minimal scale the margin and slide offsets with the system DPI.
fn geometry_for_theme(theme: HudTheme, layout: HudLayout, scale: f32, monitor: i32) -> HudGeometry {
    let (margin, entry_offset) = if theme == HudTheme::Classic {
        (EDGE_MARGIN, ENTRY_OFFSET_Y)
    } else {
        (scaled(EDGE_MARGIN, scale), scaled(ENTRY_OFFSET_Y, scale))
    };
    HudGeometry::for_monitor_sized(
        monitor,
        &enumerate_monitors(),
        layout.width,
        layout.height,
        margin,
        entry_offset,
    )
    .unwrap_or_else(|| {
        HudGeometry::for_work_area_sized(
            Rect::default(),
            layout.width,
            layout.height,
            margin,
            entry_offset,
        )
    })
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

fn resize_window(hwnd: HWND, layout: HudLayout) {
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            layout.width,
            layout.height,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOMOVE,
        )
    };
}

fn set_region(hwnd: HWND, layout: HudLayout) {
    let diameter = layout.corner_radius.max(0) * 2;
    let region = unsafe {
        CreateRoundRectRgn(
            0,
            0,
            layout.width + 1,
            layout.height + 1,
            diameter,
            diameter,
        )
    };
    if !region.is_invalid() && unsafe { SetWindowRgn(hwnd, Some(region), true) } == 0 {
        // SetWindowRgn takes ownership of the region only on success.
        let _ = unsafe { DeleteObject(region.into()) };
    }
}

/// Size, shape and presentation mode for a theme. Classic: the v1.0.1 window
/// region, constant layered opacity and the system drop shadow. Modern and
/// Minimal: no region and no system shadow (its rectangle would show around
/// their rounded shapes); their pixels carry alpha, so edges are smooth.
/// Called only when the size changes (every theme switch changes it).
fn set_shape(hwnd: HWND, theme: HudTheme, layout: HudLayout) {
    let per_pixel = hud_theme::uses_per_pixel_alpha(theme);
    // Hide first: resetting WS_EX_LAYERED below would otherwise flash the
    // last (old theme) picture fully opaque and leave it on screen. The next
    // show/preview shows the window again (SWP_SHOWWINDOW).
    let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
    // Windows 11 draws its own rounded border and shadow around the window
    // rectangle when rounding is requested. Classic keeps v1.0.1's request;
    // Modern/Minimal draw their own shape, so DWM must not add a frame.
    let (corner, border) = if per_pixel {
        (DWM_DO_NOT_ROUND, DWM_COLOR_NONE)
    } else {
        (DWM_ROUND, DWM_COLOR_DEFAULT)
    };
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const i32).cast(),
            size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&border as *const u32).cast(),
            size_of::<u32>() as u32,
        );
    }
    resize_window(hwnd, layout);
    if per_pixel {
        let _ = unsafe { SetWindowRgn(hwnd, None, true) };
    } else {
        set_region(hwnd, layout);
    }
    unsafe {
        // SetLayeredWindowAttributes and UpdateLayeredWindow cannot be mixed
        // on one window until WS_EX_LAYERED is reset; reset it on every
        // switch. Content is pushed again by the next opacity/refresh call.
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let layered = WS_EX_LAYERED.0 as isize;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style & !layered);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style | layered);

        // One HUD window uses this class, so the class style is per HUD.
        let style = GetClassLongPtrW(hwnd, GCL_STYLE);
        let shadow = CS_DROPSHADOW as usize;
        let wanted = if per_pixel {
            style & !shadow
        } else {
            style | shadow
        };
        if wanted != style {
            // Takes effect when the (now hidden) window is next shown.
            SetClassLongPtrW(hwnd, GCL_STYLE, wanted as isize);
        }
    }
}

/// Sets the HUD's overall opacity. Classic uses the constant layered alpha;
/// Modern/Minimal push their cached per-pixel frame with that alpha.
fn set_opacity(hwnd: HWND, data: &RefCell<HudData>, alpha: f64) {
    let value = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    let Ok(data) = data.try_borrow() else {
        return;
    };
    if !hud_theme::uses_per_pixel_alpha(data.theme) {
        let _ = unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), value, LWA_ALPHA) };
        return;
    }
    if let Some(frame) = &data.frame
        && frame.0 == data.layout.width
        && frame.1 == data.layout.height
    {
        push_frame(hwnd, frame, value);
    }
}

/// Repaints the current model. Classic invalidates (WM_PAINT path, as in
/// v1.0.1); Modern/Minimal render a premultiplied frame and push it.
fn refresh(hwnd: HWND, data: &RefCell<HudData>) {
    let Ok(mut state) = data.try_borrow_mut() else {
        return;
    };
    if !hud_theme::uses_per_pixel_alpha(state.theme) {
        drop(state);
        let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
        return;
    }
    state.frame = hud_theme::render_bgra(state.theme, state.display_model(), state.scale);
    let value = (state.alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    if let Some(frame) = &state.frame {
        push_frame(hwnd, frame, value);
    }
}

/// `UpdateLayeredWindow` with premultiplied top-down BGRA pixels.
fn push_frame(hwnd: HWND, (width, height, pixels): &(i32, i32, Vec<u8>), alpha: u8) {
    let (width, height) = (*width, *height);
    if width <= 0 || height <= 0 || pixels.len() < (width * height * 4) as usize {
        return;
    }
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = null_mut();
        if let Ok(bitmap) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            if !bits.is_null() {
                std::ptr::copy_nonoverlapping(
                    pixels.as_ptr(),
                    bits.cast::<u8>(),
                    (width * height * 4) as usize,
                );
                let previous = SelectObject(dc, bitmap.into());
                let size = SIZE {
                    cx: width,
                    cy: height,
                };
                let source = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: alpha,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let _ = UpdateLayeredWindow(
                    hwnd,
                    None,
                    None,
                    Some(&size),
                    Some(dc),
                    Some(&source),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
                SelectObject(dc, previous);
            }
            let _ = DeleteObject(bitmap.into());
        }
        let _ = DeleteDC(dc);
    }
}

fn begin(hwnd: HWND, data: &RefCell<HudData>, appearing: bool) {
    let (_, y) = window_position(hwnd);
    {
        let mut data = data.borrow_mut();
        let exit_offset = if data.theme == HudTheme::Classic {
            EXIT_OFFSET_Y
        } else {
            scaled(EXIT_OFFSET_Y, data.scale)
        };
        let animation = Animation::begin_with_exit_offset(
            appearing,
            data.alpha,
            y,
            data.geometry,
            data.visible_opacity(),
            exit_offset,
        );
        data.animation = Some((animation, Instant::now()));
    }
    unsafe { SetTimer(Some(hwnd), ANIMATE, ANIMATION_INTERVAL_MS as u32, None) };
}

fn animate(hwnd: HWND, data: &RefCell<HudData>) {
    let (x, frame, was_appearing) = {
        let Ok(mut data) = data.try_borrow_mut() else {
            return;
        };
        let Some((animation, last)) = &mut data.animation else {
            return;
        };
        let was_appearing = animation.appearing;
        let frame = animation.tick(last.elapsed().as_millis() as u64);
        *last = Instant::now();
        data.alpha = frame.opacity;
        if frame.done {
            data.animation = None;
        }
        (data.geometry.resting.0, frame, was_appearing)
    };
    set_opacity(hwnd, data, frame.opacity);
    position(hwnd, (x, frame.y), false);
    if frame.done {
        let _ = unsafe { KillTimer(Some(hwnd), ANIMATE) };
        // A finished hide animation is the moment a preview override ends and
        // the applied theme/size returns (the window is invisible here).
        if !was_appearing && let Ok(mut data) = data.try_borrow_mut() {
            // A faded-out per-pixel HUD is hidden outright so nothing of it
            // (or any frame Windows adds) can linger; show/preview re-show it.
            if hud_theme::uses_per_pixel_alpha(data.theme) {
                let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
            }
            settle_applied(hwnd, &mut data);
        }
    }
}

/// Restore the applied theme/size once the HUD is fully hidden. Called after a
/// hide animation completes; a no-op when nothing was deferred.
fn settle_applied(hwnd: HWND, data: &mut HudData) {
    if data.preview.is_none() && data.theme == data.settings.hud_theme {
        return;
    }
    let scale = hud_theme::system_scale();
    let layout = hud_theme::layout(data.settings.hud_theme, scale);
    let geometry = geometry_for_theme(
        data.settings.hud_theme,
        layout,
        scale,
        data.settings.hud_monitor,
    );
    let size_changed = layout != data.layout;
    data.preview = None;
    data.preview_model = None;
    data.theme = data.settings.hud_theme;
    data.scale = scale;
    data.layout = layout;
    data.geometry = geometry;
    if size_changed {
        set_shape(hwnd, data.settings.hud_theme, layout);
    }
}

fn paint_window(hwnd: HWND, data: &RefCell<HudData>) {
    let (model, theme, scale, width, height) = {
        let data = data.borrow();
        (
            data.display_model().clone(),
            data.theme,
            data.scale,
            data.layout.width,
            data.layout.height,
        )
    };
    if hud_theme::uses_per_pixel_alpha(theme) {
        // Per-pixel themes are presented by `refresh` (UpdateLayeredWindow);
        // only validate the region here.
        unsafe {
            let mut paint = PAINTSTRUCT::default();
            BeginPaint(hwnd, &mut paint);
            let _ = EndPaint(hwnd, &paint);
        }
        return;
    }
    unsafe {
        let mut paint = PAINTSTRUCT::default();
        let target = BeginPaint(hwnd, &mut paint);
        let buffer = CreateCompatibleDC(Some(target));
        let bitmap = CreateCompatibleBitmap(target, width, height);
        if !buffer.is_invalid() && !bitmap.is_invalid() {
            let original = SelectObject(buffer, bitmap.into());
            if let Ok(graphics) = Graphics::from_hdc(buffer) {
                hud_theme::paint(&graphics, &model, theme, scale);
            }
            let _ = BitBlt(target, 0, 0, width, height, Some(buffer), 0, 0, SRCCOPY);
            SelectObject(buffer, original);
        } else if let Ok(graphics) = Graphics::from_hdc(target) {
            hud_theme::paint(&graphics, &model, theme, scale);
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
                paint_window(hwnd, data);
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
