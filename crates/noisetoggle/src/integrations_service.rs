//! The single host implementation of the shared Integrations contract.
//!
//! The tray submenu and the Settings Integrations page both call this service
//! (`noisetoggle_presentation::settings_integrations::IntegrationActions`), so
//! there is exactly one install/restore path:
//!
//! - Discord/Vencord bridge: [`DiscordInstaller::install`], unchanged.
//! - NVIDIA Broadcast bridge install/restore: the elevated self-relaunch in
//!   `maintenance_launch`; the elevated child runs `maintenance::run_with_progress`
//!   behind `maintenance_dialog`, which owns the progress UI.
//!
//! `status` is read-only and never modifies anything. It reads only file
//! existence plus (a) Vencord's `patcher.js` and (b) the ASAR index and the
//! `build/electron/main.js` entry of NVIDIA Broadcast's `app.asar` (streamed,
//! never the whole archive), so it stays cheap enough to call when a page opens.
//!
//! Maintenance actions are immediate and independent of the Settings
//! Apply/Cancel draft. Destructive actions are confirmed by the entry point;
//! [`IntegrationsService::run_confirmed`] provides the tray's native
//! confirmation so both entry points can share the same text.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, MessageBoxW,
};
use windows::core::{PCWSTR, w};

use noisetoggle_config::AppLog;
use noisetoggle_core::maintenance_action::BroadcastBridgeMaintenanceAction;
use noisetoggle_integrations::broadcast_backup::sanitize_version;
use noisetoggle_integrations::broadcast_stage::{archive_contains_bridge, existing_restore_backup};
use noisetoggle_integrations::discord_install::{DiscordInstaller, VencordBridgeState};
use noisetoggle_platform::file_version::product_version;
use noisetoggle_platform::known_folders::{KnownFolder, locate};
use noisetoggle_presentation::settings_integrations::{
    Detected, IntegrationAction, IntegrationActions, IntegrationStatus,
};

const BROADCAST_EXECUTABLE: &str = "NVIDIA Broadcast.exe";

const INSTALL_STARTED_TEXT: &str =
    "Native NVIDIA Broadcast bridge installer started. Accept the UAC prompt.";
const RESTORE_STARTED_TEXT: &str =
    "Native NVIDIA Broadcast restore started. Accept the UAC prompt.";
const NO_CHANGES_TEXT: &str = "No changes were made.";

/// `%ProgramFiles%\NVIDIA Corporation\NVIDIA Broadcast` and its files.
#[derive(Debug, Clone)]
struct BroadcastPaths {
    executable: PathBuf,
    resources: PathBuf,
    archive: PathBuf,
}

impl BroadcastPaths {
    fn under(program_files: &Path) -> Self {
        let directory = program_files
            .join("NVIDIA Corporation")
            .join("NVIDIA Broadcast");
        let resources = directory.join("resources");
        Self {
            executable: directory.join(BROADCAST_EXECUTABLE),
            archive: resources.join("app.asar"),
            resources,
        }
    }
}

struct BusyGuard<'a>(&'a AtomicBool);

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

pub struct IntegrationsService {
    roaming: PathBuf,
    broadcast: Option<BroadcastPaths>,
    log: AppLog,
    /// One action at a time: a second click returns a message instead of
    /// running the install/restore twice.
    busy: AtomicBool,
    /// An elevated Broadcast maintenance child is running. Shared with the
    /// watcher thread that clears it when the child exits.
    elevated: Arc<AtomicBool>,
}

impl IntegrationsService {
    pub fn new(roaming: PathBuf, log: AppLog) -> Self {
        Self {
            roaming,
            broadcast: locate(KnownFolder::ProgramFiles)
                .ok()
                .map(|program_files| BroadcastPaths::under(&program_files)),
            log,
            busy: AtomicBool::new(false),
            elevated: Arc::new(AtomicBool::new(false)),
        }
    }

    /// True after a successful elevated launch until that child exits (or, for
    /// an untrackable launch, remains true until the process exits).
    pub fn broadcast_maintenance_running(&self) -> bool {
        self.elevated.load(Ordering::SeqCst)
    }

