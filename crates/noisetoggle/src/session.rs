use std::io;
use std::path::{Path, PathBuf};

use noisetoggle_config::{AppLog, AppSettings, SettingsStore};
use noisetoggle_integrations::discord_install::DiscordInstaller;
use noisetoggle_platform::{
    known_folders::{KnownFolder, locate, profile_root},
    startup,
};

pub struct Session {
    pub settings: AppSettings,
    pub store: SettingsStore,
    pub log: AppLog,
    pub roaming: PathBuf,
    pub local: PathBuf,
}

impl Session {
    pub fn open() -> io::Result<Self> {
        // `NOISETOGGLE_PROFILE_DIR` isolates a test/measurement run: NoiseToggle's
        // own data folder becomes `<dir>\Roaming` and nothing is written to the
        // real profile or the Windows startup registration. `local` stays the
        // real LocalAppData: it is only read (Wave Link port discovery from
        // Elgato's logs, Clip Studio preferences), and redirecting it made an
        // isolated run probe the wrong Wave Link port.
        // Unset, this is the unchanged production path.
        let profile = profile_root();
        let local = locate(KnownFolder::LocalAppData)?;
        let roaming = match &profile {
            Some(root) => root.join("Roaming"),
            None => locate(KnownFolder::RoamingAppData)?,
        };
        let data_dir = roaming.join("NoiseToggle");
        std::fs::create_dir_all(&data_dir)?;

        let store = SettingsStore::new(data_dir.join("settings.json"));
        let log = AppLog::new(data_dir.join("NoiseToggle.log"));

        let mut settings = store.load()?;
        if profile.is_some() {
            // Skip reading and rewriting HKCU\...\Run; keep the isolated
            // settings file's own StartWithWindows value.
            isolate_settings_window_state(&data_dir);
        } else {
            let enabled = startup::is_enabled()?;
            settings.start_with_windows = enabled;
            if enabled {
                startup::set_enabled(true)?;
            }
        }
        store.save(&mut settings)?;

        Ok(Self {
            settings,
            store,
            log,
            roaming,
            local,
        })
    }

    pub fn repair_discord_bridge_on_start(&self) {
        // An isolated run must not touch the user's Discord/Vencord install.
        if profile_root().is_some() {
            return;
        }
        let installer = DiscordInstaller::new(self.roaming.clone());
        if installer.has_install_target() {
            let _ = installer.install();
        }
    }
}

/// Keep the Settings window's non-critical placement file inside the isolated
/// profile instead of `%APPDATA%\NoiseToggle\ui_state.json`.
fn isolate_settings_window_state(data_dir: &Path) {
    if std::env::var_os(noisetoggle_config::ui_state::UI_STATE_PATH_ENV).is_some() {
        return;
    }
    // SAFETY: called during startup before any application thread reads the
    // environment; the Settings window is the only later reader.
    unsafe {
        std::env::set_var(
            noisetoggle_config::ui_state::UI_STATE_PATH_ENV,
            data_dir.join("ui_state.json"),
        );
    }
}
