//! Settings-only GDI+ painting for reusable control roles.
//!
//! The existing `WidgetKind` entry point remains available to callers while the
//! richer state entry points let native controls paint hover, press, focus and
//! disabled states. No HUD renderer uses this module.

use std::fmt;

use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, GetDeviceCaps, HDC, HGDIOBJ, IntersectClipRect,
    LOGPIXELSX, RGN_ERROR, RestoreDC, SaveDC,
};
use windows::Win32::Graphics::GdiPlus::{
    PixelOffsetModeDefault, RectF, Status, StringAlignmentCenter, StringAlignmentNear,
};

use crate::graphics_shapes::Graphics;
use crate::graphics_text::Text;
use crate::settings_general::{FONT_FAMILY, Rect, Rgb, palette};
use crate::ui_icons::{self, Icon};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InteractionState {
    pub hovered: bool,
    pub pressed: bool,
    pub focused: bool,
    pub disabled: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SwitchState {
    pub checked: bool,
    pub position: f32,
    pub hovered: bool,
    pub pressed: bool,
    pub focused: bool,
    pub disabled: bool,
}

/// One settings control appearance used by the page controls and shell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WidgetKind<'a> {
    SettingsCard,
    NumberField,
    ModernToggle {
        checked: bool,
        position: f32,
        focused: bool,
    },
    ModernButton {
        text: &'a str,
        primary: bool,
        hovered: bool,
    },
    NavigationButton {
        text: &'a str,
        selected: bool,
        hovered: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaintError {
    InvalidBounds,
    InvalidTogglePosition,
    ClipUnavailable,
    ClipRestoreFailed,
    BackgroundUnavailable,
    GdiPlus(Status),
    TextFailed,
}

impl fmt::Display for PaintError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBounds => formatter.write_str("widget bounds are empty or out of range"),
            Self::InvalidTogglePosition => {
                formatter.write_str("toggle position must be finite and between zero and one")
            }
            Self::ClipUnavailable => formatter.write_str("the paint clip could not be established"),
            Self::ClipRestoreFailed => formatter.write_str("the paint clip could not be restored"),
            Self::BackgroundUnavailable => {
                formatter.write_str("the settings surface could not be painted")
            }
            Self::GdiPlus(status) => {
                write!(formatter, "GDI+ paint failed with status {}", status.0)
            }
            Self::TextFailed => formatter.write_str("the control label could not be painted"),
        }
    }
}

impl std::error::Error for PaintError {}

impl From<Status> for PaintError {
    fn from(status: Status) -> Self {
        Self::GdiPlus(status)
    }
}

/// Paints one established settings widget into `hdc` at device-pixel `bounds`.
pub fn draw(hdc: HDC, bounds: Rect, widget: WidgetKind<'_>) -> Result<(), PaintError> {
    validate_bounds(bounds)?;
    validate_widget(widget)?;
    validate_widget_bounds(bounds, widget)?;

    let right = bounds
        .x
        .checked_add(bounds.w)
        .ok_or(PaintError::InvalidBounds)?;
    let bottom = bounds
        .y
        .checked_add(bounds.h)
        .ok_or(PaintError::InvalidBounds)?;
    let saved = unsafe { SaveDC(hdc) };
    if saved == 0 {
        return Err(PaintError::ClipUnavailable);
    }
    let clip_region = unsafe { IntersectClipRect(hdc, bounds.x, bounds.y, right, bottom) };
    let result = if clip_region == RGN_ERROR {
        Err(PaintError::ClipUnavailable)
    } else {
        paint_clipped(hdc, bounds, widget)
    };
    if !unsafe { RestoreDC(hdc, saved) }.as_bool() {
        return Err(PaintError::ClipRestoreFailed);
    }
    result
}

/// Paints a native button with the complete settings interaction vocabulary.
pub fn draw_button(
    hdc: HDC,
    bounds: Rect,
    text: &str,
    primary: bool,
    state: InteractionState,
) -> Result<(), PaintError> {
    validate_bounds(bounds)?;
    paint_button(hdc, bounds, text, primary, state)
}

