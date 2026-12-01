//! Monochrome, stroke-based settings and tray glyphs.
//!
//! This renderer is intentionally independent from the HUD paint and text
//! modules. Callers provide device-pixel bounds, so coordinates and the single
//! stroke weight stay crisp at the active window DPI.

use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    CreatePen, CreateSolidBrush, DeleteObject, Ellipse, GetStockObject, HDC, HGDIOBJ, LineTo,
    MoveToEx, NULL_BRUSH, NULL_PEN, PS_SOLID, RestoreDC, RoundRect, SaveDC, SelectObject,
};

use crate::settings_general::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Brand,
    General,
    Rules,
    Wave,
    Broadcast,
    Krisp,
    Power,
    Hud,
    Windows,
    Download,
    Restore,
    Exit,
    Chevron,
    ChevronRight,
    Integrations,
    Studio,
    Icue,
}

#[derive(Clone, Copy)]
struct IconGeometry {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    stroke: i32,
}

impl IconGeometry {
    fn new(bounds: Rect) -> Option<Self> {
        if bounds.w <= 0 || bounds.h <= 0 {
            return None;
        }
        let side = bounds.w.min(bounds.h);
        let padding = (side / 7).max(1).min(side / 3);
        let left = bounds.x + (bounds.w - side) / 2 + padding;
        let top = bounds.y + (bounds.h - side) / 2 + padding;
        Some(Self {
            left,
            top,
            right: left + side - padding * 2,
            bottom: top + side - padding * 2,
            stroke: if side >= 28 { 2 } else { 1 },
        })
    }

    fn width(self) -> i32 {
        self.right - self.left
    }

    fn height(self) -> i32 {
        self.bottom - self.top
    }

    fn center(self) -> (i32, i32) {
        (self.left + self.width() / 2, self.top + self.height() / 2)
    }
}

/// Draws one monochrome icon into the supplied device-pixel rectangle.
///
/// `color` uses the same `0xAARRGGBB` representation as GDI+ colours. GDI
/// outlines have no separate alpha channel, so a transparent colour is skipped.
pub fn draw_icon(hdc: HDC, bounds: Rect, icon: Icon, color: u32) {
    if hdc.is_invalid() || color & 0xFF00_0000 == 0 {
        return;
    }
    let Some(geometry) = IconGeometry::new(bounds) else {
        return;
    };
    let saved = unsafe { SaveDC(hdc) };
    if saved == 0 {
        return;
    }

    let pen = unsafe { CreatePen(PS_SOLID, geometry.stroke, color_ref(color)) };
    let previous_pen = if pen.is_invalid() {
        HGDIOBJ::default()
    } else {
        unsafe { SelectObject(hdc, HGDIOBJ(pen.0)) }
    };
    let previous_brush = unsafe { SelectObject(hdc, GetStockObject(NULL_BRUSH)) };

    draw_glyph(hdc, geometry, icon, color);

    if !previous_brush.is_invalid() {
        unsafe {
            SelectObject(hdc, previous_brush);
        }
    }
    if !previous_pen.is_invalid() {
        unsafe {
            SelectObject(hdc, previous_pen);
        }
    }
    if !pen.is_invalid() {
        unsafe {
            let _ = DeleteObject(pen.into());
        }
    }
    unsafe {
        let _ = RestoreDC(hdc, saved);
    }
}