    /// Read-only Discord/Vencord bridge detection.
    fn discord_status(&self) -> Detected {
        let installer = DiscordInstaller::new(self.roaming.clone());
        let better = installer.better_discord_bridge_installed();
        let better_target = installer.better_discord_target_exists();
        let vencord = installer.vencord_bridge_state();

        match (better, vencord) {
            (true, VencordBridgeState::Current) => {
                Detected::Present("BetterDiscord and Vencord bridge installed.".to_owned())
            }
            (true, VencordBridgeState::Unreadable) => Detected::Present(
                "BetterDiscord bridge installed. The Vencord patcher could not be read."
                    .to_owned(),
            ),
            (true, VencordBridgeState::NotPatched) => Detected::Attention(
                "BetterDiscord bridge installed, but Vencord is not patched with the NoiseToggle bridge."
                    .to_owned(),
            ),
            (true, VencordBridgeState::NoPatcher) => {
                Detected::Present("BetterDiscord bridge installed.".to_owned())
            }
            (false, VencordBridgeState::Current) => {
                Detected::Present("Vencord bridge installed.".to_owned())
            }
            (false, VencordBridgeState::Unreadable) => Detected::Unknown,
            (false, VencordBridgeState::NotPatched) => Detected::Attention(
                if better_target {
                    "BetterDiscord and Vencord were found, but neither NoiseToggle bridge is installed."
                } else {
                    "Vencord was found, but the NoiseToggle bridge is not installed."
                }
                .to_owned(),
            ),
            (false, VencordBridgeState::NoPatcher) => {
                if better_target {
                    Detected::Attention(
                        "BetterDiscord was found, but its NoiseToggle plugin is not installed."
                            .to_owned(),
                    )
                } else {
                    Detected::NotFound(
                        "No Vencord or BetterDiscord install was found.".to_owned(),
                    )
                }
            }
        }
    }

    /// Installed NVIDIA Broadcast version, sanitized for the backup name.
    fn broadcast_version(&self, paths: &BroadcastPaths) -> Option<String> {
        if !paths.executable.is_file() {
            return None;
        }
        let version = product_version(&paths.executable).ok()?;
        let version = sanitize_version(version.trim());
        (!version.is_empty()).then_some(version)
    }

    /// Read-only Broadcast bridge detection. The ASAR scan streams only the
    /// `main.js` entry; it never writes and never loads the whole archive.
    fn broadcast_status(&self) -> Detected {
        let Some(paths) = &self.broadcast else {
            return Detected::Unknown;
        };
        if !paths.archive.is_file() || !paths.executable.is_file() {
            return Detected::NotFound("NVIDIA Broadcast is not installed.".to_owned());
        }

        let patched = match archive_contains_bridge(&paths.archive) {
            Ok(patched) => patched,
            // A damaged or unreadable archive cannot be classified reliably.
            Err(_) => return Detected::Unknown,
        };
        let version = self.broadcast_version(paths);

        match (patched, version) {
            (true, Some(version)) => {
                let backup = existing_restore_backup(&paths.resources, &version).is_some();
                if backup {
                    Detected::Present(format!(
                        "NoiseToggle bridge installed for NVIDIA Broadcast {version}."
                    ))
                } else {
                    Detected::Attention(format!(
                        "NVIDIA Broadcast {version} has the NoiseToggle bridge, but its clean backup is missing. Reinstall NVIDIA Broadcast before restoring or updating."
                    ))
                }
            }
            (true, None) => Detected::Attention(
                "NVIDIA Broadcast has the NoiseToggle bridge, but its installed version could not be read."
                    .to_owned(),
            ),
            (false, Some(version)) => Detected::NotFound(format!(
                "NVIDIA Broadcast {version} is installed without the NoiseToggle bridge."
            )),
            (false, None) => Detected::NotFound(
                "NVIDIA Broadcast is installed without the NoiseToggle bridge.".to_owned(),
            ),
        }
    }

    /// `None` when the installed version cannot be read (unknown), otherwise
    /// whether restore would find a clean backup for the installed build.
    fn broadcast_backup_available(&self) -> Option<bool> {
        let paths = self.broadcast.as_ref()?;
        if !paths.archive.is_file() || !paths.executable.is_file() {
            return Some(false);
        }
        let version = self.broadcast_version(paths)?;
        Some(existing_restore_backup(&paths.resources, &version).is_some())
    }

    fn install_discord(&self) -> Result<String, String> {
        DiscordInstaller::new(self.roaming.clone())
            .install()
            .map_err(|error| {
                self.log
                    .error("Discord bridge install failed.", Some(&error));
                error.to_string()
            })
    }

