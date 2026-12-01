//! Optional Clip Studio launcher hotkeys and their GUI handoff contract.
//!
//! Clip Studio owns this preferences file and its UI. NoiseToggle only reads it:
//!
//! `%LOCALAPPDATA%\NoiseToggle\ClipStudio\hotkey-preferences.json`
//!
//! ```json
//! {
//!   "open": "Ctrl+Alt+1",
//!   "latest": "Ctrl+Alt+2",
//!   "quickShare": "Ctrl+Alt+3",
//!   "quickShareConfirmation": true
//! }
//! ```
//!
//! Every hotkey is optional and an empty string disables it. Clip Studio should
//! write the file atomically, then set
//! `Local\NoiseToggle.ClipStudio.HotkeyPreferencesChanged`. NoiseToggle then
//! re-registers the shortcuts immediately. A quick-share shortcut always
//! launches the separate `--quick-share` flow, which owns explicit confirmation
//! and sharing.
//!
//! Game-rule state is published on `Local\NoiseToggle.ClipStudio.GameRuleActive`
//! as a manual-reset event. Clip Studio can read the current state with
//! `OpenEventW(SYNCHRONIZE, FALSE, name)` followed by a zero-timeout
//! `WaitForSingleObject`. For event-driven updates, block on the auto-reset
//! `Local\NoiseToggle.ClipStudio.GameRuleStateChanged` event and then read the
//! state event. Neither event carries audio, video, or credentials.

use std::path::{Path, PathBuf};
use std::process::Command;

use noisetoggle_platform::hotkey::{
    CLIP_STUDIO_LATEST_HOTKEY_ID, CLIP_STUDIO_OPEN_HOTKEY_ID, CLIP_STUDIO_QUICK_SHARE_HOTKEY_ID,
    ClipStudioHotkeyPreferences, GlobalHotkey, HotkeyDefinition,
};

use crate::clip_studio_discovery::{ClipStudioInstall, discover_installed};

pub use noisetoggle_platform::hotkey::{
    CLIP_STUDIO_GAME_RULE_ACTIVE_EVENT, CLIP_STUDIO_GAME_RULE_STATE_CHANGED_EVENT,
    ClipStudioGameRuleSignal as GameRuleActiveSignal,
};

pub const PREFERENCES_FILE_NAME: &str = "hotkey-preferences.json";
pub const CLIP_STUDIO_EXECUTABLE_NAME: &str = "NoiseToggleClipStudio.exe";

/// Returned by [`ClipStudioHotkeys::launch`] when discovery finds no install.
/// Hotkey callers turn this into a log line only (never a popup).
pub const NOT_INSTALLED_MESSAGE: &str = "NoiseToggle Clip Studio is not installed.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipStudioLaunch {
    Open,
    Latest,
    QuickShare,
}

impl ClipStudioLaunch {
    pub fn arguments(self) -> &'static [&'static str] {
        match self {
            Self::Open => &[],
            Self::Latest => &["--latest"],
            Self::QuickShare => &["--quick-share"],
        }
    }
}

pub fn preferences_path(local_app_data: &Path) -> PathBuf {
    local_app_data
        .join("NoiseToggle")
        .join("ClipStudio")
        .join(PREFERENCES_FILE_NAME)
}

/// Maps the existing audio worker's status output to the game-rule signal.
/// Other status messages leave the current state unchanged so a manual toggle
/// during an active rule cannot clear the signal.
pub fn game_rule_active_transition(status: &str) -> Option<bool> {
    if status.starts_with("Game: ") {
        Some(true)
    } else if status == "Restoring pre-game audio..." {
        Some(false)
    } else {
        None
    }
}

pub struct ClipStudioHotkeys {
    preferences_path: PathBuf,
    preferences: ClipStudioHotkeyPreferences,
}