fn draw_glyph(hdc: HDC, geometry: IconGeometry, icon: Icon, color: u32) {
    let (cx, cy) = geometry.center();
    let width = geometry.width();
    let height = geometry.height();
    match icon {
        Icon::Brand => {
            let bar = (width / 5).max(2);
            let gap = (width - bar * 3) / 2;
            let heights = [height / 2, height * 3 / 4, height / 3];
            for (index, bar_height) in heights.into_iter().enumerate() {
                let left = geometry.left + index as i32 * (bar + gap);
                let top = cy - bar_height / 2;
                fill_rounded(hdc, left, top, bar, bar_height.max(bar), bar / 2, color);
            }
        }
        Icon::Icue => {
            // Five equaliser strokes, same outline weight as every other glyph.
            let positions = [12, 32, 50, 68, 88];
            let heights = [30, 72, 48, 62, 22];
            for (position, bar_height) in positions.into_iter().zip(heights) {
                let x = geometry.left + width * position / 100;
                let half = height * bar_height / 200;
                line(hdc, x, cy - half, x, cy + half);
            }
        }
        Icon::General => {
            let outer = (width * 2 / 5).max(3);
            let inner = (width / 8).max(2);
            circle(hdc, cx, cy, outer);
            circle(hdc, cx, cy, inner);
            for index in 0..8 {
                let angle = index as f32 * std::f32::consts::TAU / 8.0;
                let x1 = cx + (angle.cos() * outer as f32) as i32;
                let y1 = cy + (angle.sin() * outer as f32) as i32;
                let x2 = cx + (angle.cos() * (outer + geometry.stroke * 2) as f32) as i32;
                let y2 = cy + (angle.sin() * (outer + geometry.stroke * 2) as f32) as i32;
                line(hdc, x1, y1, x2, y2);
            }
        }
        Icon::Rules => {
            for row in 0..3 {
                let top = geometry.top + row * (height - 4) / 3;
                let middle = top + height / 7;
                let bottom = top + height / 4;
                polyline(
                    hdc,
                    &[
                        (cx, top),
                        (geometry.right, middle),
                        (cx, bottom),
                        (geometry.left, middle),
                        (cx, top),
                    ],
                );
            }
        }
        Icon::Wave => {
            polyline(
                hdc,
                &[
                    (geometry.left, cy),
                    (geometry.left + width / 5, cy),
                    (geometry.left + width * 2 / 5, geometry.top),
                    (cx, geometry.bottom),
                    (geometry.left + width * 3 / 5, cy),
                    (geometry.right, cy),
                ],
            );
        }
        Icon::Broadcast => {
            circle(hdc, cx, cy, (width / 10).max(1));
            line(hdc, cx, cy - height / 3, cx, cy + height / 3);
            arc(hdc, cx, cy + height / 8, width / 3, -55.0, 55.0);
            arc(hdc, cx, cy + height / 8, width / 3, 125.0, 235.0);
            arc(hdc, cx, cy + height / 8, width / 2, -55.0, 55.0);
            arc(hdc, cx, cy + height / 8, width / 2, 125.0, 235.0);
        }
        Icon::Krisp => {
            polyline(
                hdc,
                &[
                    (cx, geometry.top),
                    (cx + width / 5, cy - height / 5),
                    (geometry.right, cy),
                    (cx + width / 5, cy + height / 5),
                    (cx, geometry.bottom),
                    (cx - width / 5, cy + height / 5),
                    (geometry.left, cy),
                    (cx - width / 5, cy - height / 5),
                    (cx, geometry.top),
                ],
            );
        }
        Icon::Power => {
            arc(hdc, cx, cy + height / 10, width / 2, -65.0, 245.0);
            line(hdc, cx, geometry.top, cx, cy);
        }
        Icon::Hud => {
            let corner = width / 4;
            polyline(
                hdc,
                &[
                    (geometry.left, geometry.top + corner),
                    (geometry.left, geometry.top),
                    (geometry.left + corner, geometry.top),
                ],
            );
            polyline(
                hdc,
                &[
                    (geometry.right - corner, geometry.top),
                    (geometry.right, geometry.top),
                    (geometry.right, geometry.top + corner),
                ],
            );
            polyline(
                hdc,
                &[
                    (geometry.right, geometry.bottom - corner),
                    (geometry.right, geometry.bottom),
                    (geometry.right - corner, geometry.bottom),
                ],
            );
            polyline(
                hdc,
                &[
                    (geometry.left + corner, geometry.bottom),
                    (geometry.left, geometry.bottom),
                    (geometry.left, geometry.bottom - corner),
                ],
            );
        }
        Icon::Windows => {
            // Four outlined tiles rather than a filled logo, to keep the
            // single outline weight used by the tray and settings icons.
            let gap = (width / 10).max(1);
            let tile = (width - gap) / 2;
            for row in 0..2 {
                for column in 0..2 {
                    let left = geometry.left + column * (tile + gap);
                    let top = geometry.top + row * (tile + gap);
                    polyline(
                        hdc,
                        &[
                            (left, top),
                            (left + tile, top),
                            (left + tile, top + tile),
                            (left, top + tile),
                            (left, top),
                        ],
                    );
                }
            }
        }
        Icon::Download => {
            line(hdc, cx, geometry.top, cx, cy + height / 5);
            polyline(
                hdc,
                &[
                    (cx - width / 4, cy),
                    (cx, cy + height / 4),
                    (cx + width / 4, cy),
                ],
            );
            polyline(
                hdc,
                &[
                    (geometry.left, cy + height / 5),
                    (geometry.left, geometry.bottom),
                    (geometry.right, geometry.bottom),
                    (geometry.right, cy + height / 5),
                ],
            );
        }
        Icon::Restore => {
            arc(hdc, cx, cy, width / 2, -80.0, 225.0);
            polyline(
                hdc,
                &[
                    (geometry.left + width / 7, geometry.top + height / 5),
                    (geometry.left + width / 7, cy),
                    (geometry.left + width * 2 / 5, cy),
                ],
            );
        }
        Icon::Exit => {
            polyline(
                hdc,
                &[
                    (geometry.left, geometry.top),
                    (geometry.left + width / 3, geometry.top),
                    (geometry.left + width / 3, geometry.bottom),
                    (geometry.left, geometry.bottom),
                    (geometry.left, geometry.top),
                ],
            );
            line(hdc, geometry.left + width / 3, cy, geometry.right, cy);
            polyline(
                hdc,
                &[
                    (geometry.right - width / 4, cy - height / 5),
                    (geometry.right, cy),
                    (geometry.right - width / 4, cy + height / 5),
                ],
            );
        }
        Icon::Chevron => {
            polyline(
                hdc,
                &[
                    (geometry.left, cy - height / 6),
                    (cx, cy + height / 6),
                    (geometry.right, cy - height / 6),
                ],
            );
        }
        Icon::ChevronRight => {
            polyline(
                hdc,
                &[
                    (geometry.left + width / 3, geometry.top),
                    (geometry.right, cy),
                    (geometry.left + width / 3, geometry.bottom),
                ],
            );
        }
        Icon::Integrations => {
            // Two prongs, a rounded body and a short cord: a generic connector.
            let body_left = geometry.left + width / 5;
            let body_right = geometry.right - width / 5;
            let body_top = geometry.top + height / 3;
            let body_bottom = geometry.top + height * 2 / 3;
            line(hdc, cx - width / 8, geometry.top, cx - width / 8, body_top);
            line(hdc, cx + width / 8, geometry.top, cx + width / 8, body_top);
            polyline(
                hdc,
                &[
                    (body_left, body_top),
                    (body_right, body_top),
                    (body_right, body_bottom),
                    (body_left, body_bottom),
                    (body_left, body_top),
                ],
            );
            line(hdc, cx, body_bottom, cx, geometry.bottom);
        }
        Icon::Studio => {
            // A clip frame with a play mark.
            polyline(
                hdc,
                &[
                    (geometry.left, geometry.top),
                    (geometry.right, geometry.top),
                    (geometry.right, geometry.bottom),
                    (geometry.left, geometry.bottom),
                    (geometry.left, geometry.top),
                ],
            );
            polyline(
                hdc,
                &[
                    (cx - width / 8, cy - height / 5),
                    (cx + width / 5, cy),
                    (cx - width / 8, cy + height / 5),
                    (cx - width / 8, cy - height / 5),
                ],
            );
        }
    }
}