    fn start_broadcast_maintenance(
        &self,
        action: BroadcastBridgeMaintenanceAction,
    ) -> Result<String, String> {
        if self.elevated.swap(true, Ordering::SeqCst) {
            return Err(
                "The NVIDIA Broadcast bridge installer is already running. Wait for it to finish."
                    .to_owned(),
            );
        }

        let child = match crate::maintenance_launch::start_elevated(action) {
            Ok(child) => child,
            Err(error) => {
                self.elevated.store(false, Ordering::SeqCst);
                return Err(error.to_string());
            }
        };

        if child.is_trackable() {
            let flag = Arc::clone(&self.elevated);
            let spawned = std::thread::Builder::new()
                .name("NoiseToggle broadcast maintenance".to_owned())
                .spawn(move || {
                    child.wait();
                    flag.store(false, Ordering::SeqCst);
                });
            if spawned.is_err() {
                // The closure (and its owned handle) was dropped; the child
                // keeps running but can no longer be observed.
                self.elevated.store(false, Ordering::SeqCst);
            }
        } else {
            // No handle to wait on; keep the guard until process exit rather
            // than allowing a second elevated maintenance run.
            drop(child);
        }

        Ok(match action {
            BroadcastBridgeMaintenanceAction::Install => INSTALL_STARTED_TEXT.to_owned(),
            BroadcastBridgeMaintenanceAction::Restore => RESTORE_STARTED_TEXT.to_owned(),
        })
    }
}

/// Confirms a destructive action through an owner-modal native message box.
/// Non-destructive actions return `true` without showing anything. No is the
/// default button so Enter cannot start a restore by accident.
pub fn confirm(owner: HWND, action: IntegrationAction) -> bool {
    let Some(text) = action.confirm_text() else {
        return true;
    };
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let owner = (!owner.is_invalid()).then_some(owner);
    let result = unsafe {
        MessageBoxW(
            owner,
            PCWSTR(wide.as_ptr()),
            w!("NoiseToggle"),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        )
    };
    result == IDYES
}

impl IntegrationsService {
    /// Confirmation plus [`IntegrationActions::run`]. Use this from the tray
    /// and, after its own confirmation with the same text, from Settings.
    pub fn run_confirmed(&self, owner: HWND, action: IntegrationAction) -> Result<String, String> {
        if !confirm(owner, action) {
            return Ok(NO_CHANGES_TEXT.to_owned());
        }
        self.run(owner, action)
    }
}

impl IntegrationActions for IntegrationsService {
    fn status(&self) -> IntegrationStatus {
        IntegrationStatus {
            discord: self.discord_status(),
            broadcast: self.broadcast_status(),
            broadcast_backup_available: self.broadcast_backup_available(),
        }
    }

