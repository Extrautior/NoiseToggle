//! Modern HUD theme painter. OWNER: worker B. See HUD-THEMES-DESIGN.md.
//!
//! Icon tile + text column, a segmented volume meter, channel position pips
//! and a subtle peak line. Every DIP value is multiplied by `scale`.

use rust_decimal::{Decimal, RoundingStrategy, prelude::ToPrimitive};
use windows::Win32::Graphics::GdiPlus::{RectF, StringAlignmentCenter, StringAlignmentNear};

use crate::graphics_shapes::Graphics;
use crate::graphics_text::Text;
use crate::hud_icons::{self, ChannelGlyph};
use crate::hud_window::HudModel;

/// Base size at 96 DPI (device px = DIP * scale, rounded).
pub const WIDTH_DIP: f32 = 372.0;
pub const HEIGHT_DIP: f32 = 120.0;
pub const RADIUS_DIP: f32 = 10.0;

pub const METER_SEGMENTS: u32 = 24;
pub const METER_GAP_DIP: f32 = 3.0;
pub const METER_X_DIP: f32 = 88.0;
pub const METER_WIDTH_DIP: f32 = 268.0;
pub const METER_HEIGHT_DIP: f32 = 8.0;

const PANEL: u32 = 0xFF17_181B;
const CONTROL: u32 = 0xFF25_262A;
const HOVER: u32 = 0xFF2E_3034;
const BORDER: u32 = 0xFF2A_2B30;
const TEXT: u32 = 0xFFEC_EDEF;
const MUTED: u32 = 0xFFA1_A4AB;
const FAINT: u32 = 0xFF6E_7178;
const ACCENT: u32 = 0xFFDA_DDE2;

const DISPLAY_FACE: &str = "Segoe UI Variable Display";
const TEXT_FACE: &str = "Segoe UI Variable Text";

/// A position pip in DIPs, measured from the HUD's left edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pip {
    pub x_dip: f32,
    pub width_dip: f32,
    pub selected: bool,
}

pub fn paint(graphics: &Graphics, model: &HudModel, scale: f32) {
    let _ = graphics.high_quality_compositing();
    let s = scale.max(0.0);
    let width = WIDTH_DIP * s;
    let height = HEIGHT_DIP * s;

    // Transparent outside the card: the window uses per-pixel alpha.
    let _ = graphics.clear(0);
    let (px, py, pw, ph) = (0.5 * s, 0.5 * s, width - s, height - s);
    let _ = graphics.fill_rounded(PANEL, px, py, pw, ph, RADIUS_DIP * s);
    let _ = graphics.stroke_rounded(BORDER, px, py, pw, ph, RADIUS_DIP * s);

    let percentage = volume_percentage(model.volume);
    let status = status_visible(model);
    let muted = !status && percentage == 0;

    // Icon tile, 56 DIP square at (16, 16), with the adjusting ring outside.
    let _ = graphics.fill_rounded(CONTROL, 16.0 * s, 16.0 * s, 56.0 * s, 56.0 * s, 8.0 * s);
    if model.adjusting {
        let _ = graphics.stroke_rounded_with(
            ACCENT,
            16.75 * s,
            16.75 * s,
            54.5 * s,
            54.5 * s,
            8.5 * s,
            1.5 * s,
        );
    }

    let glyph = if status {
        ChannelGlyph::Generic
    } else {
        hud_icons::glyph_for(&model.channel)
    };
    let glyph_argb = if status || muted { FAINT } else { TEXT };
    hud_icons::draw(
        graphics,
        glyph,
        31.0 * s,
        31.0 * s,
        26.0 * s,
        1.75 * s,
        glyph_argb,
    );

    // Name / status.
    let name = if status {
        model.status.as_str()
    } else {
        model.channel.as_str()
    };
    let name_argb = if status { MUTED } else { TEXT };
    ellipsized(
        graphics,
        name,
        (DISPLAY_FACE, 11.25 * s, true),
        name_argb,
        // The percent is hidden with a status, so the status may use its room.
        (
            88.0 * s,
            17.0 * s,
            if status { 268.0 } else { 196.0 } * s,
            22.0 * s,
        ),
    );

    // Meta line: mix, position and active count (hidden with status or no channels).
    if let Some(meta) = meta_text(model) {
        ellipsized(
            graphics,
            &meta,
            (TEXT_FACE, 9.0 * s, false),
            MUTED,
            (88.0 * s, 41.0 * s, 268.0 * s, 20.0 * s),
        );
    }

    if !status {
        if muted {
            point(
                graphics,
                "Muted",
                (DISPLAY_FACE, 11.25 * s, true),
                MUTED,
                356.0 * s,
                18.0 * s,
                true,
            );
        } else {
            point(
                graphics,
                &format!("{percentage}%"),
                (DISPLAY_FACE, 16.5 * s, true),
                TEXT,
                356.0 * s,
                14.0 * s,
                true,
            );
        }

        draw_meter(graphics, percentage, model.adjusting, s);
        draw_peak(graphics, model.peak, s);
        draw_position(graphics, model, s);
    }
}

