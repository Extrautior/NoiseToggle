//! Wave Link tab of the Settings dialog.
//!
//! This page owns its heading text, rows, switches, numeric editors, the HUD
//! theme selector and draft mapping. The settings shell paints the exported
//! heading, cards, and separators and supplies the live Wave Link status strip.
//! HUD rendering remains isolated in `hud_native` and `hud_paint`; only the
//! HUD's monitor enumeration and offscreen theme renderer are reused.

use std::mem::size_of;

use crate::graphics_shapes::Graphics;
use crate::graphics_text::Text;
use crate::hud_theme::{self, HudTheme};
use crate::hud_window::enumerate_monitors;
use crate::settings_controls::{ControlId, SettingsControls, get_text, set_text};
use crate::settings_general::{FONT_FAMILY, Rect, palette, scale};
use crate::settings_paint::InteractionState;
use crate::settings_wave::{
    ACTIVE_HOLD, GROUP_HEADERS, HUD_HIDE, HUD_MONITOR, HUD_OPACITY, NUMBER_SETTINGS,
    NumberFieldSpec, PREVIEW_HUD_BUTTON, SWITCH_ROWS, THEME_CARDS, THEME_LABEL_POS,
    THEME_LABEL_SIZE, VOLUME_STEP, neighbor,
};
use noisetoggle_core::settings_draft::SettingsDraft;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HALFTONE, HDC, InvalidateRect, SRCCOPY,
    SetStretchBltMode, StretchDIBits,
};
use windows::Win32::Graphics::GdiPlus::{PixelOffsetModeDefault, RectF, StringAlignmentCenter};
use windows::Win32::UI::HiDpi::GetDpiForWindow;

// Re-exported for the settings shell's page painting.
pub(crate) use crate::settings_wave::{CARDS, DIVIDERS, NUMBER_FIELDS};

const TOGGLE_IDS: [ControlId; 5] = [1001, 1002, 1003, 1004, 1005];
const FIELD_ID: ControlId = 1010;
const STEP_ID: ControlId = 1020;
const THEME_ID: ControlId = 1030;
const PREVIEW_ID: ControlId = 1040;
const TOGGLE_X: i32 = 672;

const FIELD_SPECS: [NumberFieldSpec; 5] =
    [VOLUME_STEP, HUD_MONITOR, HUD_OPACITY, HUD_HIDE, ACTIVE_HOLD];

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

/// One cached offscreen HUD render used by a theme preview card.
struct ThemePreview {
    width: i32,
    height: i32,
    pixels: Vec<u8>,
}

pub struct WavePage {
    controls: SettingsControls,
    toggles: [HWND; 5],
    fields: [HWND; 5],
    values: [i32; 5],
    display_count: i32,
    theme_buttons: [HWND; 3],
    theme: HudTheme,
    previews: [Option<ThemePreview>; 3],
}

impl WavePage {
    pub(crate) fn is_step_button(id: ControlId) -> bool {
        (STEP_ID..STEP_ID + FIELD_SPECS.len() as i32 * 2).contains(&id)
    }

    /// Maps a control id to its position in the theme row, if it is one.
    pub(crate) fn theme_index(id: ControlId) -> Option<usize> {
        let offset = id - THEME_ID;
        (0..HudTheme::ALL.len() as i32)
            .contains(&offset)
            .then_some(offset as usize)
    }

    pub(crate) fn is_preview_button(id: ControlId) -> bool {
        id == PREVIEW_ID
    }