    fn run(&self, _owner: HWND, action: IntegrationAction) -> Result<String, String> {
        if self.busy.swap(true, Ordering::SeqCst) {
            return Err(
                "Another integration action is already running. Wait for it to finish.".to_owned(),
            );
        }
        let _busy = BusyGuard(&self.busy);
        match action {
            IntegrationAction::InstallDiscordBridge => self.install_discord(),
            IntegrationAction::InstallNvidiaBroadcastBridge => {
                self.start_broadcast_maintenance(BroadcastBridgeMaintenanceAction::Install)
            }
            IntegrationAction::RestoreNvidiaBroadcastBackup => {
                self.start_broadcast_maintenance(BroadcastBridgeMaintenanceAction::Restore)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use noisetoggle_integrations::asar_header::encode_header;
    use serde_json::json;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Fixture {
        root: PathBuf,
    }

    impl Fixture {
        fn new(tag: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir().join(format!(
                "noisetoggle-integrations-{}-{nanos}-{tag}",
                std::process::id()
            ));
            fs::create_dir(&root).unwrap();
            Self { root }
        }

        fn roaming(&self) -> PathBuf {
            let roaming = self.root.join("roaming");
            fs::create_dir_all(&roaming).unwrap();
            roaming
        }

        fn service(&self) -> IntegrationsService {
            let mut service = IntegrationsService::new(
                self.roaming(),
                AppLog::new(self.root.join("NoiseToggle.log")),
            );
            service.broadcast = Some(BroadcastPaths::under(&self.root.join("ProgramFiles")));
            service
        }

        fn write_better_discord(&self, plugin: bool) {
            let plugins = self.roaming().join("BetterDiscord").join("plugins");
            fs::create_dir_all(&plugins).unwrap();
            if plugin {
                fs::write(plugins.join("NoiseToggleBridge.plugin.js"), "plugin").unwrap();
            }
        }

        fn write_vencord(&self, patched: bool) {
            let dist = self.roaming().join("Vencord").join("dist");
            fs::create_dir_all(&dist).unwrap();
            fs::write(dist.join("patcher.js"), "console.log('vencord');\n").unwrap();
            if patched {
                // Produce the exact pinned bridge block the installer writes.
                DiscordInstaller::new(self.roaming())
                    .install_vencord_bridge()
                    .unwrap();
            }
        }

        fn write_broadcast(&self, patched: bool) {
            let broadcast = self
                .root
                .join("ProgramFiles")
                .join("NVIDIA Corporation")
                .join("NVIDIA Broadcast");
            let resources = broadcast.join("resources");
            fs::create_dir_all(&resources).unwrap();
            // A text file stands in for the executable: product_version fails,
            // which exercises the "version could not be read" branches.
            fs::write(broadcast.join("NVIDIA Broadcast.exe"), "fixture").unwrap();
            let main: &[u8] = if patched {
                b"main();\n/* NoiseToggle Broadcast Bridge BEGIN */\nbridge();\n/* NoiseToggle Broadcast Bridge END */\n"
            } else {
                b"main();\n"
            };
            let root = json!({"files": {"build": {"files": {"electron": {"files": {
                "main.js": {"size": main.len(), "offset": "0"}
            }}}}}});
            let mut archive = encode_header(&root).unwrap();
            archive.extend_from_slice(main);
            fs::write(resources.join("app.asar"), archive).unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn discord_status_reports_targets_bridges_and_unknowns() {
        let fixture = Fixture::new("discord");
        let service = fixture.service();
        assert_eq!(
            service.discord_status(),
            Detected::NotFound("No Vencord or BetterDiscord install was found.".to_owned())
        );

        fixture.write_better_discord(false);
        assert!(matches!(service.discord_status(), Detected::Attention(_)));

        fixture.write_better_discord(true);
        assert_eq!(
            service.discord_status(),
            Detected::Present("BetterDiscord bridge installed.".to_owned())
        );

        fixture.write_vencord(false);
        assert!(matches!(service.discord_status(), Detected::Attention(_)));

        fixture.write_vencord(true);
        assert_eq!(
            service.discord_status(),
            Detected::Present("BetterDiscord and Vencord bridge installed.".to_owned())
        );
    }

    #[test]
    fn vencord_only_status_is_reported_without_betterdiscord() {
        let fixture = Fixture::new("vencord");
        fixture.write_vencord(true);
        assert_eq!(
            fixture.service().discord_status(),
            Detected::Present("Vencord bridge installed.".to_owned())
        );
    }

    #[test]
    fn broadcast_status_is_read_only_and_classifies_patch_state() {
        let fixture = Fixture::new("broadcast");
        let service = fixture.service();
        assert_eq!(
            service.broadcast_status(),
            Detected::NotFound("NVIDIA Broadcast is not installed.".to_owned())
        );
        assert_eq!(service.broadcast_backup_available(), Some(false));

        fixture.write_broadcast(false);
        assert_eq!(
            service.broadcast_status(),
            Detected::NotFound(
                "NVIDIA Broadcast is installed without the NoiseToggle bridge.".to_owned()
            )
        );
        // The fixture executable has no version resource.
        assert_eq!(service.broadcast_backup_available(), None);

        fixture.write_broadcast(true);
        assert!(matches!(service.broadcast_status(), Detected::Attention(_)));

        // Detection never modified the archive or created a backup.
        let resources = fixture
            .root
            .join("ProgramFiles")
            .join("NVIDIA Corporation")
            .join("NVIDIA Broadcast")
            .join("resources");
        assert!(!resources.join("app.asar.noisetoggle-clean-1.0.0").exists());
        assert!(resources.join("app.asar").is_file());
    }

    #[test]
    fn a_running_action_blocks_a_second_one() {
        let fixture = Fixture::new("busy");
        let service = fixture.service();
        service.busy.store(true, Ordering::SeqCst);
        let error = service
            .run(HWND::default(), IntegrationAction::InstallDiscordBridge)
            .unwrap_err();
        assert!(error.contains("already running"));

        service.busy.store(false, Ordering::SeqCst);
        service.elevated.store(true, Ordering::SeqCst);
        let error = service
            .run(
                HWND::default(),
                IntegrationAction::InstallNvidiaBroadcastBridge,
            )
            .unwrap_err();
        assert!(error.contains("already running"));
        assert!(service.broadcast_maintenance_running());
    }

    #[test]
    fn non_destructive_actions_need_no_confirmation() {
        assert!(confirm(
            HWND::default(),
            IntegrationAction::InstallDiscordBridge
        ));
        assert!(confirm(
            HWND::default(),
            IntegrationAction::InstallNvidiaBroadcastBridge
        ));
        assert!(
            IntegrationAction::RestoreNvidiaBroadcastBackup
                .confirm_text()
                .is_some()
        );
    }
}
