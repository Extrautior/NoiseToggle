//! Native HUD model for NoiseToggle's Wave Link overlay.
//! Requires windows 0.61.3 with features "Win32_Foundation", "Win32_Graphics_Gdi".
use rust_decimal::Decimal;
use std::mem::size_of;
use windows::Win32::Foundation::{LPARAM, RECT, TRUE};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows::core::BOOL;

pub const ANIMATION_DURATION_MS: u64 = 170;
pub const ANIMATION_INTERVAL_MS: u64 = 15;
pub const HUD_WIDTH: i32 = 468;
pub const HUD_HEIGHT: i32 = 178;
pub const EDGE_MARGIN: i32 = 28;
pub const ENTRY_OFFSET_Y: i32 = 14;
pub const EXIT_OFFSET_Y: i32 = 10;
pub const DWM_WINDOW_CORNER_PREFERENCE: u32 = 33;
pub const DWM_ROUND: i32 = 2;

#[derive(Clone, Debug, PartialEq)]
pub struct HudModel {
    pub channel: String,
    pub mix: String,
    pub volume: Decimal,
    pub peak: f32,
    pub adjusting: bool,
    pub selected_index: usize,
    pub channel_count: usize,
    pub active_count: usize,
    pub status: String,
}

impl Default for HudModel {
    fn default() -> Self {
        Self {
            channel: "Listening…".into(),
            mix: "Personal Mix".into(),
            volume: Decimal::ZERO,
            peak: 0.0,
            adjusting: false,
            selected_index: 0,
            channel_count: 0,
            active_count: 0,
            status: "Connecting to Wave Link…".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    fn from_win32(r: RECT) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorInfo {
    pub work_area: Rect,
    pub primary: bool,
}

/// Windows index semantics: `HudMonitor` is 1-based; invalid values fall back to primary, then first.
pub fn target_monitor(monitor_setting: i32, monitors: &[MonitorInfo]) -> Option<usize> {
    let requested = monitor_setting - 1;
    if requested >= 0 && (requested as usize) < monitors.len() {
        Some(requested as usize)
    } else {
        monitors
            .iter()
            .position(|m| m.primary)
            .or_else(|| (!monitors.is_empty()).then_some(0))
    }
}

pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    unsafe extern "system" fn collect(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let monitors = unsafe { &mut *(data.0 as *mut Vec<MonitorInfo>) };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            rcMonitor: RECT::default(),
            rcWork: RECT::default(),
            dwFlags: 0,
        };
        if unsafe { GetMonitorInfoW(h, &mut info) }.as_bool() {
            monitors.push(MonitorInfo {
                work_area: Rect::from_win32(info.rcWork),
                primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
            });
        }
        TRUE
    }
    let mut monitors = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&mut monitors as *mut _ as isize),
        );
    }
    monitors
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HudGeometry {
    pub resting: (i32, i32),
    pub entry: (i32, i32),
}

impl HudGeometry {
    pub fn for_work_area(area: Rect) -> Self {
        Self::for_work_area_sized(area, HUD_WIDTH, HUD_HEIGHT, EDGE_MARGIN, ENTRY_OFFSET_Y)
    }

    /// Sized placement for a theme whose window is not the Classic 468 x 178.
    pub fn for_work_area_sized(
        area: Rect,
        width: i32,
        height: i32,
        margin: i32,
        entry_offset: i32,
    ) -> Self {
        let resting = (area.right - width - margin, area.bottom - height - margin);
        Self {
            resting,
            entry: (resting.0, resting.1 + entry_offset),
        }
    }

    pub fn for_monitor(monitor_setting: i32, monitors: &[MonitorInfo]) -> Option<Self> {
        Self::for_monitor_sized(
            monitor_setting,
            monitors,
            HUD_WIDTH,
            HUD_HEIGHT,
            EDGE_MARGIN,
            ENTRY_OFFSET_Y,
        )
    }