fn draw_meter(graphics: &Graphics, percentage: u32, adjusting: bool, s: f32) {
    let filled = segment_fill_count(percentage);
    let seg_w = segment_width_dip() * s;
    let gap = METER_GAP_DIP * s;
    let fill = if adjusting { ACCENT } else { MUTED };
    let y = 88.0 * s;
    let h = METER_HEIGHT_DIP * s;
    for index in 0..METER_SEGMENTS {
        let x = METER_X_DIP * s + index as f32 * (seg_w + gap);
        let argb = if index < filled { fill } else { HOVER };
        let _ = graphics.fill_rounded(argb, x, y, seg_w, h, 2.0 * s);
    }
}

fn draw_peak(graphics: &Graphics, peak: f32, s: f32) {
    let y = 62.0 * s;
    let track_w = 36.0 * s;
    let _ = graphics.fill_rounded(HOVER, 26.0 * s, y, track_w, 2.0 * s, 1.0 * s);
    let level = peak.clamp(0.0, 1.0);
    if level > 0.0 {
        let w = (track_w * level).max(2.0 * s);
        let _ = graphics.fill_rounded(MUTED, 26.0 * s, y, w, 2.0 * s, 1.0 * s);
    }
}

fn draw_position(graphics: &Graphics, model: &HudModel, s: f32) {
    if model.channel_count == 0 {
        return;
    }
    if model.channel_count > 6 {
        let label = format!(
            "{}/{}",
            model.selected_index.saturating_add(1),
            model.channel_count
        );
        let _ = graphics.text(Text {
            content: &label,
            font: TEXT_FACE,
            points: pt(9.0 * s),
            bold: false,
            argb: MUTED,
            bounds: RectF {
                X: 24.0 * s,
                Y: 84.0 * s,
                Width: 40.0 * s,
                Height: 16.0 * s,
            },
            horizontal: StringAlignmentCenter,
            vertical: StringAlignmentCenter,
        });
        return;
    }

    let (_, pips) = pip_layout(model.channel_count, model.selected_index);
    for pip in pips {
        let argb = if pip.selected { ACCENT } else { HOVER };
        let _ = graphics.fill_rounded(
            argb,
            pip.x_dip * s,
            90.0 * s,
            pip.width_dip * s,
            4.0 * s,
            2.0 * s,
        );
    }
}

/// `ceil(percent * 24 / 100)`, clamped to the segment count.
pub fn segment_fill_count(percentage: u32) -> u32 {
    let percentage = percentage.min(100);
    (percentage * METER_SEGMENTS)
        .div_ceil(100)
        .min(METER_SEGMENTS)
}

pub fn segment_width_dip() -> f32 {
    (METER_WIDTH_DIP - METER_GAP_DIP * (METER_SEGMENTS - 1) as f32) / METER_SEGMENTS as f32
}

/// Pips laid out left to right with 4 DIP gaps and the selected one widened
/// to a 12 DIP pill. Returns the width of the group and each pip relative to
/// the HUD's left edge; the group is centred under the tile at x = 44.
pub fn pip_layout(channel_count: usize, selected_index: usize) -> (f32, Vec<Pip>) {
    if channel_count == 0 {
        return (0.0, Vec::new());
    }
    let widths: Vec<f32> = (0..channel_count)
        .map(|index| if index == selected_index { 12.0 } else { 4.0 })
        .collect();
    let total = widths.iter().sum::<f32>() + 4.0 * (channel_count.saturating_sub(1)) as f32;
    let mut x = 44.0 - total / 2.0;
    let mut pips = Vec::with_capacity(channel_count);
    for (index, width) in widths.into_iter().enumerate() {
        pips.push(Pip {
            x_dip: x,
            width_dip: width,
            selected: index == selected_index,
        });
        x += width + 4.0;
    }
    (total, pips)
}

/// Meta line, or `None` when there is nothing useful to say.
pub fn meta_text(model: &HudModel) -> Option<String> {
    if status_visible(model) || model.channel_count == 0 {
        return None;
    }
    let mut text = format!(
        "{} \u{00B7} {} of {}",
        model.mix,
        model.selected_index.saturating_add(1),
        model.channel_count
    );
    if model.active_count > 0 {
        text.push_str(&format!(" \u{00B7} {} active", model.active_count));
    }
    Some(text)
}

