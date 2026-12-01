use rust_decimal::{Decimal, RoundingStrategy, prelude::ToPrimitive};
use windows::Win32::Graphics::GdiPlus::{RectF, StringAlignmentNear};

use crate::graphics_shapes::Graphics;
use crate::graphics_text::Text;

use crate::hud_window::{HUD_HEIGHT, HUD_WIDTH, HudModel};

// Colors from source (Color.FromArgb(r, g, b)).
const SURFACE: u32 = 0xFF1E1E20; // 30, 30, 32
const BORDER: u32 = 0xFF444448; // 68, 68, 72
const ACCENT: u32 = 0xFF60CDFF; // 96, 205, 255
const PRIMARY: u32 = 0xFFFAFAFA; // 250, 250, 250
const SECONDARY: u32 = 0xFFB7B7BD; // 183, 183, 189
const QUIET: u32 = 0xFF404044; // 64, 64, 68

const DISPLAY_FACE: &str = "Segoe UI Variable Display";
const TEXT_FACE: &str = "Segoe UI Variable Text";

const LABEL: (&str, f32, bool) = (TEXT_FACE, 8.25, true);
const DETAIL: (&str, f32, bool) = (TEXT_FACE, 8.25, false);
const VOLUME: (&str, f32, bool) = (DISPLAY_FACE, 20.0, true);

fn label(
    graphics: &Graphics,
    content: &str,
    face: (&str, f32, bool),
    argb: u32,
    (x, y): (f32, f32),
    right_aligned: bool,
) {
    let (font, points, bold) = face;
    let _ = graphics.text_at_point(
        Text {
            content,
            font,
            points,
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

pub fn paint(graphics: &Graphics, model: &HudModel) {
    let _ = graphics.high_quality_compositing();
    let width = HUD_WIDTH as f32;
    let height = HUD_HEIGHT as f32;

    // OnPaintBackground: Graphics.Clear(Color.FromArgb(30, 30, 32))
    let _ = graphics.clear(SURFACE);

    // RoundedRectangle(new RectangleF(0.5f, 0.5f, Width - 1f, Height - 1f), 15f)
    // filled with (30,30,32) and drawn with a 1px (68,68,72) pen.
    let (px, py, pw, ph) = (0.5f32, 0.5f32, width - 1.0, height - 1.0);
    let _ = graphics.fill_rounded(SURFACE, px, py, pw, ph, 15.0);
    let _ = graphics.stroke_rounded(BORDER, px, py, pw, ph, 15.0);

    // FillHudRoundedRectangle(accent, new RectangleF(0, 39, 3, 88), 1.5f)
    let _ = graphics.fill_rounded(ACCENT, 0.0, 39.0, 3.0, 88.0, 1.5);

    // Top-left label: Segoe UI Variable Text 8.25pt Bold.
    label(
        graphics,
        if model.adjusting {
            "ADJUSTING"
        } else {
            "SELECT CHANNEL"
        },
        LABEL,
        ACCENT,
        (31.0, 20.0),
        false,
    );

    // Top-right counter: accent when any channel is active, else secondary.
    let active = if model.active_count == 1 {
        "1 ACTIVE".to_string()
    } else {
        format!("{} ACTIVE", model.active_count)
    };
    label(
        graphics,
        &active,
        LABEL,
        if model.active_count > 0 {
            ACCENT
        } else {
            SECONDARY
        },
        (width - 31.0, 20.0),
        true,
    );

    // Channel title: status overrides channel when not null/whitespace,
    // drawn into RectangleF(30, 47, 285, 36) with no wrap.
    let title = if model.status.trim().is_empty() {
        model.channel.as_str()
    } else {
        model.status.as_str()
    };
    let _ = graphics.text_ellipsized(Text {
        content: title,
        font: DISPLAY_FACE,
        points: 18.0,
        bold: true,
        argb: PRIMARY,
        bounds: RectF {
            X: 30.0,
            Y: 47.0,
            Width: 285.0,
            Height: 36.0,
        },
        horizontal: StringAlignmentNear,
        vertical: StringAlignmentNear,
    });

    let percentage = volume_percentage(model.volume);
    let volume_text = format!("{}%", percentage);
    label(
        graphics,
        &volume_text,
        VOLUME,
        PRIMARY,
        (width - 31.0, 44.0),
        true,
    );

    // Volume track: RectangleF(31, 94, Width - 62, 7), quiet fill, accent fill
    // clamped to a 7px minimum once any level is present.
    let (track_x, track_y, track_w, track_h) = (31.0f32, 94.0f32, width - 62.0, 7.0f32);
    let _ = graphics.fill_rounded(QUIET, track_x, track_y, track_w, track_h, 3.5);
    let volume_width = track_w * percentage as f32 / 100.0;
    if volume_width > 0.0 {
        let _ = graphics.fill_rounded(ACCENT, track_x, track_y, volume_width.max(7.0), 7.0, 3.5);
    }

    // Signal row.
    label(graphics, "SIGNAL", LABEL, SECONDARY, (31.0, 113.0), false);
    let (meter_x, meter_y, meter_w, meter_h) = (85.0f32, 119.0f32, width - 116.0, 4.0f32);
    let _ = graphics.fill_rounded(QUIET, meter_x, meter_y, meter_w, meter_h, 2.0);
    let peak_width = meter_w * model.peak.clamp(0.0, 1.0);
    if peak_width > 0.0 {
        let _ = graphics.fill_rounded(ACCENT, meter_x, meter_y, peak_width.max(4.0), 4.0, 2.0);
    }

    // Footer: mix and 1-based position (em dash when empty), then the hint.
    let position = if model.channel_count > 0 {
        format!("{}/{}", model.selected_index + 1, model.channel_count)
    } else {
        "\u{2014}".to_string()
    };
    let footer = format!("{}  \u{00B7}  {}", model.mix, position);
    label(graphics, &footer, DETAIL, SECONDARY, (31.0, 145.0), false);
    label(
        graphics,
        if model.adjusting {
            "Turn to set level  \u{00B7}  Press to browse"
        } else {
            "Turn to choose  \u{00B7}  Press to adjust"
        },
        DETAIL,
        SECONDARY,
        (width - 31.0, 145.0),
        true,
    );
}

fn volume_percentage(volume: Decimal) -> u32 {
    (volume.clamp(Decimal::ZERO, Decimal::ONE) * Decimal::from(100))
        .round_dp_with_strategy(0, RoundingStrategy::MidpointNearestEven)
        .to_u32()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentages_round_decimal_midpoints_to_even() {
        assert_eq!(volume_percentage(Decimal::new(5, 3)), 0);
        assert_eq!(volume_percentage(Decimal::new(15, 3)), 2);
        assert_eq!(volume_percentage(Decimal::new(545, 3)), 54);
        assert_eq!(volume_percentage(Decimal::from(2)), 100);
    }
}