/// Paints a native switch while retaining the native checkbox as its owner.
pub fn draw_switch(hdc: HDC, bounds: Rect, state: SwitchState) -> Result<(), PaintError> {
    validate_bounds(bounds)?;
    if !state.position.is_finite() || !(0.0..=1.0).contains(&state.position) {
        return Err(PaintError::InvalidTogglePosition);
    }
    paint_switch(hdc, bounds, state)
}

/// Paints the filled surface of an edit or drop-down field.
pub fn draw_field(hdc: HDC, bounds: Rect, state: InteractionState) -> Result<(), PaintError> {
    validate_bounds(bounds)?;
    let radius = dip(hdc, 7) as f32;
    let graphics = settings_graphics(hdc)?;
    let fill = if state.disabled {
        palette::CARD.argb()
    } else if state.hovered {
        palette::HOVER.argb()
    } else {
        palette::FIELD.argb()
    };
    graphics.fill_rounded(
        fill,
        bounds.x as f32,
        bounds.y as f32,
        bounds.w as f32,
        bounds.h as f32,
        radius,
    )?;
    draw_field_frame(hdc, bounds, state)
}

/// Paints only the field border, allowing native edit text to remain visible.
pub fn draw_field_frame(hdc: HDC, bounds: Rect, state: InteractionState) -> Result<(), PaintError> {
    validate_bounds(bounds)?;
    let graphics = settings_graphics(hdc)?;
    let radius = dip(hdc, 7) as f32;
    let border = if state.disabled {
        palette::BORDER.argb()
    } else if state.focused {
        palette::FOCUS.argb()
    } else {
        palette::FIELD_BORDER.argb()
    };
    let inset = 0.5f32;
    graphics.stroke_rounded(
        border,
        bounds.x as f32 + inset,
        bounds.y as f32 + inset,
        bounds.w as f32 - inset * 2.0,
        bounds.h as f32 - inset * 2.0,
        radius,
    )?;
    if state.focused && !state.disabled {
        graphics.stroke_rounded(
            border,
            bounds.x as f32 + 1.5,
            bounds.y as f32 + 1.5,
            bounds.w as f32 - 3.0,
            bounds.h as f32 - 3.0,
            (radius - 1.0).max(1.0),
        )?;
    }
    Ok(())
}

/// Adds focus and disabled state to the backwards-compatible navigation widget.
pub fn draw_navigation(
    hdc: HDC,
    bounds: Rect,
    text: &str,
    icon: Option<Icon>,
    selected: bool,
    state: InteractionState,
) -> Result<(), PaintError> {
    validate_bounds(bounds)?;
    paint_navigation(hdc, bounds, text, icon, selected, state)
}

fn validate_bounds(bounds: Rect) -> Result<(), PaintError> {
    if bounds.w <= 0 || bounds.h <= 0 {
        return Err(PaintError::InvalidBounds);
    }
    bounds
        .x
        .checked_add(bounds.w)
        .ok_or(PaintError::InvalidBounds)?;
    bounds
        .y
        .checked_add(bounds.h)
        .ok_or(PaintError::InvalidBounds)?;
    Ok(())
}

fn validate_widget(widget: WidgetKind<'_>) -> Result<(), PaintError> {
    if let WidgetKind::ModernToggle { position, .. } = widget
        && (!position.is_finite() || !(0.0..=1.0).contains(&position))
    {
        return Err(PaintError::InvalidTogglePosition);
    }
    Ok(())
}

fn validate_widget_bounds(bounds: Rect, widget: WidgetKind<'_>) -> Result<(), PaintError> {
    let needs_navigation_text = matches!(
        widget,
        WidgetKind::NavigationButton { text, .. } if !text.is_empty()
    );
    if needs_navigation_text && bounds.w <= 24 {
        return Err(PaintError::InvalidBounds);
    }
    Ok(())
}

