//! Detached, editable draft of the settings dialog state.
//!
//! Port of the state and rule manipulation logic of the upstream C# `SettingsForm`.
//! The dialog edits a copy of `AppSettings`; `SettingsDraft::apply` reproduces the
//! original Save mapping one-for-one. No I/O, GUI or persistence happens here.

use noisetoggle_config::{
    AppSettings, GameRule, WaveLinkSettings, normalize_process_name, ordinal_ignore_case_cmp,
    ordinal_ignore_case_eq,
};

/// Action combo-box labels in selection order; index 0 is the default action.
pub const RULE_ACTION_LABELS: [&str; 4] = [
    "Broadcast off, Krisp on",
    "Broadcast on, Krisp off",
    "Broadcast off, Krisp off",
    "Broadcast on, Krisp on",
];

/// Editable snapshot of every user-changeable settings value.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsDraft {
    /// Display text of the captured hotkey.
    pub hotkey: String,
    pub start_with_windows: bool,
    /// Route NVIDIA Broadcast noise removal through Corsair iCUE.
    pub use_icue_broadcast: bool,
    pub auto_switch_for_games: bool,
    /// Rules exactly as shown in the list box (sorted by process name).
    pub rules: Vec<GameRule>,
    /// Full clone so hidden Wave Link values survive a round trip.
    pub wave_link: WaveLinkSettings,
    /// Text of the process name box.
    pub process_name: String,
    /// Selected index of the action box into [`RULE_ACTION_LABELS`].
    pub action_index: usize,
}

impl SettingsDraft {
    pub fn new(settings: &AppSettings) -> Self {
        Self {
            hotkey: settings.hotkey.clone().unwrap_or_default(),
            start_with_windows: settings.start_with_windows,
            use_icue_broadcast: settings.use_icue_broadcast,
            auto_switch_for_games: settings.auto_switch_for_games,
            rules: settings.game_rules.clone(),
            wave_link: settings.wave_link.clone(),
            process_name: String::new(),
            action_index: 0,
        }
    }

    /// Original Save-button mapping.
    pub fn apply(&self, settings: &mut AppSettings, display_count: i32) {
        settings.hotkey = Some(self.hotkey.clone());
        settings.start_with_windows = self.start_with_windows;
        settings.use_icue_broadcast = self.use_icue_broadcast;
        settings.auto_switch_for_games = self.auto_switch_for_games;
        settings.game_rules = self.rules.clone();
        let wave_link = &mut settings.wave_link;
        wave_link.enabled = self.wave_link.enabled;
        wave_link.capture_wheel = self.wave_link.capture_wheel;
        wave_link.select_foreground_on_press = self.wave_link.select_foreground_on_press;
        wave_link.only_active_channels = self.wave_link.only_active_channels;
        wave_link.show_hud = self.wave_link.show_hud;
        wave_link.step_percent = self.wave_link.step_percent;
        wave_link.hud_monitor = self.wave_link.hud_monitor.clamp(1, display_count.max(1));
        wave_link.hud_opacity = (self.wave_link.hud_opacity * 100.0).round_ties_even() / 100.0;
        wave_link.hud_auto_hide_milliseconds = self.wave_link.hud_auto_hide_milliseconds;
        wave_link.active_hold_milliseconds = self.wave_link.active_hold_milliseconds;
        wave_link.hud_theme = self.wave_link.hud_theme;
    }

    /// Adds the rule typed into the process box, if the box is not blank.
    pub fn add_from_fields(&mut self) -> bool {
        if self.process_name.trim().is_empty() {
            return false;
        }
        let rule = Self::rule_from_action(&self.process_name, self.action_index);
        self.add_or_update(rule);
        true
    }

    /// Replaces any rule with the same process name, then re-sorts the list.
    pub fn add_or_update(&mut self, rule: GameRule) {
        self.rules
            .retain(|existing| !ordinal_ignore_case_eq(&existing.process_name, &rule.process_name));
        self.rules.push(rule.clone());
        self.rules.sort_by(|left, right| {
            ordinal_ignore_case_cmp(&left.process_name, &right.process_name)
        });
        self.process_name = rule.process_name;
    }

    /// Removes every rule matching `process_name` case-insensitively.
    pub fn remove(&mut self, process_name: &str) -> bool {
        let before = self.rules.len();
        self.rules
            .retain(|rule| !ordinal_ignore_case_eq(&rule.process_name, process_name));
        self.rules.len() != before
    }

    /// Mirrors `RuleListOnSelectedIndexChanged`: loads the rule back into the editors.
    pub fn select_rule(&mut self, rule: &GameRule) {
        self.process_name = rule.process_name.clone();
        self.action_index = Self::rule_action_index(rule);
    }

    /// Builds a rule for the given process name and action index.
    pub fn rule_from_action(process_name: &str, action_index: usize) -> GameRule {
        let process_name = normalize_process_name(process_name);
        let (broadcast, krisp) = match action_index {
            1 => (true, false),
            2 => (false, false),
            3 => (true, true),
            _ => (false, true),
        };
        GameRule {
            process_name,
            broadcast_noise_removal_enabled: broadcast,
            krisp_enabled: krisp,
        }
    }

    /// Inverse of [`Self::rule_from_action`]; unknown flag pairs fall back to index 0.
    pub fn rule_action_index(rule: &GameRule) -> usize {
        match (rule.broadcast_noise_removal_enabled, rule.krisp_enabled) {
            (true, false) => 1,
            (false, false) => 2,
            (true, true) => 3,
            _ => 0,
        }
    }

