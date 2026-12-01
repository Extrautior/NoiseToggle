//! Non-critical window preferences for the Settings window.
//!
//! These values are deliberately separate from `settings.json`: the settings
//! file is the application's behaviour contract, while this small JSON only
//! remembers where the settings window sat and which page was open. A missing,
//! unreadable or corrupt file is never an error; callers fall back to defaults.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Environment override used by tests so they never touch the user profile.
pub const UI_STATE_PATH_ENV: &str = "NOISETOGGLE_UI_STATE_PATH";

/// Last Settings-window placement and page. `width`/`height` are physical
/// window pixels and `left`/`top` are screen coordinates at save time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsWindowState {
    #[serde(default)]
    pub left: i32,
    #[serde(default)]
    pub top: i32,
    #[serde(default)]
    pub width: i32,
    #[serde(default)]
    pub height: i32,
    #[serde(default)]
    pub last_page: usize,
}

impl SettingsWindowState {
    /// A rect is only usable when both dimensions are positive.
    pub fn has_rect(&self) -> bool {
        self.width > 0 && self.height > 0
    }

    /// Reads the file, returning defaults for any I/O or parse failure.
    pub fn load(path: &Path) -> Self {
        let Ok(bytes) = fs::read(path) else {
            return Self::default();
        };
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    /// Best-effort write. Callers ignore the result: window preferences must
    /// never block closing the dialog.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        fs::write(path, bytes)
    }
}

/// `%APPDATA%\NoiseToggle\ui_state.json`, or the test override.
///
/// Returns `None` when the environment does not describe a profile; the caller
/// then simply does not remember anything.
pub fn default_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(UI_STATE_PATH_ENV) {
        return Some(PathBuf::from(path));
    }
    std::env::var_os("APPDATA").map(|base| {
        PathBuf::from(base)
            .join("NoiseToggle")
            .join("ui_state.json")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "noisetoggle-ui-state-{label}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_file_is_the_default_state() {
        let dir = temp_dir("missing");
        let state = SettingsWindowState::load(&dir.join("absent.json"));
        assert_eq!(state, SettingsWindowState::default());
        assert!(!state.has_rect());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn corrupt_file_is_the_default_state() {
        let dir = temp_dir("corrupt");
        let path = dir.join("ui_state.json");
        fs::write(&path, b"{ this is not json").unwrap();
        assert_eq!(
            SettingsWindowState::load(&path),
            SettingsWindowState::default()
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn round_trips_placement_and_page() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("nested").join("ui_state.json");
        let state = SettingsWindowState {
            left: -120,
            top: 40,
            width: 980,
            height: 760,
            last_page: 3,
        };
        state.save(&path).unwrap();
        assert_eq!(SettingsWindowState::load(&path), state);
        assert!(state.has_rect());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn partial_json_fills_defaults() {
        let dir = temp_dir("partial");
        let path = dir.join("ui_state.json");
        fs::write(&path, br#"{ "left": 10, "top": 20, "last_page": 2 }"#).unwrap();
        let state = SettingsWindowState::load(&path);
        assert_eq!((state.left, state.top, state.last_page), (10, 20, 2));
        assert_eq!((state.width, state.height), (0, 0));
        let _ = fs::remove_dir_all(dir);
    }
}