fn paint_clipped(hdc: HDC, bounds: Rect, widget: WidgetKind<'_>) -> Result<(), PaintError> {
    match widget {
        WidgetKind::SettingsCard => paint_settings_card(hdc, bounds),
        WidgetKind::NumberField => {
            let graphics = settings_graphics(hdc)?;
            graphics.fill_rounded(
                palette::FIELD.argb(),
                bounds.x as f32,
                bounds.y as f32,
                bounds.w as f32,
                bounds.h as f32,
                dip(hdc, 7) as f32,
            )?;
            Ok(())
        }
        WidgetKind::ModernToggle {
            checked,
            position,
            focused,
        } => paint_switch(
            hdc,
            bounds,
            SwitchState {
                checked,
                position,
                focused,
                ..SwitchState::default()
            },
        ),
        WidgetKind::ModernButton {
            text,
            primary,
            hovered,
        } => paint_button(
            hdc,
            bounds,
            text,
            primary,
            InteractionState {
                hovered,
                ..InteractionState::default()
            },
        ),
        WidgetKind::NavigationButton {
            text,
            selected,
            hovered,
        } => paint_navigation(
            hdc,
            bounds,
            text,
            navigation_icon(text),
            selected,
            InteractionState {
                hovered,
                ..InteractionState::default()
            },
        ),
    }
}

fn paint_settings_card(hdc: HDC, bounds: Rect) -> Result<(), PaintError> {
    fill_surface_rect(hdc, bounds, palette::WINDOW.argb())?;
    let graphics = settings_graphics(hdc)?;
    let x = bounds.x as f32;
    let y = bounds.y as f32;
    let width = bounds.w as f32;
    let height = bounds.h as f32;
    let radius = dip(hdc, 8) as f32;
    // Surfaces separate by tone; a card needs no border stroke.
    graphics.fill_rounded(
        palette::CARD.argb(),
        x + 0.5,
        y + 0.5,
        width - 1.0,
        height - 1.0,
        radius,
    )?;
    Ok(())
}

fn paint_switch(hdc: HDC, bounds: Rect, state: SwitchState) -> Result<(), PaintError> {
    let graphics = settings_graphics(hdc)?;
    let track_width = dip(hdc, 44) as f32;
    let track_height = dip(hdc, 22) as f32;
    let knob_size = dip(hdc, 16) as f32;
    let side_inset = dip(hdc, 4) as f32;
    let track_x = bounds.x as f32 + (bounds.w as f32 - track_width) / 2.0;
    let track_y = bounds.y as f32 + (bounds.h as f32 - track_height) / 2.0;
    let radius = track_height / 2.0;

    let track_color = if state.disabled {
        if state.checked {
            muted(palette::SWITCH_ON, palette::WINDOW)
        } else {
            palette::FIELD.argb()
        }
    } else if state.checked {
        if state.pressed {
            muted(palette::SWITCH_ON, palette::WINDOW)
        } else {
            palette::SWITCH_ON.argb()
        }
    } else if state.pressed {
        palette::SELECTED.argb()
    } else if state.hovered {
        palette::HOVER.argb()
    } else {
        palette::SELECTED.argb()
    };
    graphics.fill_rounded(
        track_color,
        track_x,
        track_y,
        track_width,
        track_height,
        radius,
    )?;

    let knob_travel = track_width - knob_size - side_inset * 2.0;
    let knob_x = track_x + side_inset + state.position * knob_travel;
    let knob_y = track_y + (track_height - knob_size) / 2.0;
    // The knob is a glyph on the silver track when checked, so it uses the
    // on-accent colour there and the light text colour on the dark off track.
    let knob_color = if state.disabled {
        palette::SECONDARY_TEXT.argb()
    } else if state.checked {
        palette::ON_ACCENT.argb()
    } else {
        palette::PRIMARY_TEXT.argb()
    };
    graphics.fill_ellipse(knob_color, knob_x, knob_y, knob_size, knob_size)?;

    if state.focused && !state.disabled {
        focus_ring(hdc, bounds, 13)?;
    } else if state.hovered && !state.disabled && !state.checked {
        graphics.stroke_rounded(
            palette::FIELD_BORDER.argb(),
            track_x + 0.5,
            track_y + 0.5,
            track_width - 1.0,
            track_height - 1.0,
            radius,
        )?;
    }
    Ok(())
}