    pub fn new(parent: HWND, draft: &SettingsDraft) -> Self {
        let wave = &draft.wave_link;
        let raw_dpi = unsafe { GetDpiForWindow(parent) };
        let dpi = if raw_dpi == 0 { 96 } else { raw_dpi };
        let display_count = i32::try_from(enumerate_monitors().len().max(1)).unwrap_or(i32::MAX);
        let mut controls = SettingsControls::new(parent, dpi);

        let flags = [
            wave.enabled,
            wave.capture_wheel,
            wave.select_foreground_on_press,
            wave.only_active_channels,
            wave.show_hud,
        ];
        for &(title, y) in GROUP_HEADERS {
            controls.label_styled(title, rect(48, y, 400, 18), 11.25, true, true);
        }
        let mut toggles = [HWND::default(); 5];
        for (index, row) in SWITCH_ROWS.iter().enumerate() {
            controls.label_styled(row.title, rect(48, row.y + 2, 600, 18), 10.5, true, false);
            controls.label_styled(
                row.description,
                rect(48, row.y + 20, 600, 16),
                9.0,
                false,
                true,
            );
            // The custom toggle paint omits its button text, while the native
            // button keeps that text as its accessible name.
            toggles[index] = controls.checkbox(
                TOGGLE_IDS[index],
                row.title,
                rect(TOGGLE_X, row.y + 7, 46, 26),
                flags[index],
            );
        }

        let mut values = [
            wave.step_percent,
            wave.hud_monitor,
            (wave.hud_opacity * 100.0).round_ties_even() as i32,
            wave.hud_auto_hide_milliseconds,
            wave.active_hold_milliseconds,
        ];
        for (value, field) in values.iter_mut().zip(FIELD_SPECS) {
            let (min, max) = field.value_range(display_count as usize);
            *value = (*value).clamp(min as i32, max as i32);
        }

        let mut fields = [HWND::default(); 5];
        for (index, setting) in NUMBER_SETTINGS.iter().enumerate() {
            debug_assert_eq!(setting.field, FIELD_SPECS[index]);
            let title = if index == 1 {
                format!("Display (1\u{2013}{display_count})")
            } else {
                setting.title.to_string()
            };
            controls.label_styled(
                &title,
                rect(setting.title_pos.0, setting.title_pos.1, 150, 16),
                9.0,
                true,
                true,
            );

            let field = NUMBER_FIELDS[index];
            let base = STEP_ID + (index as i32) * 2;
            controls.push_button(
                base,
                "\u{2212}",
                rect(field.x + 2, field.y + 1, 29, 28),
                false,
            );
            fields[index] = controls.number_edit(
                FIELD_ID + index as i32,
                &values[index].to_string(),
                rect(field.x + 34, field.y + 6, 50, 20),
            );
            controls.push_button(
                base + 1,
                "+",
                rect(field.x + 87, field.y + 1, 29, 28),
                false,
            );
            if let Some((x, y)) = setting.suffix_pos {
                controls.label_styled(setting.suffix, rect(x, y, 40, 16), 9.0, false, true);
            }
        }

        // HUD theme appearance: one owner-drawn preview card per theme plus a
        // secondary button that shows the real HUD with the draft settings.
        controls.label_styled(
            "HUD theme",
            rect(
                THEME_LABEL_POS.0,
                THEME_LABEL_POS.1,
                THEME_LABEL_SIZE.0,
                THEME_LABEL_SIZE.1,
            ),
            9.0,
            true,
            true,
        );
        let mut theme_buttons = [HWND::default(); 3];
        for (index, card) in THEME_CARDS.iter().enumerate() {
            theme_buttons[index] = controls.owner_draw_button(
                THEME_ID + index as i32,
                HudTheme::ALL[index].label(),
                *card,
            );
        }
        controls.push_button(PREVIEW_ID, "Preview HUD", PREVIEW_HUD_BUTTON, false);

        // Render the three previews once per dialog: the source is independent
        // of the window DPI because the card scales it with HALFTONE at paint.
        let model = hud_theme::sample_model();
        let previews = HudTheme::ALL.map(|theme| {
            hud_theme::render_bgra(theme, &model, 1.0).map(|(width, height, mut pixels)| {
                // StretchDIBits ignores alpha: settle the transparent corners
                // of Modern/Minimal onto the card's stage colour.
                hud_theme::flatten_onto(&mut pixels, palette::WINDOW.argb());
                ThemePreview {
                    width,
                    height,
                    pixels,
                }
            })
        });

        // Keep the shell-facing geometry validated while it is wired separately.
        debug_assert_eq!(CARDS.len(), 3);
        debug_assert_eq!(GROUP_HEADERS.len(), 3);
        debug_assert!(DIVIDERS.is_empty());

        Self {
            controls,
            toggles,
            fields,
            values,
            display_count,
            theme_buttons,
            theme: wave.hud_theme,
            previews,
        }
    }