fn line(hdc: HDC, x1: i32, y1: i32, x2: i32, y2: i32) {
    unsafe {
        let _ = MoveToEx(hdc, x1, y1, None);
        let _ = LineTo(hdc, x2, y2);
    }
}

fn polyline(hdc: HDC, points: &[(i32, i32)]) {
    let Some(&(x, y)) = points.first() else {
        return;
    };
    unsafe {
        let _ = MoveToEx(hdc, x, y, None);
        for &(x, y) in &points[1..] {
            let _ = LineTo(hdc, x, y);
        }
    }
}

fn circle(hdc: HDC, cx: i32, cy: i32, radius: i32) {
    unsafe {
        let _ = Ellipse(
            hdc,
            cx - radius,
            cy - radius,
            cx + radius + 1,
            cy + radius + 1,
        );
    }
}

fn arc(hdc: HDC, cx: i32, cy: i32, radius: i32, start_degrees: f32, end_degrees: f32) {
    let steps = ((end_degrees - start_degrees).abs() / 15.0).ceil().max(2.0) as usize;
    let mut points = Vec::with_capacity(steps + 1);
    for step in 0..=steps {
        let progress = step as f32 / steps as f32;
        let angle = (start_degrees + (end_degrees - start_degrees) * progress).to_radians();
        points.push((
            cx + (radius as f32 * angle.cos()).round() as i32,
            cy + (radius as f32 * angle.sin()).round() as i32,
        ));
    }
    polyline(hdc, &points);
}

fn fill_rounded(hdc: HDC, left: i32, top: i32, width: i32, height: i32, radius: i32, color: u32) {
    let brush = unsafe { CreateSolidBrush(color_ref(color)) };
    if brush.is_invalid() {
        return;
    }
    let previous_brush = unsafe { SelectObject(hdc, brush.into()) };
    let previous_pen = unsafe { SelectObject(hdc, GetStockObject(NULL_PEN)) };
    let radius = radius.min(width).min(height).max(2);
    unsafe {
        let _ = RoundRect(hdc, left, top, left + width, top + height, radius, radius);
    }
    if !previous_pen.is_invalid() {
        unsafe {
            SelectObject(hdc, previous_pen);
        }
    }
    if !previous_brush.is_invalid() {
        unsafe {
            SelectObject(hdc, previous_brush);
        }
    }
    unsafe {
        let _ = DeleteObject(brush.into());
    }
}

fn color_ref(color: u32) -> COLORREF {
    let red = (color >> 16) & 0xFF;
    let green = color & 0xFF00;
    let blue = (color & 0xFF) << 16;
    COLORREF(red | green | blue)
}

const _: fn() = || {
    let _: RECT = RECT::default();
};
