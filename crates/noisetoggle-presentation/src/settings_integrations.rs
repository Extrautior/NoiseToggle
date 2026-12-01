//! Shared contract for integration maintenance (Discord/Vencord bridge,
//! NVIDIA Broadcast bridge, Broadcast backup restore).
//!
//! Both the tray "Integrations" submenu and the Settings "Integrations" page
//! route through one implementation in the `noisetoggle` crate
//! (`integrations_service`). Presentation only renders [`IntegrationStatus`]
//! and asks the host to run an [`IntegrationAction`]; it never installs,
//! patches or restores anything itself.
//!
//! Maintenance actions run immediately and are independent of the Settings
//! Apply/Cancel draft. Destructive actions (`confirm_text` is `Some`) must be
//! confirmed by the user before `run` is called.

use windows::Win32::Foundation::HWND;

use crate::tray_items::Action;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntegrationAction {
    InstallDiscordBridge,
    InstallNvidiaBroadcastBridge,
    RestoreNvidiaBroadcastBackup,
}

impl IntegrationAction {
    pub const ALL: [Self; 3] = [
        Self::InstallDiscordBridge,
        Self::InstallNvidiaBroadcastBridge,
        Self::RestoreNvidiaBroadcastBackup,
    ];

    pub fn tray_action(self) -> Action {
        match self {
            Self::InstallDiscordBridge => Action::InstallDiscordBridge,
            Self::InstallNvidiaBroadcastBridge => Action::InstallNvidiaBroadcastBridge,
            Self::RestoreNvidiaBroadcastBackup => Action::RestoreNvidiaBroadcastBackup,
        }
    }

    pub fn from_tray_action(action: Action) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.tray_action() == action)
    }

    /// Text shared by the tray submenu and the Settings buttons.
    pub fn label(self) -> &'static str {
        match self {
            Self::InstallDiscordBridge => "Install Discord/Vencord bridge",
            Self::InstallNvidiaBroadcastBridge => "Install NVIDIA Broadcast bridge",
            Self::RestoreNvidiaBroadcastBackup => "Restore NVIDIA Broadcast backup",
        }
    }

    /// `Some` for actions that need an explicit confirmation step.
    pub fn confirm_text(self) -> Option<&'static str> {
        match self {
            Self::RestoreNvidiaBroadcastBackup => Some(
                "Restore the original NVIDIA Broadcast files from the NoiseToggle backup? \
                 This removes the NoiseToggle bridge from NVIDIA Broadcast and needs \
                 administrator approval.",
            ),
            _ => None,
        }
    }
}

/// Detected state. `Unknown` is used whenever detection is not reliable; the
/// UI must not invent a more specific state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Detected {
    Unknown,
    NotFound(String),
    Present(String),
    Attention(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrationStatus {
    pub discord: Detected,
    pub broadcast: Detected,
    /// Whether a Broadcast backup exists to restore from (`None` = unknown).
    pub broadcast_backup_available: Option<bool>,
}

impl Default for IntegrationStatus {
    fn default() -> Self {
        Self {
            discord: Detected::Unknown,
            broadcast: Detected::Unknown,
            broadcast_backup_available: None,
        }
    }
}

/// Host-side implementation, provided by the `noisetoggle` crate.
pub trait IntegrationActions {
    /// Cheap, read-only detection. Called when the page is shown and after an
    /// action completes; never polled on a timer.
    fn status(&self) -> IntegrationStatus;
    /// Run one action through the same code path as the tray submenu.
    /// Returns a user-facing result message.
    fn run(&self, owner: HWND, action: IntegrationAction) -> Result<String, String>;
}