    /// Whether the card at `index` represents the current draft theme.
    pub(crate) fn is_selected(&self, index: usize) -> bool {
        HudTheme::ALL
            .get(index)
            .is_some_and(|theme| *theme == self.theme)
    }

    /// The three owner-drawn preview buttons, for shell hover tracking.
    pub(crate) fn hover_targets(&self) -> [HWND; 3] {
        self.theme_buttons
    }

    /// Maps a preview button HWND back to its theme index.
    pub(crate) fn theme_button_index(&self, button: HWND) -> Option<usize> {
        self.theme_buttons
            .iter()
            .position(|&candidate| candidate == button)
    }

    pub(crate) fn theme_button(&self, index: usize) -> HWND {
        self.theme_buttons.get(index).copied().unwrap_or_default()
    }

    /// The preview button that keyboard focus should move to for `delta`.
    pub(crate) fn focus_neighbor(&self, index: usize, delta: i32) -> HWND {
        self.theme_button(neighbor(index, delta))
    }

    /// Selects a theme and repaints the row. Returns whether the draft changed.
    pub(crate) fn select_theme(&mut self, index: usize) -> bool {
        let Some(theme) = HudTheme::ALL.get(index).copied() else {
            return false;
        };
        let changed = self.theme != theme;
        self.theme = theme;
        for &button in &self.theme_buttons {
            if !button.is_invalid() {
                unsafe {
                    let _ = InvalidateRect(Some(button), None, false);
                }
            }
        }
        changed
    }

    /// `WM_COMMAND` / `BN_CLICKED` router for the ten stepper buttons.
    /// Returns `true` when `id` was consumed.
    pub fn on_command(&mut self, id: ControlId) -> bool {
        let offset = id - STEP_ID;
        if !(0..10).contains(&offset) {
            return false;
        }
        let index = (offset / 2) as usize;
        let step = FIELD_SPECS[index].step as i32;
        let delta = if offset % 2 == 0 { -step } else { step };
        self.commit(index);
        let (min, max) = self.range(index);
        let value = (self.values[index] + delta).clamp(min, max);
        self.set_value(index, value);
        true
    }

    pub(crate) fn commit_field(&mut self, id: ControlId) -> bool {
        let index = id - FIELD_ID;
        if !(0..self.fields.len() as i32).contains(&index) {
            return false;
        }
        self.commit(index as usize);
        true
    }

    /// Commits every editor and writes the page back into the draft.
    pub fn read(&self, draft: &mut SettingsDraft) -> Result<(), String> {
        for (index, &field) in self.fields.iter().enumerate() {
            if field == HWND::default() {
                return Err(format!("Wave Link number field {index} was not created"));
            }
        }
        for (index, &toggle) in self.toggles.iter().enumerate() {
            if toggle == HWND::default() {
                return Err(format!("Wave Link toggle {index} was not created"));
            }
        }
        let number = |index: usize| -> i32 {
            let (min, max) = self.range(index);
            get_text(self.fields[index])
                .trim()
                .parse::<i32>()
                .unwrap_or(self.values[index])
                .clamp(min, max)
        };
        let wave = &mut draft.wave_link;
        wave.enabled = self.checked(0);
        wave.capture_wheel = self.checked(1);
        wave.select_foreground_on_press = self.checked(2);
        wave.only_active_channels = self.checked(3);
        wave.show_hud = self.checked(4);
        wave.step_percent = number(0);
        wave.hud_monitor = number(1);
        wave.hud_opacity = number(2) as f64 / 100.0;
        wave.hud_auto_hide_milliseconds = number(3);
        wave.active_hold_milliseconds = number(4);
        wave.hud_theme = self.theme;
        Ok(())
    }