fn paint_button(
    hdc: HDC,
    bounds: Rect,
    text: &str,
    primary: bool,
    state: InteractionState,
) -> Result<(), PaintError> {
    let graphics = settings_graphics(hdc)?;
    let x = bounds.x as f32;
    let y = bounds.y as f32;
    let width = bounds.w as f32;
    let height = bounds.h as f32;
    let radius = dip(hdc, 7) as f32;

    let (fill, border, text_color) = if state.disabled {
        (
            palette::CARD.argb(),
            palette::BORDER.argb(),
            palette::FAINT_TEXT.argb(),
        )
    } else if primary {
        let fill = if state.pressed {
            muted(palette::PRIMARY_FILL, palette::WINDOW)
        } else if state.hovered {
            palette::PRIMARY_FILL_HOVER.argb()
        } else {
            palette::PRIMARY_FILL.argb()
        };
        (
            fill,
            palette::PRIMARY_FILL.argb(),
            palette::ON_ACCENT.argb(),
        )
    } else {
        let fill = if state.pressed {
            palette::SELECTED.argb()
        } else if state.hovered {
            palette::HOVER.argb()
        } else {
            palette::FIELD.argb()
        };
        (
            fill,
            palette::FIELD_BORDER.argb(),
            palette::PRIMARY_TEXT.argb(),
        )
    };

    graphics.fill_rounded(fill, x + 0.5, y + 0.5, width - 1.0, height - 1.0, radius)?;
    graphics.stroke_rounded(border, x + 0.5, y + 0.5, width - 1.0, height - 1.0, radius)?;

    if !text.is_empty() {
        let press_offset = if state.pressed {
            dip(hdc, 1) as f32
        } else {
            0.0
        };
        let text_bounds = RectF {
            X: x + dip(hdc, 10) as f32,
            Y: y + press_offset,
            Width: (width - dip(hdc, 20) as f32).max(1.0),
            Height: height,
        };
        if !graphics.text_ellipsized(Text {
            content: text,
            font: FONT_FAMILY,
            points: 10.0,
            bold: primary,
            argb: text_color,
            bounds: text_bounds,
            horizontal: StringAlignmentCenter,
            vertical: StringAlignmentCenter,
        }) {
            return Err(PaintError::TextFailed);
        }
    }

    if state.focused && !state.disabled {
        focus_ring(hdc, bounds, 8)?;
    }
    Ok(())
}

fn paint_navigation(
    hdc: HDC,
    bounds: Rect,
    text: &str,
    icon: Option<Icon>,
    selected: bool,
    state: InteractionState,
) -> Result<(), PaintError> {
    let graphics = settings_graphics(hdc)?;
    let x = bounds.x as f32;
    let y = bounds.y as f32;
    let width = bounds.w as f32;
    let height = bounds.h as f32;
    let background = if state.disabled {
        None
    } else if selected || state.pressed {
        Some(palette::SELECTED.argb())
    } else if state.hovered {
        Some(palette::HOVER.argb())
    } else {
        None
    };
    if let Some(background) = background {
        graphics.fill_rounded(background, x, y, width, height, dip(hdc, 7) as f32)?;
    }
    if selected && !state.disabled {
        // Small silver marker: the only selected-category cue besides the fill.
        let bar_width = dip(hdc, 2).max(1) as f32;
        let bar_inset = dip(hdc, 7) as f32;
        graphics.fill_rounded(
            palette::ACCENT.argb(),
            x + dip(hdc, 5) as f32,
            y + bar_inset,
            bar_width,
            (height - bar_inset * 2.0).max(1.0),
            bar_width / 2.0,
        )?;
    }

    let foreground = if state.disabled {
        palette::FAINT_TEXT.argb()
    } else if selected {
        palette::PRIMARY_TEXT.argb()
    } else {
        palette::SECONDARY_TEXT.argb()
    };
    let mut text_x = x + dip(hdc, 18) as f32;
    if let Some(icon) = icon {
        let icon_size = dip(hdc, 20);
        let icon_bounds = Rect {
            x: bounds.x + dip(hdc, 14),
            y: bounds.y + (bounds.h - icon_size) / 2,
            w: icon_size,
            h: icon_size,
        };
        ui_icons::draw_icon(hdc, icon_bounds, icon, foreground);
        text_x = x + dip(hdc, 44) as f32;
    }

    if !text.is_empty()
        && !graphics.text(Text {
            content: text,
            font: FONT_FAMILY,
            points: 10.0,
            bold: selected,
            argb: foreground,
            bounds: RectF {
                X: text_x,
                Y: y,
                Width: (x + width - dip(hdc, 10) as f32 - text_x).max(1.0),
                Height: height,
            },
            horizontal: StringAlignmentNear,
            vertical: StringAlignmentCenter,
        })
    {
        return Err(PaintError::TextFailed);
    }

    if state.focused && !state.disabled {
        focus_ring(hdc, bounds, 8)?;
    }
    Ok(())
}

