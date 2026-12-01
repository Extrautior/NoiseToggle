//! NoiseToggle automatic-update integration.
//!
//! Thin host around `app_update::UpdateController`:
//!
//! * identity/keys: app id `noisetoggle`, `Extrautior/NoiseToggle`, the
//!   `NoiseToggle-{version}-x64-Update.exe` asset and the embedded Ed25519 key;
//! * state: `%LOCALAPPDATA%\NoiseToggle\Updates` (downloads, update-state.json,
//!   install.lock) and `preferences.json` inside it — never `settings.json`;
//! * schedule: 60 s after start when the last success is older than 20 h, then
//!   every 24 h (`Schedule::for_noisetoggle`);
//! * `on_change` only posts `WM_APP_UPDATE` to the hidden message window, so the
//!   worker thread never touches the UI and nothing polls while idle.
//!
//! The host decides when it is safe to install (see `desktop`); this module
//! only exposes the verified package and launches the installer with
//! `--update --silent --wait-pid <pid> --relaunch`.

#![cfg(windows)]

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use app_update::{
    InstallMode, Preferences, ReleaseInfo, Schedule, UpdateController, UpdateStatus, UpdaterConfig,
};
use noisetoggle_presentation::settings_updates::{
    UpdateActions, UpdateInstallMode, UpdatePageState, UpdatePreferences, UpdatesStatus,
};
use semver::Version;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::update_key::UPDATE_PUBLIC_KEY_B64;

pub const APP_ID: &str = "noisetoggle";
pub const APP_NAME: &str = "NoiseToggle";
pub const OWNER: &str = "Extrautior";
pub const REPO: &str = "NoiseToggle";
pub const STATE_SUBDIR: &str = "Updates";
pub const PREFERENCES_FILE_NAME: &str = "preferences.json";

/// The updater worker posts this after every status change.
pub const WM_APP_UPDATE: u32 = WM_APP + 54;
/// The Updates page posts this to ask the host to install at a safe moment.
pub const WM_APP_UPDATE_INSTALL: u32 = WM_APP + 55;

/// The single `update-installer` asset name for a release version.
pub fn update_asset(version: &Version) -> String {
    format!("NoiseToggle-{version}-x64-Update.exe")
}