    /// Paints one theme preview card in response to `WM_DRAWITEM`.
    pub(crate) fn paint_theme_card(
        &self,
        hdc: HDC,
        bounds: Rect,
        index: usize,
        state: InteractionState,
        selected: bool,
    ) {
        if bounds.w <= 0 || bounds.h <= 0 || index >= self.theme_buttons.len() {
            return;
        }
        let dpi = unsafe { GetDpiForWindow(self.theme_buttons[index]) }.max(96);
        let x = bounds.x as f32;
        let y = bounds.y as f32;
        let w = bounds.w as f32;
        let h = bounds.h as f32;
        let radius = scale(8, dpi) as f32;
        let fill = if state.disabled {
            palette::CARD
        } else if state.pressed || selected {
            palette::SELECTED
        } else if state.hovered {
            palette::HOVER
        } else {
            palette::FIELD
        };

        let Ok(graphics) =
            (unsafe { Graphics::from_hdc_with_pixel_offset(hdc, PixelOffsetModeDefault) })
        else {
            return;
        };
        // The owner-drawn button covers its own rectangle: clear the card tone
        // first, then the control surface.
        let _ = graphics.fill_rect(palette::CARD.argb(), x, y, w, h);
        let _ = graphics.fill_rounded(fill.argb(), x, y, w, h, radius);

        let pad = scale(8, dpi) as f32;
        let name_height = scale(18, dpi) as f32;
        let stage = (
            x + pad,
            y + pad,
            (w - pad * 2.0).max(1.0),
            (h - pad * 2.0 - name_height).max(1.0),
        );
        let _ = graphics.fill_rounded(
            palette::WINDOW.argb(),
            stage.0,
            stage.1,
            stage.2,
            stage.3,
            scale(6, dpi) as f32,
        );
        drop(graphics);

        match self.previews.get(index).and_then(Option::as_ref) {
            Some(preview) => blit_preview(hdc, stage, preview),
            None => draw_placeholder(hdc, stage, index, dpi),
        }

        let Ok(graphics) =
            (unsafe { Graphics::from_hdc_with_pixel_offset(hdc, PixelOffsetModeDefault) })
        else {
            return;
        };
        if selected {
            let inset = (0.75 * dpi as f32 / 96.0).max(0.5);
            let _ = graphics.stroke_rounded_with(
                palette::ACCENT.argb(),
                x + inset,
                y + inset,
                w - inset * 2.0,
                h - inset * 2.0,
                (radius - inset).max(1.0),
                (1.5 * dpi as f32 / 96.0).max(1.0),
            );
        }
        if state.focused && !state.disabled {
            let color = palette::FOCUS.argb();
            for inset in [0.5f32, 1.5] {
                let inset = inset * dpi as f32 / 96.0;
                let _ = graphics.stroke_rounded(
                    color,
                    x + inset,
                    y + inset,
                    w - inset * 2.0,
                    h - inset * 2.0,
                    (radius - inset).max(1.0),
                );
            }
        }
        let foreground = if state.disabled {
            palette::FAINT_TEXT
        } else if selected || state.hovered {
            palette::PRIMARY_TEXT
        } else {
            palette::SECONDARY_TEXT
        };
        let _ = graphics.text(Text {
            content: HudTheme::ALL[index].label(),
            font: FONT_FAMILY,
            points: 9.75,
            bold: selected,
            argb: foreground.argb(),
            bounds: RectF {
                X: x + pad,
                Y: y + h - pad - name_height,
                Width: (w - pad * 2.0).max(1.0),
                Height: name_height,
            },
            horizontal: StringAlignmentCenter,
            vertical: StringAlignmentCenter,
        });
    }