fn navigation_icon(text: &str) -> Option<Icon> {
    match text {
        "General" => Some(Icon::General),
        "App rules" => Some(Icon::Rules),
        "Wave Link" => Some(Icon::Wave),
        _ => None,
    }
}

fn focus_ring(hdc: HDC, bounds: Rect, radius_dip: i32) -> Result<(), PaintError> {
    let graphics = settings_graphics(hdc)?;
    let radius = dip(hdc, radius_dip) as f32;
    let color = palette::FOCUS.argb();
    for inset in [0.5f32, 1.5] {
        graphics.stroke_rounded(
            color,
            bounds.x as f32 + inset,
            bounds.y as f32 + inset,
            bounds.w as f32 - inset * 2.0,
            bounds.h as f32 - inset * 2.0,
            (radius - inset + 0.5).max(1.0),
        )?;
    }
    Ok(())
}

fn settings_graphics(hdc: HDC) -> Result<Graphics, PaintError> {
    Ok(unsafe { Graphics::from_hdc_with_pixel_offset(hdc, PixelOffsetModeDefault) }?)
}

fn dip(hdc: HDC, value: i32) -> i32 {
    let dpi = unsafe { GetDeviceCaps(Some(hdc), LOGPIXELSX) }.max(96);
    ((i64::from(value) * i64::from(dpi) + 48) / 96) as i32
}

fn muted(color: Rgb, toward: Rgb) -> u32 {
    fn mix(high: u8, low: u8) -> u8 {
        ((u16::from(high) * 3 + u16::from(low)) / 4) as u8
    }
    Rgb(
        mix(color.0, toward.0),
        mix(color.1, toward.1),
        mix(color.2, toward.2),
    )
    .argb()
}

fn fill_surface_rect(hdc: HDC, bounds: Rect, argb: u32) -> Result<(), PaintError> {
    let brush = unsafe { CreateSolidBrush(color_ref(argb)) };
    if brush.0.is_null() {
        return Err(PaintError::BackgroundUnavailable);
    }
    let rectangle = RECT {
        left: bounds.x,
        top: bounds.y,
        right: bounds.x + bounds.w,
        bottom: bounds.y + bounds.h,
    };
    let filled = unsafe { FillRect(hdc, &rectangle, brush) };
    let deleted = unsafe { DeleteObject(HGDIOBJ(brush.0)) };
    if filled == 0 || deleted.0 == 0 {
        return Err(PaintError::BackgroundUnavailable);
    }
    Ok(())
}

fn color_ref(argb: u32) -> COLORREF {
    COLORREF(((argb & 0x0000_00FF) << 16) | (argb & 0x0000_FF00) | ((argb & 0x00FF_0000) >> 16))
}