    pub fn action_label(&self) -> &'static str {
        RULE_ACTION_LABELS[self.action_index.min(RULE_ACTION_LABELS.len() - 1)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use noisetoggle_config::ToggleMode;

    #[allow(clippy::field_reassign_with_default)]
    fn base_settings() -> AppSettings {
        let mut settings = AppSettings::default();
        settings.hotkey = Some("Ctrl+Alt+K".to_owned());
        settings.bridge_token = "preserved-token".to_owned();
        settings.bridge_port = 28_473;
        settings.broadcast_bridge_port = 28_474;
        settings.use_icue_broadcast = false;
        settings.last_mode = ToggleMode::KRISP;
        settings.start_with_windows = false;
        settings.game_processes = vec!["legacy.exe".to_owned()];
        settings.game_rules = vec![GameRule {
            process_name: "old.exe".to_owned(),
            broadcast_noise_removal_enabled: false,
            krisp_enabled: true,
        }];
        settings.wave_link.host = "custom-host".to_owned();
        settings.wave_link.port = 9001;
        settings.wave_link.mix = "Game Mix".to_owned();
        settings.wave_link.channels = vec!["Mic".to_owned(), "Game".to_owned()];
        settings.wave_link.activity_threshold = 0.01;
        settings
    }

    #[test]
    fn apply_writes_only_draft_fields_and_preserves_the_rest() {
        let original = base_settings();
        let mut draft = SettingsDraft::new(&original);
        draft.hotkey = "Ctrl+Shift+F9".to_owned();
        draft.start_with_windows = true;
        draft.use_icue_broadcast = true;
        draft.auto_switch_for_games = true;
        draft.rules = vec![GameRule {
            process_name: "new.exe".to_owned(),
            broadcast_noise_removal_enabled: true,
            krisp_enabled: false,
        }];
        draft.wave_link.enabled = false;
        draft.wave_link.step_percent = 9;
        draft.wave_link.hud_monitor = 1;
        draft.wave_link.hud_opacity = 0.7;
        draft.wave_link.hud_auto_hide_milliseconds = 900;
        draft.wave_link.active_hold_milliseconds = 500;

        let mut applied = original.clone();
        draft.apply(&mut applied, 4);

        assert_eq!(applied.hotkey.as_deref(), Some("Ctrl+Shift+F9"));
        assert!(applied.start_with_windows);
        assert!(applied.use_icue_broadcast);
        assert!(applied.auto_switch_for_games);
        assert_eq!(applied.game_rules, draft.rules);
        assert!(!applied.wave_link.enabled);
        assert_eq!(applied.wave_link.step_percent, 9);
        assert_eq!(applied.wave_link.hud_monitor, 1);
        assert_eq!(applied.wave_link.hud_auto_hide_milliseconds, 900);
        assert_eq!(applied.wave_link.active_hold_milliseconds, 500);

        // Fields the dialog does not own must survive an Apply unchanged.
        assert_eq!(applied.bridge_token, original.bridge_token);
        assert_eq!(applied.bridge_port, original.bridge_port);
        assert_eq!(
            applied.broadcast_bridge_port,
            original.broadcast_bridge_port
        );
        assert_eq!(applied.last_mode, original.last_mode);
        assert_eq!(applied.game_processes, original.game_processes);
        assert_eq!(applied.wave_link.host, original.wave_link.host);
        assert_eq!(applied.wave_link.port, original.wave_link.port);
        assert_eq!(applied.wave_link.mix, original.wave_link.mix);
        assert_eq!(applied.wave_link.channels, original.wave_link.channels);
        assert_eq!(
            applied.wave_link.activity_threshold,
            original.wave_link.activity_threshold
        );
    }

    #[test]
    fn applying_an_unchanged_draft_is_a_no_op() {
        let original = base_settings();
        let draft = SettingsDraft::new(&original);
        let mut applied = original.clone();
        draft.apply(&mut applied, 3);
        // SettingsDraft::new normalizes the hotkey option and copies the whole
        // Wave Link block, so the result must equal the original everywhere
        // except the round-tied opacity value.
        assert_eq!(applied, original);
    }

    #[test]
    fn apply_persists_the_selected_hud_theme() {
        use noisetoggle_config::HudTheme;
        let original = base_settings();
        for theme in HudTheme::ALL {
            let mut draft = SettingsDraft::new(&original);
            draft.wave_link.hud_theme = theme;
            let mut applied = original.clone();
            draft.apply(&mut applied, 3);
            assert_eq!(applied.wave_link.hud_theme, theme);
        }
    }

    #[test]
    fn hud_monitor_clamps_to_the_display_count_and_opacity_rounds() {
        let original = base_settings();
        let mut draft = SettingsDraft::new(&original);
        draft.wave_link.hud_monitor = 9;
        draft.wave_link.hud_opacity = 0.855;
        let mut applied = original.clone();
        draft.apply(&mut applied, 2);
        assert_eq!(applied.wave_link.hud_monitor, 2);
        assert_eq!(applied.wave_link.hud_opacity, 0.86);
    }

    #[test]
    fn icue_preference_round_trips_through_the_draft() {
        let mut settings = base_settings();
        settings.use_icue_broadcast = true;
        let draft = SettingsDraft::new(&settings);
        assert!(draft.use_icue_broadcast);

        let mut applied = settings.clone();
        applied.use_icue_broadcast = false;
        draft.apply(&mut applied, 1);
        assert!(applied.use_icue_broadcast);
    }
}