    /// Parses the editor text, falling back to the last accepted value.
    fn commit(&mut self, index: usize) {
        let (min, max) = self.range(index);
        let value = get_text(self.fields[index])
            .trim()
            .parse::<i32>()
            .unwrap_or(self.values[index])
            .clamp(min, max);
        self.set_value(index, value);
    }

    fn set_value(&mut self, index: usize, value: i32) {
        self.values[index] = value;
        set_text(self.fields[index], &value.to_string());
    }

    fn range(&self, index: usize) -> (i32, i32) {
        let (min, max) = FIELD_SPECS[index].value_range(self.display_count as usize);
        (min as i32, max as i32)
    }

    fn checked(&self, index: usize) -> bool {
        self.controls.is_checked(self.toggles[index])
    }
}

/// Draws a cached HUD render, aspect-preserved and centred on the stage.
fn blit_preview(hdc: HDC, stage: (f32, f32, f32, f32), preview: &ThemePreview) {
    if preview.width <= 0 || preview.height <= 0 {
        return;
    }
    let required = (preview.width as usize) * (preview.height as usize) * 4;
    if preview.pixels.len() < required {
        return;
    }
    let (stage_x, stage_y, stage_w, stage_h) = stage;
    let fit = (stage_w / preview.width as f32).min(stage_h / preview.height as f32);
    if !fit.is_finite() || fit <= 0.0 {
        return;
    }
    let width = (preview.width as f32 * fit).round().max(1.0) as i32;
    let height = (preview.height as f32 * fit).round().max(1.0) as i32;
    let x = (stage_x + (stage_w - width as f32) / 2.0).round() as i32;
    let y = (stage_y + (stage_h - height as f32) / 2.0).round() as i32;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: preview.width,
            biHeight: -preview.height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: required as u32,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        // HALFTONE keeps the downscaled HUD readable instead of dropping rows.
        SetStretchBltMode(hdc, HALFTONE);
        StretchDIBits(
            hdc,
            x,
            y,
            width,
            height,
            0,
            0,
            preview.width,
            preview.height,
            Some(preview.pixels.as_ptr().cast()),
            &info,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }
}

/// Neutral stand-in used until `hud_theme::render_bgra` can produce pixels.
fn draw_placeholder(hdc: HDC, stage: (f32, f32, f32, f32), index: usize, dpi: u32) {
    let Some(layout) = HudTheme::ALL
        .get(index)
        .map(|theme| hud_theme::layout(*theme, 1.0))
    else {
        return;
    };
    if layout.width <= 0 || layout.height <= 0 {
        return;
    }
    let (stage_x, stage_y, stage_w, stage_h) = stage;
    let fit = (stage_w / layout.width as f32).min(stage_h / layout.height as f32);
    if !fit.is_finite() || fit <= 0.0 {
        return;
    }
    let width = (layout.width as f32 * fit).round().max(1.0);
    let height = (layout.height as f32 * fit).round().max(1.0);
    let x = stage_x + (stage_w - width) / 2.0;
    let y = stage_y + (stage_h - height) / 2.0;
    let Ok(graphics) =
        (unsafe { Graphics::from_hdc_with_pixel_offset(hdc, PixelOffsetModeDefault) })
    else {
        return;
    };
    let radius = scale(6, dpi) as f32;
    let _ = graphics.fill_rounded(palette::FIELD.argb(), x, y, width, height, radius);
    let _ = graphics.stroke_rounded_with(
        palette::FIELD_BORDER.argb(),
        x + 0.5,
        y + 0.5,
        (width - 1.0).max(1.0),
        (height - 1.0).max(1.0),
        radius,
        1.0,
    );
}
