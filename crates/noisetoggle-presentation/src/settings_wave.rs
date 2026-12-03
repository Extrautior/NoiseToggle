//! Layout and numeric contracts for the redesigned Wave Link page.
//!
//! The switch and tuning cards remain page-local rectangles so the settings
//! shell can paint them without changing the Wave Link HUD or its graphics.

use crate::settings_general::Rect;
use noisetoggle_config::HudTheme;

/// Numeric field declaration and its original persisted limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NumberFieldSpec {
    pub key: &'static str,
    pub min: u32,
    pub max: u32,
    pub step: u32,
}

impl NumberFieldSpec {
    /// `HudMonitor` is one-based and limited to the actual display count.
    pub fn value_range(self, display_count: usize) -> (u32, u32) {
        let max = if self.key == HUD_MONITOR.key {
            u32::try_from(display_count.max(1)).unwrap_or(u32::MAX)
        } else {
            self.max
        };
        (self.min, max)
    }
}

pub const VOLUME_STEP: NumberFieldSpec = NumberFieldSpec {
    key: "wave_link.step_percent",
    min: 1,
    max: 25,
    step: 1,
};

/// Declared with a dynamic range; `value_range` replaces the placeholder max.
pub const HUD_MONITOR: NumberFieldSpec = NumberFieldSpec {
    key: "wave_link.hud_monitor",
    min: 1,
    max: 1,
    step: 1,
};

pub const HUD_OPACITY: NumberFieldSpec = NumberFieldSpec {
    key: "wave_link.hud_opacity",
    min: 65,
    max: 98,
    step: 1,
};

pub const HUD_HIDE: NumberFieldSpec = NumberFieldSpec {
    key: "wave_link.hud_auto_hide_milliseconds",
    min: 500,
    max: 10_000,
    step: 100,
};