    pub fn for_monitor_sized(
        monitor_setting: i32,
        monitors: &[MonitorInfo],
        width: i32,
        height: i32,
        margin: i32,
        entry_offset: i32,
    ) -> Option<Self> {
        target_monitor(monitor_setting, monitors).map(|i| {
            Self::for_work_area_sized(monitors[i].work_area, width, height, margin, entry_offset)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimationFrame {
    pub opacity: f64,
    pub y: i32,
    pub done: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Animation {
    pub appearing: bool,
    start_opacity: f64,
    start_y: i32,
    target_opacity: f64,
    target_y: i32,
    elapsed_ms: u64,
}

impl Animation {
    pub fn begin(
        appearing: bool,
        opacity: f64,
        y: i32,
        geometry: HudGeometry,
        visible_opacity: f64,
    ) -> Self {
        Self::begin_with_exit_offset(
            appearing,
            opacity,
            y,
            geometry,
            visible_opacity,
            EXIT_OFFSET_Y,
        )
    }

    /// Same animation with a theme-scaled exit offset (Modern/Minimal).
    pub fn begin_with_exit_offset(
        appearing: bool,
        opacity: f64,
        y: i32,
        geometry: HudGeometry,
        visible_opacity: f64,
        exit_offset: i32,
    ) -> Self {
        Self {
            appearing,
            start_opacity: opacity,
            start_y: y,
            target_opacity: if appearing { visible_opacity } else { 0.0 },
            target_y: if appearing {
                geometry.resting.1
            } else {
                geometry.resting.1 + exit_offset
            },
            elapsed_ms: 0,
        }
    }
    pub fn tick(&mut self, elapsed_ms: u64) -> AnimationFrame {
        self.elapsed_ms = (self.elapsed_ms + elapsed_ms).min(ANIMATION_DURATION_MS);
        let progress = self.elapsed_ms as f64 / ANIMATION_DURATION_MS as f64;
        let eased = 1.0 - (1.0 - progress).powi(3);
        AnimationFrame {
            opacity: self.start_opacity + (self.target_opacity - self.start_opacity) * eased,
            y: self.start_y + ((self.target_y - self.start_y) as f64 * eased).round() as i32,
            done: self.elapsed_ms >= ANIMATION_DURATION_MS,
        }
    }
}

#[derive(Clone, Debug)]
pub struct HideTimer {
    pub interval_ms: u64,
    elapsed_ms: u64,
    running: bool,
}

impl HideTimer {
    pub fn new(auto_hide_ms: u64) -> Self {
        Self {
            interval_ms: auto_hide_ms,
            elapsed_ms: 0,
            running: false,
        }
    }
    pub fn stop(&mut self) {
        self.running = false;
        self.elapsed_ms = 0;
    }
    pub fn start(&mut self, hold_ms: Option<u64>, auto_hide_ms: u64) {
        self.interval_ms = hold_ms.unwrap_or(auto_hide_ms);
        self.elapsed_ms = 0;
        self.running = true;
    }
    /// Mirrors the WinForms timer tick: fires once, stops itself, caller begins hide transition.
    pub fn tick(&mut self, elapsed_ms: u64) -> bool {
        if !self.running {
            return false;
        }
        self.elapsed_ms += elapsed_ms;
        if self.elapsed_ms >= self.interval_ms {
            self.stop();
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HudSettings {
    pub show_hud: bool,
    pub auto_hide_ms: u64,
    pub opacity: f64,
    pub monitor: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShowPlan {
    pub geometry: HudGeometry,
    pub start_at_entry: bool,
    pub hide_interval_ms: u64,
}

/// `None` when `ShowHud` is suppressed by settings (no show, no timer restart).
pub fn plan_show(
    settings: &HudSettings,
    hold_ms: Option<u64>,
    visible: bool,
    opacity: f64,
) -> Option<ShowPlan> {
    if !settings.show_hud {
        return None;
    }
    Some(ShowPlan {
        geometry: HudGeometry::for_work_area(Rect::default()),
        start_at_entry: !visible || opacity <= 0.001,
        hide_interval_ms: hold_ms.unwrap_or(settings.auto_hide_ms),
    })
}

pub fn interpolate_volume(current: f32, target: f32) -> f32 {
    current + (target - current) * 0.25
}
pub fn interpolate_peak(current: f32, target: f32) -> f32 {
    if target >= current {
        target
    } else {
        (current - 0.015).max(target)
    }
}

/// A model update only needs a repaint while the layered window is actually
/// visible or mid fade. The worker streams a fresh model every 100 ms; while
/// the HUD is fully transparent (hidden) invalidating it just repaints an
/// invisible topmost window for nothing.
pub fn should_repaint(alpha: f64, animating: bool) -> bool {
    animating || alpha > 0.0
}

pub const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
pub const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
pub const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
pub const CS_DROPSHADOW: u32 = 0x0002_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresentationFlags {
    pub borderless: bool,
    pub manual_start_position: bool,
    pub topmost: bool,
    pub show_in_taskbar: bool,
    pub show_without_activation: bool,
    pub auto_scale_none: bool,
    pub double_buffered: bool,
    pub initial_opacity_zero: bool,
    pub ex_style: u32,
    pub class_style: u32,
}

pub const fn presentation_flags() -> PresentationFlags {
    PresentationFlags {
        borderless: true,
        manual_start_position: true,
        topmost: true,
        show_in_taskbar: false,
        show_without_activation: true,
        auto_scale_none: true,
        double_buffered: true,
        initial_opacity_zero: true,
        ex_style: WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        class_style: CS_DROPSHADOW,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repaint_is_skipped_only_when_fully_hidden_and_idle() {
        assert!(!should_repaint(0.0, false), "hidden and not animating");
        assert!(should_repaint(0.0, true), "fade-in from transparent");
        assert!(should_repaint(0.5, false), "partly visible");
        assert!(should_repaint(1.0, false), "fully visible");
        assert!(should_repaint(1.0, true), "animating while visible");
    }

    #[test]
    fn sized_work_area_matches_classic_geometry() {
        let area = Rect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let classic = HudGeometry::for_work_area(area);
        let sized = HudGeometry::for_work_area_sized(
            area,
            HUD_WIDTH,
            HUD_HEIGHT,
            EDGE_MARGIN,
            ENTRY_OFFSET_Y,
        );
        assert_eq!(classic, sized);
    }

    #[test]
    fn sized_monitor_matches_classic_geometry() {
        let monitors = [MonitorInfo {
            work_area: Rect {
                left: 0,
                top: 0,
                right: 2560,
                bottom: 1440,
            },
            primary: true,
        }];
        assert_eq!(
            HudGeometry::for_monitor(1, &monitors),
            HudGeometry::for_monitor_sized(
                1,
                &monitors,
                HUD_WIDTH,
                HUD_HEIGHT,
                EDGE_MARGIN,
                ENTRY_OFFSET_Y
            )
        );
    }

    #[test]
    fn exit_offset_is_configurable_for_scaled_themes() {
        let geometry = HudGeometry {
            resting: (100, 200),
            entry: (100, 214),
        };
        let mut classic = Animation::begin(false, 0.8, 200, geometry, 0.86);
        let mut scaled = Animation::begin_with_exit_offset(false, 0.8, 200, geometry, 0.86, 20);
        let classic_frame = classic.tick(ANIMATION_DURATION_MS);
        let scaled_frame = scaled.tick(ANIMATION_DURATION_MS);
        assert_eq!(classic_frame.y, 200 + EXIT_OFFSET_Y);
        assert_eq!(scaled_frame.y, 220);
        assert!(classic_frame.done && scaled_frame.done);
    }
}