impl ClipStudioHotkeys {
    pub fn new(local_app_data: &Path) -> Self {
        Self {
            preferences_path: preferences_path(local_app_data),
            preferences: ClipStudioHotkeyPreferences::default(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.preferences_path
    }

    pub fn preferences(&self) -> &ClipStudioHotkeyPreferences {
        &self.preferences
    }

    /// Reads and applies all configured Clip Studio shortcuts. A missing file
    /// means every optional shortcut is disabled. A malformed file leaves the
    /// currently registered shortcuts untouched.
    pub fn reload(&mut self, hotkeys: &mut GlobalHotkey) -> Result<(), String> {
        let json = match std::fs::read_to_string(&self.preferences_path) {
            Ok(json) => json,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => "{}".to_owned(),
            Err(error) => {
                return Err(format!(
                    "Could not read {}: {error}",
                    self.preferences_path.display()
                ));
            }
        };
        let preferences = ClipStudioHotkeyPreferences::from_json(&json)?;
        self.preferences = preferences;
        self.register(hotkeys)
    }

    /// Reapplies the already loaded preferences, for example after a legacy
    /// NoiseToggle hotkey changes and the shared shortcut surface is rebuilt.
    pub fn register(&self, hotkeys: &mut GlobalHotkey) -> Result<(), String> {
        let configured = [
            (
                CLIP_STUDIO_OPEN_HOTKEY_ID,
                "open",
                self.preferences.open.as_deref(),
            ),
            (
                CLIP_STUDIO_LATEST_HOTKEY_ID,
                "latest",
                self.preferences.latest.as_deref(),
            ),
            (
                CLIP_STUDIO_QUICK_SHARE_HOTKEY_ID,
                "quickShare",
                self.preferences.quick_share.as_deref(),
            ),
        ];

        for (id, _, _) in configured {
            hotkeys.unregister_id(id);
        }

        let mut errors = Vec::new();
        for (id, name, text) in configured {
            match HotkeyDefinition::parse_optional(text) {
                Ok(Some(definition)) => {
                    if let Err(error) = hotkeys.register_id(id, &definition) {
                        errors.push(format!("{name}: {error}"));
                    }
                }
                Ok(None) => {}
                Err(error) => errors.push(format!("{name}: {error}")),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    pub fn launch(&self, request: ClipStudioLaunch) -> Result<(), String> {
        let install = discover_installed().ok_or_else(|| NOT_INSTALLED_MESSAGE.to_owned())?;
        Self::launch_install(&install, request)
    }

    /// Launches a previously discovered installation. Replaces the old
    /// `current_exe().with_file_name(...)` guess with the contract discovery
    /// order (uninstall key, App Paths, legacy side-by-side layout).
    pub fn launch_install(
        install: &ClipStudioInstall,
        request: ClipStudioLaunch,
    ) -> Result<(), String> {
        Command::new(&install.executable)
            .args(request.arguments())
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("{}: {error}", install.executable.display()))
    }
}

pub use noisetoggle_platform::hotkey::CLIP_STUDIO_HOTKEYS_CHANGED_EVENT as CHANGE_EVENT_NAME;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_requests_use_the_clip_studio_contract_arguments() {
        assert!(ClipStudioLaunch::Open.arguments().is_empty());
        assert_eq!(ClipStudioLaunch::Latest.arguments(), ["--latest"]);
        assert_eq!(ClipStudioLaunch::QuickShare.arguments(), ["--quick-share"]);
    }

    #[test]
    fn preferences_file_is_separate_from_legacy_settings() {
        use std::ffi::OsStr;

        let path = preferences_path(Path::new(r"C:\Users\fixture\AppData\Local"));
        assert_eq!(
            path,
            Path::new(
                r"C:\Users\fixture\AppData\Local\NoiseToggle\ClipStudio\hotkey-preferences.json"
            )
        );
        assert_ne!(path.file_name(), Some(OsStr::new("settings.json")));
    }

    #[test]
    fn change_contract_is_explicitly_named() {
        assert_eq!(
            CHANGE_EVENT_NAME,
            r"Local\NoiseToggle.ClipStudio.HotkeyPreferencesChanged"
        );
    }

    #[test]
    fn game_rule_transition_uses_only_detection_statuses() {
        assert_eq!(game_rule_active_transition("Game: game.exe"), Some(true));
        assert_eq!(
            game_rule_active_transition("Restoring pre-game audio..."),
            Some(false)
        );
        assert_eq!(
            game_rule_active_transition("Switching to Broadcast..."),
            None
        );
        assert_eq!(
            game_rule_active_transition("Mode: BROADCAST (Ctrl+Alt+K)"),
            None
        );
    }

    #[test]
    fn game_rule_event_contract_is_explicit() {
        assert_eq!(
            CLIP_STUDIO_GAME_RULE_ACTIVE_EVENT,
            r"Local\NoiseToggle.ClipStudio.GameRuleActive"
        );
        assert_eq!(
            CLIP_STUDIO_GAME_RULE_STATE_CHANGED_EVENT,
            r"Local\NoiseToggle.ClipStudio.GameRuleStateChanged"
        );
    }
}