pub const ACTIVE_HOLD: NumberFieldSpec = NumberFieldSpec {
    key: "wave_link.active_hold_milliseconds",
    min: 250,
    max: 30_000,
    step: 250,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SwitchRowSpec {
    pub title: &'static str,
    pub description: &'static str,
    pub y: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NumberSettingSpec {
    pub field: NumberFieldSpec,
    pub title: &'static str,
    pub title_pos: (i32, i32),
    pub suffix: &'static str,
    pub suffix_pos: Option<(i32, i32)>,
}

/// The grouped switch rows, the separate numeric tuning surface, and the HUD
/// theme appearance section appended below them.
pub(crate) const THEME_CARD: Rect = Rect {
    x: 28,
    y: 640,
    w: 714,
    h: 132,
};

pub(crate) const CARDS: &[Rect] = &[
    Rect {
        x: 28,
        y: 172,
        w: 714,
        h: 312,
    },
    Rect {
        x: 28,
        y: 500,
        w: 714,
        h: 124,
    },
    THEME_CARD,
];

/// Page heading owned by the Wave Link page and rendered by the settings shell.
pub const PAGE_TITLE: &str = "Wave Link";
pub const PAGE_SUBTITLE: &str = "Control the focused or active channel from the keyboard wheel.";

/// Logical groups inside the switch surface.
pub(crate) const GROUP_HEADERS: &[(&str, i32)] =
    &[("Wheel input", 182), ("Behavior", 296), ("HUD", 414)];

/// Groups are separated by spacing and their headings, not rules.
pub(crate) const DIVIDERS: &[Rect] = &[];

/// Four fields share the first line; `Keep active` starts the second line.
pub(crate) const NUMBER_FIELDS: &[Rect] = &[
    Rect {
        x: 48,
        y: 526,
        w: 118,
        h: 30,
    },
    Rect {
        x: 208,
        y: 526,
        w: 118,
        h: 30,
    },
    Rect {
        x: 368,
        y: 526,
        w: 118,
        h: 30,
    },
    Rect {
        x: 528,
        y: 526,
        w: 118,
        h: 30,
    },
    Rect {
        x: 48,
        y: 584,
        w: 118,
        h: 30,
    },
];

pub(crate) const SWITCH_ROWS: &[SwitchRowSpec] = &[
    SwitchRowSpec {
        title: "Enable wheel controls",
        description: "Connect media-volume keys to Wave Link.",
        y: 200,
    },
    SwitchRowSpec {
        title: "Capture media wheel",
        description: "Prevent the same input from changing Windows master volume.",
        y: 244,
    },
    SwitchRowSpec {
        title: "Follow focused app",
        description: "Each new wheel use starts on the focused app. Press to browse channels.",
        y: 318,
    },
    SwitchRowSpec {
        title: "Only active channels",
        description: "Keep the wheel list limited to channels producing audio.",
        y: 362,
    },
    SwitchRowSpec {
        title: "Show HUD",
        description: "Display the floating channel panel while using the wheel.",
        y: 436,
    },
];

pub(crate) const NUMBER_SETTINGS: &[NumberSettingSpec] = &[
    NumberSettingSpec {
        field: VOLUME_STEP,
        title: "Volume step",
        title_pos: (48, 508),
        suffix: "%",
        suffix_pos: Some((170, 534)),
    },
    NumberSettingSpec {
        field: HUD_MONITOR,
        title: "Display",
        title_pos: (208, 508),
        suffix: "",
        suffix_pos: None,
    },
    NumberSettingSpec {
        field: HUD_OPACITY,
        title: "Opacity",
        title_pos: (368, 508),
        suffix: "%",
        suffix_pos: Some((490, 534)),
    },
    NumberSettingSpec {
        field: HUD_HIDE,
        title: "Hide after",
        title_pos: (528, 508),
        suffix: "ms",
        suffix_pos: Some((650, 534)),
    },
    NumberSettingSpec {
        field: ACTIVE_HOLD,
        title: "Keep active",
        title_pos: (48, 566),
        suffix: "ms",
        suffix_pos: Some((170, 592)),
    },
];

/// "HUD theme" heading inside the appearance section.
pub(crate) const THEME_LABEL_POS: (i32, i32) = (48, 650);
pub(crate) const THEME_LABEL_SIZE: (i32, i32) = (200, 18);

/// Secondary button that shows the real HUD with the draft settings.
pub(crate) const PREVIEW_HUD_BUTTON: Rect = Rect {
    x: 630,
    y: 646,
    w: 92,
    h: 30,
};

/// One selectable preview card per theme, in `HudTheme::ALL` order.
pub(crate) const THEME_CARDS: [Rect; 3] = [
    Rect {
        x: 48,
        y: 680,
        w: 214,
        h: 84,
    },
    Rect {
        x: 278,
        y: 680,
        w: 214,
        h: 84,
    },
    Rect {
        x: 508,
        y: 680,
        w: 214,
        h: 84,
    },
];

/// Moves the keyboard focus cursor within the theme row, wrapping at both ends.
pub(crate) fn neighbor(index: usize, delta: i32) -> usize {
    let len = HudTheme::ALL.len() as i32;
    (index as i32 + delta).rem_euclid(len) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heading_keeps_the_original_wording() {
        assert_eq!(PAGE_TITLE, "Wave Link");
        assert_eq!(
            PAGE_SUBTITLE,
            "Control the focused or active channel from the keyboard wheel."
        );
    }

    #[test]
    fn cards_span_the_single_content_column() {
        assert_eq!(CARDS.len(), 3);
        for card in CARDS {
            assert_eq!(card.x, 28);
            assert_eq!(card.w, 714);
            assert_eq!(card.x + card.w, 742);
        }
        assert_eq!(CARDS[0].y, 172);
        assert!(CARDS[0].y + CARDS[0].h < CARDS[1].y);
        assert_eq!(CARDS[1].y + CARDS[1].h, 624);
        assert!(CARDS[1].y + CARDS[1].h < CARDS[2].y);
        assert_eq!(CARDS[2].y + CARDS[2].h, 772);
    }

    #[test]
    fn theme_row_sits_inside_the_appearance_card_after_the_tuning_rows() {
        assert!(THEME_CARD.y >= CARDS[1].y + CARDS[1].h);
        for card in THEME_CARDS {
            assert!(card.x >= THEME_CARD.x + 20);
            assert!(card.x + card.w <= THEME_CARD.x + THEME_CARD.w - 20);
            assert!(card.y >= THEME_CARD.y);
            assert!(card.y + card.h <= THEME_CARD.y + THEME_CARD.h - 8);
        }
        // Preview cards share one row and never overlap.
        for pair in THEME_CARDS.windows(2) {
            assert_eq!(pair[0].y, pair[1].y);
            assert!(pair[0].x + pair[0].w < pair[1].x);
        }
        // The secondary button sits on the heading line, clear of the cards.
        assert!(PREVIEW_HUD_BUTTON.y + PREVIEW_HUD_BUTTON.h <= THEME_CARDS[0].y);
        const {
            assert!(
                PREVIEW_HUD_BUTTON.x + PREVIEW_HUD_BUTTON.w <= THEME_CARD.x + THEME_CARD.w - 20
            );
            assert!(PREVIEW_HUD_BUTTON.y >= THEME_CARD.y);
        }
    }

    #[test]
    fn keyboard_cursor_cycles_through_the_three_themes() {
        assert_eq!(neighbor(0, 1), 1);
        assert_eq!(neighbor(1, 1), 2);
        assert_eq!(neighbor(2, 1), 0);
        assert_eq!(neighbor(0, -1), 2);
        assert_eq!(neighbor(2, -1), 1);
        for index in 0..3 {
            assert_eq!(neighbor(neighbor(index, 1), -1), index);
        }
    }

    #[test]
    fn a_theme_change_alone_is_visible_to_the_draft_comparison() {
        // `sync_apply_enabled` enables Apply by comparing the whole draft, so a
        // theme-only edit must make two otherwise identical drafts differ.
        use noisetoggle_config::AppSettings;
        use noisetoggle_core::settings_draft::SettingsDraft;

        let applied = SettingsDraft::new(&AppSettings::default());
        assert_eq!(applied.wave_link.hud_theme, HudTheme::Classic);
        let mut edited = applied.clone();
        edited.wave_link.hud_theme = HudTheme::Modern;
        assert_ne!(applied, edited);
    }

    #[test]
    fn switch_rows_are_grouped_under_three_headings() {
        assert_eq!(SWITCH_ROWS.len(), 5);
        assert_eq!(GROUP_HEADERS.len(), 3);
        for row in SWITCH_ROWS {
            assert!(row.y >= CARDS[0].y && row.y + 40 <= CARDS[0].y + CARDS[0].h);
        }
        for (_, y) in GROUP_HEADERS {
            assert!(*y >= CARDS[0].y && *y + 18 < CARDS[0].y + CARDS[0].h);
        }
        assert!(GROUP_HEADERS[0].1 < SWITCH_ROWS[0].y);
        assert!(GROUP_HEADERS[1].1 < SWITCH_ROWS[2].y);
        assert!(GROUP_HEADERS[2].1 < SWITCH_ROWS[4].y);
        // At least 12 px of breathing room before each new section heading.
        assert!(GROUP_HEADERS[1].1 - (SWITCH_ROWS[1].y + 40) >= 12);
        assert!(GROUP_HEADERS[2].1 - (SWITCH_ROWS[3].y + 40) >= 12);
    }

    #[test]
    fn number_fields_are_four_on_one_line_and_one_below() {
        assert_eq!(NUMBER_FIELDS.len(), 5);
        assert_eq!(NUMBER_SETTINGS.len(), NUMBER_FIELDS.len());
        assert!(
            NUMBER_FIELDS[..4]
                .iter()
                .all(|field| field.y == NUMBER_FIELDS[0].y)
        );
        assert!(NUMBER_FIELDS[4].y > NUMBER_FIELDS[0].y);
        for field in NUMBER_FIELDS {
            assert!(field.x >= CARDS[1].x + 20);
            assert!(field.x + field.w <= CARDS[1].x + CARDS[1].w - 20);
            assert!(field.y >= CARDS[1].y);
            assert!(field.y + field.h <= CARDS[1].y + CARDS[1].h);
        }
    }

    #[test]
    fn hud_monitor_range_tracks_the_actual_display_count() {
        assert_eq!(HUD_MONITOR.value_range(3), (1, 3));
        assert_eq!(HUD_MONITOR.value_range(0), (1, 1));
        assert_eq!(VOLUME_STEP.value_range(3), (1, 25));
    }
}
