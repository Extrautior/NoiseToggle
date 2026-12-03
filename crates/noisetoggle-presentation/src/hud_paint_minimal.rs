//! Minimal HUD theme painter. OWNER: worker B. See HUD-THEMES-DESIGN.md.
//!
//! A single-line pill: glyph + name + percent over a 2 DIP hairline. Nothing
//! else. Every DIP value is multiplied by `scale`.

use rust_decimal::{Decimal, RoundingStrategy, prelude::ToPrimitive};
use windows::Win32::Graphics::GdiPlus::{RectF, StringAlignmentNear};

use crate::graphics_shapes::Graphics;
use crate::graphics_text::Text;
use crate::hud_icons::{self, ChannelGlyph};
use crate::hud_window::HudModel;

/// Base size at 96 DPI (device px = DIP * scale, rounded).
pub const WIDTH_DIP: f32 = 248.0;
pub const HEIGHT_DIP: f32 = 44.0;
pub const RADIUS_DIP: f32 = 22.0;

pub const HAIRLINE_X_DIP: f32 = 22.0;
pub const HAIRLINE_WIDTH_DIP: f32 = 204.0;
pub const HAIRLINE_Y_DIP: f32 = 38.0;
pub const HAIRLINE_HEIGHT_DIP: f32 = 2.0;
pub const HAIRLINE_MIN_FILL_DIP: f32 = 2.0;

const WINDOW: u32 = 0xFF11_1214;
const CONTROL: u32 = 0xFF25_262A;
const BORDER: u32 = 0xFF2A_2B30;
const TEXT: u32 = 0xFFEC_EDEF;
const MUTED: u32 = 0xFFA1_A4AB;
const FAINT: u32 = 0xFF6E_7178;
const ACCENT: u32 = 0xFFDA_DDE2;

const DISPLAY_FACE: &str = "Segoe UI Variable Display";

pub fn paint(graphics: &Graphics, model: &HudModel, scale: f32) {
    let _ = graphics.high_quality_compositing();
    let s = scale.max(0.0);
    let width = WIDTH_DIP * s;
    let height = HEIGHT_DIP * s;

    // Transparent outside the pill: the window uses per-pixel alpha.
    let _ = graphics.clear(0);
    let (px, py, pw, ph) = (0.5 * s, 0.5 * s, width - s, height - s);
    // A full pill: the radius is half the stroked height, not the nominal 22.
    let radius = RADIUS_DIP.min((HEIGHT_DIP - 1.0) / 2.0) * s;
    let _ = graphics.fill_rounded(WINDOW, px, py, pw, ph, radius);
    let _ = graphics.stroke_rounded(BORDER, px, py, pw, ph, radius);

    let percentage = volume_percentage(model.volume);
    let status = status_visible(model);
    let muted = !status && percentage == 0;

    let glyph = if status {
        ChannelGlyph::Generic
    } else {
        hud_icons::glyph_for(&model.channel)
    };
    let glyph_argb = if status || muted {
        FAINT
    } else if model.adjusting {
        ACCENT
    } else {
        MUTED
    };
    hud_icons::draw(
        graphics,
        glyph,
        14.0 * s,
        13.0 * s,
        18.0 * s,
        1.5 * s,
        glyph_argb,
    );

    let name = if status {
        model.status.as_str()
    } else {
        model.channel.as_str()
    };
    let name_argb = if status { MUTED } else { TEXT };
    let _ = graphics.text_ellipsized(Text {
        content: name,
        font: DISPLAY_FACE,
        points: pt(9.75 * s),
        bold: true,
        argb: name_argb,
        bounds: RectF {
            X: 40.0 * s,
            Y: 13.0 * s,
            // The percent is hidden with a status, so the status may use its room.
            Width: if status { 194.0 } else { 150.0 } * s,
            Height: 18.0 * s,
        },
        horizontal: StringAlignmentNear,
        vertical: StringAlignmentNear,
    });

    if status {
        return;
    }

    let percent_argb = if muted { FAINT } else { TEXT };
    let _ = graphics.text_at_point(
        Text {
            content: &format!("{percentage}%"),
            font: DISPLAY_FACE,
            points: pt(9.75 * s),
            bold: true,
            argb: percent_argb,
            bounds: RectF {
                X: 234.0 * s,
                Y: 13.0 * s,
                Width: 0.0,
                Height: 0.0,
            },
            horizontal: StringAlignmentNear,
            vertical: StringAlignmentNear,
        },
        true,
    );

    draw_hairline(graphics, percentage, model.adjusting, s);
}

fn draw_hairline(graphics: &Graphics, percentage: u32, adjusting: bool, s: f32) {
    let y = HAIRLINE_Y_DIP * s;
    let h = HAIRLINE_HEIGHT_DIP * s;
    let r = 1.0 * s;
    let _ = graphics.fill_rounded(CONTROL, HAIRLINE_X_DIP * s, y, HAIRLINE_WIDTH_DIP * s, h, r);
    let w = hairline_fill_dip(percentage);
    if w > 0.0 {
        let argb = if adjusting { ACCENT } else { MUTED };
        let _ = graphics.fill_rounded(argb, HAIRLINE_X_DIP * s, y, w * s, h, r);
    }
}

/// Length of the filled part of the hairline in DIPs: zero at 0 %, otherwise
/// proportional to the level with a 2 DIP minimum so it stays visible.
pub fn hairline_fill_dip(percentage: u32) -> f32 {
    let percentage = percentage.min(100);
    if percentage == 0 {
        0.0
    } else {
        (HAIRLINE_WIDTH_DIP * percentage as f32 / 100.0).max(HAIRLINE_MIN_FILL_DIP)
    }
}

pub fn status_visible(model: &HudModel) -> bool {
    !model.status.trim().is_empty()
}

pub fn volume_percentage(volume: Decimal) -> u32 {
    (volume.clamp(Decimal::ZERO, Decimal::ONE) * Decimal::from(100))
        .round_dp_with_strategy(0, RoundingStrategy::MidpointNearestEven)
        .to_u32()
        .unwrap_or_default()
}

/// GDI+ point sizes are converted with the DC's DPI (the system DPI in this
/// system-DPI-aware process), so `points` already in device scale would be
/// scaled twice. Divide it back out: text then measures `DIP * scale` px.
fn pt(points_at_scale: f32) -> f32 {
    points_at_scale / crate::hud_theme::device_text_scale()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hairline_fill_is_proportional_with_a_minimum() {
        assert_eq!(hairline_fill_dip(0), 0.0);
        assert!((hairline_fill_dip(1) - 2.04).abs() < 0.001);
        assert!((hairline_fill_dip(50) - 102.0).abs() < 0.001);
        assert!((hairline_fill_dip(100) - HAIRLINE_WIDTH_DIP).abs() < 0.001);
        assert!((hairline_fill_dip(150) - HAIRLINE_WIDTH_DIP).abs() < 0.001);
    }

    #[test]
    fn percentages_round_decimal_midpoints_to_even() {
        assert_eq!(volume_percentage(Decimal::new(64, 2)), 64);
        assert_eq!(volume_percentage(Decimal::ZERO), 0);
        assert_eq!(volume_percentage(Decimal::ONE), 100);
    }

    #[test]
    fn blank_status_shows_the_channel() {
        let mut model = HudModel {
            status: String::new(),
            ..HudModel::default()
        };
        assert!(!status_visible(&model));
        model.status = "Connecting to Wave Link\u{2026}".into();
        assert!(status_visible(&model));
    }
}
