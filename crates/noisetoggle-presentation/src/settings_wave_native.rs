//! Wave Link tab of the Settings dialog.
//!
//! This page owns its heading text, rows, switches, numeric editors, and draft
//! mapping. The settings shell paints the exported heading, cards, and
//! separators and supplies the live Wave Link status strip. HUD rendering
//! remains isolated in `hud_native` and `hud_paint`; only the HUD's monitor
//! enumeration is reused so the display range names monitors the HUD can actually
//! target.

use crate::hud_window::enumerate_monitors;
use crate::settings_controls::{ControlId, SettingsControls, get_text, set_text};
use crate::settings_general::Rect;
use crate::settings_wave::{
    ACTIVE_HOLD, GROUP_HEADERS, HUD_HIDE, HUD_MONITOR, HUD_OPACITY, NUMBER_SETTINGS,
    NumberFieldSpec, SWITCH_ROWS, VOLUME_STEP,
};
use noisetoggle_core::settings_draft::SettingsDraft;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::HiDpi::GetDpiForWindow;

// Re-exported for the settings shell's page painting.
pub(crate) use crate::settings_wave::{CARDS, DIVIDERS, NUMBER_FIELDS};

const TOGGLE_IDS: [ControlId; 5] = [1001, 1002, 1003, 1004, 1005];
const FIELD_ID: ControlId = 1010;
const STEP_ID: ControlId = 1020;
const TOGGLE_X: i32 = 672;

const FIELD_SPECS: [NumberFieldSpec; 5] =
    [VOLUME_STEP, HUD_MONITOR, HUD_OPACITY, HUD_HIDE, ACTIVE_HOLD];

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

pub struct WavePage {
    controls: SettingsControls,
    toggles: [HWND; 5],
    fields: [HWND; 5],
    values: [i32; 5],
    display_count: i32,
}

impl WavePage {
    pub(crate) fn is_step_button(id: ControlId) -> bool {
        (STEP_ID..STEP_ID + FIELD_SPECS.len() as i32 * 2).contains(&id)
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

        // Keep the shell-facing geometry validated while it is wired separately.
        debug_assert_eq!(CARDS.len(), 2);
        debug_assert_eq!(GROUP_HEADERS.len(), 3);
        debug_assert!(DIVIDERS.is_empty());

        Self {
            controls,
            toggles,
            fields,
            values,
            display_count,
        }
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
        Ok(())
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