/// `%LOCALAPPDATA%\NoiseToggle\Updates`.
pub fn state_dir(local_app_data: &Path) -> PathBuf {
    local_app_data.join("NoiseToggle").join(STATE_SUBDIR)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn hwnd_of(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

fn post(hwnd: isize, message: u32) {
    unsafe {
        let _ = PostMessageW(Some(hwnd_of(hwnd)), message, WPARAM(0), LPARAM(0));
    }
}

fn from_app(preferences: Preferences) -> UpdatePreferences {
    UpdatePreferences {
        auto_check: preferences.auto_check,
        auto_download: preferences.auto_download,
        install_mode: match preferences.install_mode {
            InstallMode::Automatic => UpdateInstallMode::Automatic,
            InstallMode::Ask => UpdateInstallMode::Ask,
        },
    }
}

fn to_app(preferences: UpdatePreferences) -> Preferences {
    Preferences {
        auto_check: preferences.auto_check,
        auto_download: preferences.auto_download,
        install_mode: match preferences.install_mode {
            UpdateInstallMode::Automatic => InstallMode::Automatic,
            UpdateInstallMode::Ask => InstallMode::Ask,
        },
    }
}

pub struct Updates {
    controller: Option<UpdateController>,
    config: UpdaterConfig,
    preferences: Mutex<Preferences>,
    preferences_path: PathBuf,
    hwnd: isize,
    /// Release currently offered to the page, kept across `Downloading`.
    last_release: Mutex<Option<ReleaseInfo>>,
    /// The version the user was already notified about (ask mode).
    last_notified: Mutex<Option<String>>,
    /// A launch failure to surface in the page status (never a popup).
    install_error: Mutex<Option<String>>,
    install_requested: AtomicBool,
}

impl Updates {
    /// Starts the background controller. A thread-spawn failure leaves the
    /// updater inert and reports an error in the Updates page instead of
    /// stopping NoiseToggle from starting.
    pub fn start(local_app_data: &Path, hwnd: isize) -> Self {
        let state_dir = state_dir(local_app_data);
        let _ = std::fs::create_dir_all(&state_dir);
        let preferences_path = state_dir.join(PREFERENCES_FILE_NAME);
        let preferences = load_preferences(&preferences_path);
        let config = UpdaterConfig {
            app_id: APP_ID,
            app_name: APP_NAME,
            owner: OWNER,
            repo: REPO,
            current_version: Version::parse(env!("CARGO_PKG_VERSION"))
                .expect("the workspace version is a valid semver"),
            public_key_b64: UPDATE_PUBLIC_KEY_B64,
            update_asset,
            state_dir,
        };
        let on_change: app_update::ChangeCallback = Arc::new(move || post(hwnd, WM_APP_UPDATE));
        let controller = UpdateController::start(
            config.clone(),
            preferences,
            Schedule::for_noisetoggle(),
            Some(on_change),
        )
        .ok();
        let install_error = if controller.is_none() {
            Some("The update worker could not start.".to_owned())
        } else {
            None
        };
        Self {
            controller,
            config,
            preferences: Mutex::new(preferences),
            preferences_path,
            hwnd,
            last_release: Mutex::new(None),
            last_notified: Mutex::new(None),
            install_error: Mutex::new(install_error),
            install_requested: AtomicBool::new(false),
        }
    }

    /// Safe snapshot for the UI thread.
    pub fn status(&self) -> UpdatesStatus {
        let preferences = from_app(*lock(&self.preferences));
        let installed_version = env!("CARGO_PKG_VERSION").to_owned();
        if let Some(message) = lock(&self.install_error).clone() {
            return UpdatesStatus {
                installed_version,
                latest_version: lock(&self.last_release)
                    .as_ref()
                    .map(|info| info.version.to_string()),
                state: UpdatePageState::Error {
                    message,
                    retry_at: None,
                },
                preferences,
            };
        }
        let Some(controller) = &self.controller else {
            return UpdatesStatus {
                installed_version,
                latest_version: None,
                state: UpdatePageState::Error {
                    message: "The update worker is not running.".to_owned(),
                    retry_at: None,
                },
                preferences,
            };
        };

        let raw = controller.status();
        let mut last = lock(&self.last_release);
        let state = match raw {
            UpdateStatus::Idle => UpdatePageState::Idle,
            UpdateStatus::Checking => UpdatePageState::Checking,
            UpdateStatus::UpToDate { checked_at } => {
                *last = None;
                UpdatePageState::UpToDate { checked_at }
            }
            UpdateStatus::Available(info) => {
                *last = Some(info.clone());
                UpdatePageState::Available {
                    version: info.version.to_string(),
                    notes: info.notes.clone(),
                    html_url: info.html_url.clone(),
                }
            }
            UpdateStatus::Downloading { received, total } => {
                UpdatePageState::Downloading { received, total }
            }
            UpdateStatus::Ready(info, _) => {
                *last = Some(info.clone());
                UpdatePageState::Ready {
                    version: info.version.to_string(),
                    notes: info.notes.clone(),
                    html_url: info.html_url.clone(),
                }
            }
            UpdateStatus::Installing => UpdatePageState::Installing,
            UpdateStatus::Error { message, retry_at } => {
                UpdatePageState::Error { message, retry_at }
            }
            UpdateStatus::Disabled => {
                *last = None;
                UpdatePageState::Disabled
            }
        };
        UpdatesStatus {
            installed_version,
            latest_version: last.as_ref().map(|info| info.version.to_string()),
            state,
            preferences,
        }
    }

    pub fn preferences(&self) -> Preferences {
        *lock(&self.preferences)
    }

    /// The verified package, when the controller reports `Ready`.
    pub fn ready(&self) -> Option<(ReleaseInfo, PathBuf)> {
        match self.controller.as_ref()?.status() {
            UpdateStatus::Ready(info, path) => Some((info, path)),
            _ => None,
        }
    }

    /// True when the user explicitly asked to install (tray or Updates page).
    pub fn install_requested(&self) -> bool {
        self.install_requested.load(Ordering::Acquire)
    }

    pub fn clear_install_request(&self) {
        self.install_requested.store(false, Ordering::Release);
    }

    /// Announces a version at most once per process lifetime.
    pub fn should_notify(&self, version: &str) -> bool {
        let mut notified = lock(&self.last_notified);
        if notified.as_deref() == Some(version) {
            return false;
        }
        *notified = Some(version.to_owned());
        true
    }

    /// Re-verifies and launches the staged installer, then the caller exits
    /// through its normal clean shutdown path so Wave Link/Broadcast/hotkey
    /// state is released exactly like Exit.
    pub fn launch_installer(&self, info: &ReleaseInfo, package: &Path) -> Result<(), String> {
        app_update::launch_installer(
            &self.config,
            package,
            info,
            &["--relaunch"],
            std::process::id(),
        )
        .map_err(|error| error.to_string())
    }

    /// Stores a launch failure for the page status and wakes the UI.
    pub fn set_install_error(&self, message: String) {
        *lock(&self.install_error) = Some(message);
        post(self.hwnd, WM_APP_UPDATE);
    }

    /// True when a launch failure is waiting to be shown (and automatic
    /// installs must not retry it in a loop).
    pub fn has_install_error(&self) -> bool {
        lock(&self.install_error).is_some()
    }

    fn clear_install_error(&self) {
        *lock(&self.install_error) = None;
    }

    fn persist(&self) {
        let preferences = *lock(&self.preferences);
        save_preferences(&self.preferences_path, preferences);
    }
}

impl UpdateActions for Updates {
    fn status(&self) -> UpdatesStatus {
        Updates::status(self)
    }

    fn check_now(&self) {
        self.clear_install_error();
        if let Some(controller) = &self.controller {
            controller.check_now();
        }
    }

    fn download_now(&self) {
        self.clear_install_error();
        if let Some(controller) = &self.controller {
            controller.download_now();
        }
    }

    fn install_now(&self) {
        // An explicit user request is also the retry path after a failure.
        self.clear_install_error();
        self.install_requested.store(true, Ordering::Release);
        post(self.hwnd, WM_APP_UPDATE_INSTALL);
    }

    fn set_preferences(&self, preferences: UpdatePreferences) {
        let mapped = to_app(preferences);
        *lock(&self.preferences) = mapped;
        self.clear_install_error();
        if let Some(controller) = &self.controller {
            controller.set_preferences(mapped);
        }
        self.persist();
    }
}

fn load_preferences(path: &Path) -> Preferences {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Writes the preferences atomically; a failure only loses the change.
fn save_preferences(path: &Path, preferences: Preferences) {
    let Some(parent) = path.parent() else {
        return;
    };
    let _ = std::fs::create_dir_all(parent);
    let Ok(json) = serde_json::to_vec_pretty(&preferences) else {
        return;
    };
    let temporary = path.with_extension("json.tmp");
    if std::fs::write(&temporary, json).is_ok() {
        let _ = std::fs::rename(&temporary, path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_name_matches_the_release_contract() {
        let version = Version::parse("1.2.3").unwrap();
        assert_eq!(update_asset(&version), "NoiseToggle-1.2.3-x64-Update.exe");
    }

    #[test]
    fn state_and_preferences_live_under_local_app_data() {
        let local = Path::new(r"C:\Users\fixture\AppData\Local");
        let dir = state_dir(local);
        assert_eq!(
            dir,
            Path::new(r"C:\Users\fixture\AppData\Local\NoiseToggle\Updates")
        );
        assert_eq!(
            dir.join(PREFERENCES_FILE_NAME),
            Path::new(r"C:\Users\fixture\AppData\Local\NoiseToggle\Updates\preferences.json")
        );
        assert_ne!(dir.file_name(), Some(std::ffi::OsStr::new("settings.json")));
    }

    #[test]
    fn preference_mapping_round_trips() {
        let host = UpdatePreferences {
            auto_check: false,
            auto_download: false,
            install_mode: UpdateInstallMode::Ask,
        };
        let app = to_app(host);
        assert!(!app.auto_check);
        assert!(!app.auto_download);
        assert_eq!(app.install_mode, InstallMode::Ask);
        assert_eq!(from_app(app), host);
    }

    #[test]
    fn preferences_are_saved_and_loaded_atomically() {
        let dir = std::env::temp_dir().join(format!(
            "noisetoggle-w4a-preferences-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(PREFERENCES_FILE_NAME);
        let preferences = Preferences {
            auto_check: false,
            auto_download: true,
            install_mode: InstallMode::Ask,
        };
        save_preferences(&path, preferences);
        let loaded = load_preferences(&path);
        assert_eq!(loaded, preferences);
        assert!(!path.with_extension("json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_or_broken_preferences_fall_back_to_defaults() {
        let dir = std::env::temp_dir().join(format!(
            "noisetoggle-w4a-preferences-broken-{}",
            std::process::id()
        ));
        let path = dir.join(PREFERENCES_FILE_NAME);
        assert_eq!(load_preferences(&path), Preferences::default());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, b"{ not json").unwrap();
        assert_eq!(load_preferences(&path), Preferences::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notification_is_once_per_version() {
        let updates = inert_updates();
        assert!(updates.should_notify("1.1.0"));
        assert!(!updates.should_notify("1.1.0"));
        assert!(updates.should_notify("1.2.0"));
    }

    #[test]
    fn an_inert_updater_reports_an_error_instead_of_panicking() {
        let updates = inert_updates();
        let status = Updates::status(&updates);
        assert!(matches!(status.state, UpdatePageState::Error { .. }));
        assert_eq!(status.installed_version, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn explicit_install_request_is_consumed_by_the_host() {
        let updates = inert_updates();
        assert!(!updates.install_requested());
        updates.install_requested.store(true, Ordering::Release);
        assert!(updates.install_requested());
        updates.clear_install_request();
        assert!(!updates.install_requested());
    }

    #[test]
    fn start_creates_state_and_persists_preferences() {
        let local = std::env::temp_dir().join(format!(
            "noisetoggle-w4a-updater-start-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&local);
        let updates = Updates::start(&local, 0);
        let status = Updates::status(&updates);
        assert_eq!(status.installed_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(status.preferences, UpdatePreferences::default());
        assert!(
            !matches!(status.state, UpdatePageState::Error { .. }),
            "the update worker must start: {status:?}"
        );
        let state_dir = local.join("NoiseToggle").join(STATE_SUBDIR);
        assert!(state_dir.is_dir());

        let changed = UpdatePreferences {
            auto_check: false,
            auto_download: false,
            install_mode: UpdateInstallMode::Ask,
        };
        UpdateActions::set_preferences(&updates, changed);
        assert_eq!(updates.status().preferences, changed);
        assert!(state_dir.join(PREFERENCES_FILE_NAME).is_file());
        assert_eq!(
            load_preferences(&state_dir.join(PREFERENCES_FILE_NAME)),
            to_app(changed)
        );
        drop(updates);
        let _ = std::fs::remove_dir_all(&local);
    }

    fn inert_updates() -> Updates {
        let config = UpdaterConfig {
            app_id: APP_ID,
            app_name: APP_NAME,
            owner: OWNER,
            repo: REPO,
            current_version: Version::new(1, 0, 0),
            public_key_b64: UPDATE_PUBLIC_KEY_B64,
            update_asset,
            state_dir: PathBuf::new(),
        };
        Updates {
            controller: None,
            config,
            preferences: Mutex::new(Preferences::default()),
            preferences_path: PathBuf::new(),
            hwnd: 0,
            last_release: Mutex::new(None),
            last_notified: Mutex::new(None),
            install_error: Mutex::new(None),
            install_requested: AtomicBool::new(false),
        }
    }
}