/// A blank status means "show the channel"; a non-blank one replaces it.
pub fn status_visible(model: &HudModel) -> bool {
    !model.status.trim().is_empty()
}

pub fn volume_percentage(volume: Decimal) -> u32 {
    (volume.clamp(Decimal::ZERO, Decimal::ONE) * Decimal::from(100))
        .round_dp_with_strategy(0, RoundingStrategy::MidpointNearestEven)
        .to_u32()
        .unwrap_or_default()
}

fn ellipsized(
    graphics: &Graphics,
    content: &str,
    face: (&str, f32, bool),
    argb: u32,
    (x, y, w, h): (f32, f32, f32, f32),
) {
    let (font, points, bold) = face;
    let _ = graphics.text_ellipsized(Text {
        content,
        font,
        points: pt(points),
        bold,
        argb,
        bounds: RectF {
            X: x,
            Y: y,
            Width: w,
            Height: h,
        },
        horizontal: StringAlignmentNear,
        vertical: StringAlignmentNear,
    });
}

#[allow(clippy::too_many_arguments)]
fn point(
    graphics: &Graphics,
    content: &str,
    face: (&str, f32, bool),
    argb: u32,
    x: f32,
    y: f32,
    right_aligned: bool,
) {
    let (font, points, bold) = face;
    let _ = graphics.text_at_point(
        Text {
            content,
            font,
            points: pt(points),
            bold,
            argb,
            bounds: RectF {
                X: x,
                Y: y,
                Width: 0.0,
                Height: 0.0,
            },
            horizontal: StringAlignmentNear,
            vertical: StringAlignmentNear,
        },
        right_aligned,
    );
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

    fn model() -> HudModel {
        HudModel {
            channel: "Games".into(),
            mix: "Personal Mix".into(),
            volume: Decimal::new(64, 2),
            peak: 0.55,
            adjusting: true,
            selected_index: 2,
            channel_count: 7,
            active_count: 2,
            status: String::new(),
        }
    }

    #[test]
    fn segment_fill_count_uses_ceiling() {
        assert_eq!(segment_fill_count(0), 0);
        assert_eq!(segment_fill_count(1), 1);
        assert_eq!(segment_fill_count(4), 1);
        assert_eq!(segment_fill_count(5), 2);
        assert_eq!(segment_fill_count(50), 12);
        assert_eq!(segment_fill_count(64), 16);
        assert_eq!(segment_fill_count(100), 24);
        assert_eq!(segment_fill_count(150), 24);
    }

    #[test]
    fn segment_width_leaves_room_for_gaps() {
        let total = segment_width_dip() * 24.0 + METER_GAP_DIP * 23.0;
        assert!((total - METER_WIDTH_DIP).abs() < 0.001);
    }

    #[test]
    fn pip_layout_is_centred_and_marks_selection() {
        let (total, pips) = pip_layout(7, 2);
        assert_eq!(pips.len(), 7);
        assert_eq!(total, 4.0 * 6.0 + 12.0 + 4.0 * 6.0);
        let first = pips.first().unwrap();
        let last = pips.last().unwrap();
        let left = first.x_dip;
        let right = last.x_dip + last.width_dip;
        assert!(((left + right) / 2.0 - 44.0).abs() < 0.001);
        assert!(pips[2].selected);
        assert_eq!(pips[2].width_dip, 12.0);
        assert_eq!(pips[0].width_dip, 4.0);
        assert_eq!(pips[1].x_dip - (pips[0].x_dip + 4.0), 4.0);
    }

    #[test]
    fn no_channels_has_no_pips() {
        assert_eq!(pip_layout(0, 0), (0.0, Vec::new()));
    }

    #[test]
    fn meta_line_format_and_visibility() {
        assert_eq!(
            meta_text(&model()).as_deref(),
            Some("Personal Mix \u{00B7} 3 of 7 \u{00B7} 2 active")
        );
        let mut quiet = model();
        quiet.active_count = 0;
        assert_eq!(
            meta_text(&quiet).as_deref(),
            Some("Personal Mix \u{00B7} 3 of 7")
        );
        let mut connecting = model();
        connecting.status = "Connecting to Wave Link\u{2026}".into();
        assert_eq!(meta_text(&connecting), None);
        let mut empty = model();
        empty.channel_count = 0;
        assert_eq!(meta_text(&empty), None);
    }

    #[test]
    fn status_and_muted_detection() {
        let mut connecting = model();
        connecting.status = "Connecting".into();
        assert!(status_visible(&connecting));
        let mut silent = model();
        silent.volume = Decimal::ZERO;
        assert_eq!(volume_percentage(silent.volume), 0);
        assert_eq!(volume_percentage(model().volume), 64);
    }
}
