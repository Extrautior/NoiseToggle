//! Native Settings "Integrations" page.
//!
//! Maintenance actions are immediate and independent of the settings draft:
//! they never touch it and Cancel does not undo them. Status is fetched when
//! the page is shown and after an action; there is no timer or polling.

use std::rc::Rc;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    GWLP_ID, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, MessageBoxW, SW_HIDE, SW_SHOW,
    SetWindowLongPtrW, ShowWindow,
};

use crate::settings_controls::{ControlId, SettingsControls, set_text};
use crate::settings_general::{Rect, rect};
use crate::settings_integrations::{
    Detected, IntegrationAction, IntegrationActions, IntegrationStatus,
};

pub const TITLE: &str = "Integrations";
pub const SUBTITLE: &str = "Install or restore the Discord and NVIDIA Broadcast bridges.";

const ID_INSTALL_DISCORD: ControlId = 7101;
const ID_INSTALL_BROADCAST: ControlId = 7102;
const ID_RESTORE_BROADCAST: ControlId = 7103;

/// Labels drawn on the window background rather than a card surface.
pub(crate) const ID_INFO: ControlId = 7301;
pub(crate) const ID_RESULT_SUCCESS: ControlId = 7302;
pub(crate) const ID_RESULT_ERROR: ControlId = 7303;

/// Leading status dots; the id selects the semantic colour in the shell.
pub(crate) const ID_DOT_SUCCESS: ControlId = 7311;
pub(crate) const ID_DOT_WARNING: ControlId = 7312;
pub(crate) const ID_DOT_FAINT: ControlId = 7313;

/// Page-local card surfaces painted by the settings shell.
pub(crate) const CARDS: &[Rect] = &[
    Rect {
        x: 28,
        y: 100,
        w: 714,
        h: 150,
    },
    Rect {
        x: 28,
        y: 266,
        w: 714,
        h: 210,
    },
];

pub struct IntegrationsPage {
    #[allow(dead_code)]
    controls: SettingsControls,
    integrations: Rc<dyn IntegrationActions>,
    status: IntegrationStatus,
    discord_dot: HWND,
    discord_status: HWND,
    broadcast_dot: HWND,
    broadcast_status: HWND,
    backup_status: HWND,
    success: HWND,
    error: HWND,
    restore: HWND,
}

impl IntegrationsPage {
    pub fn new(parent: HWND, integrations: Rc<dyn IntegrationActions>) -> Self {
        let dpi = unsafe { GetDpiForWindow(parent) }.max(96);
        let mut controls = SettingsControls::new(parent, dpi);

        controls.label_styled(
            "Discord / Vencord",
            rect(52, 116, 400, 20),
            10.5,
            true,
            false,
        );
        controls.label_styled(
            "Install the Vencord bridge so NoiseToggle can switch Discord audio.",
            rect(52, 140, 640, 18),
            9.0,
            false,
            true,
        );
        let discord_dot =
            controls.label_id(ID_DOT_FAINT, "\u{2022}", rect(52, 164, 14, 20), 12.0, false);
        let discord_status = controls.label_styled(
            "Status not detected",
            rect(68, 164, 620, 20),
            9.0,
            false,
            true,
        );
        controls.push_button(
            ID_INSTALL_DISCORD,
            IntegrationAction::InstallDiscordBridge.label(),
            rect(52, 196, 320, 32),
            false,
        );

        controls.label_styled(
            "NVIDIA Broadcast",
            rect(52, 282, 400, 20),
            10.5,
            true,
            false,
        );
        controls.label_styled(
            "Install the bridge for NVIDIA Broadcast noise removal, or restore the original files.",
            rect(52, 306, 640, 18),
            9.0,
            false,
            true,
        );
        let broadcast_dot =
            controls.label_id(ID_DOT_FAINT, "\u{2022}", rect(52, 330, 14, 20), 12.0, false);
        let broadcast_status = controls.label_styled(
            "Status not detected",
            rect(68, 330, 620, 20),
            9.0,
            false,
            true,
        );
        controls.push_button(
            ID_INSTALL_BROADCAST,
            IntegrationAction::InstallNvidiaBroadcastBridge.label(),
            rect(52, 358, 320, 32),
            false,
        );
        let restore = controls.push_button(
            ID_RESTORE_BROADCAST,
            IntegrationAction::RestoreNvidiaBroadcastBackup.label(),
            rect(52, 398, 320, 32),
            false,
        );
        let backup_status = controls.label_styled(
            "Backup status not detected.",
            rect(52, 440, 640, 18),
            9.0,
            false,
            true,
        );

        controls.label_id(
            ID_INFO,
            "Maintenance actions run immediately and are not affected by Apply or Cancel.",
            rect(52, 496, 640, 18),
            9.0,
            false,
        );
        let success = controls.label_id(ID_RESULT_SUCCESS, "", rect(52, 522, 660, 20), 9.5, false);
        let error = controls.label_id(ID_RESULT_ERROR, "", rect(52, 522, 660, 20), 9.5, false);
        unsafe {
            let _ = ShowWindow(success, SW_HIDE);
            let _ = ShowWindow(error, SW_HIDE);
        }

        let mut page = Self {
            controls,
            integrations,
            status: IntegrationStatus::default(),
            discord_dot,
            discord_status,
            broadcast_dot,
            broadcast_status,
            backup_status,
            success,
            error,
            restore,
        };
        page.refresh_status();
        page
    }

    /// Re-reads detection. Called when the page becomes visible and after each
    /// action; never on a timer.
    pub fn on_shown(&mut self) {
        self.refresh_status();
    }

    /// `WM_COMMAND` router. Returns `true` when the id belonged to this page.
    pub fn on_command(&mut self, id: u16, owner: HWND) -> bool {
        let action = match id as ControlId {
            ID_INSTALL_DISCORD => IntegrationAction::InstallDiscordBridge,
            ID_INSTALL_BROADCAST => IntegrationAction::InstallNvidiaBroadcastBridge,
            ID_RESTORE_BROADCAST => IntegrationAction::RestoreNvidiaBroadcastBackup,
            _ => return false,
        };
        if let Some(prompt) = action.confirm_text()
            && !confirm(owner, prompt)
        {
            return true;
        }
        self.run_action(owner, action);
        true
    }

    fn run_action(&mut self, owner: HWND, action: IntegrationAction) {
        let outcome = self.integrations.run(owner, action);
        if outcome
            .as_ref()
            .map(|message| message.trim().is_empty())
            .unwrap_or(false)
        {
            unsafe {
                let _ = ShowWindow(self.success, SW_HIDE);
                let _ = ShowWindow(self.error, SW_HIDE);
            }
            self.refresh_status();
            return;
        }
        match outcome {
            Ok(message) => {
                set_text(self.success, &message);
                unsafe {
                    let _ = ShowWindow(self.success, SW_SHOW);
                    let _ = ShowWindow(self.error, SW_HIDE);
                }
            }
            Err(message) => {
                set_text(self.error, &message);
                unsafe {
                    let _ = ShowWindow(self.error, SW_SHOW);
                    let _ = ShowWindow(self.success, SW_HIDE);
                }
            }
        }
        self.refresh_status();
    }

    fn refresh_status(&mut self) {
        self.status = self.integrations.status();
        set_dot(self.discord_dot, &self.status.discord);
        set_dot(self.broadcast_dot, &self.status.broadcast);
        set_text(
            self.discord_status,
            &detected_text(&self.status.discord, "Discord/Vencord"),
        );
        set_text(
            self.broadcast_status,
            &detected_text(&self.status.broadcast, "NVIDIA Broadcast"),
        );
        set_text(
            self.backup_status,
            &backup_text(self.status.broadcast_backup_available),
        );
        // Only an explicit "no backup" disables restore; unknown stays usable
        // and reports its result inline.
        let enabled = self.status.broadcast_backup_available != Some(false);
        unsafe {
            let _ =
                windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(self.restore, enabled);
        }
    }
}

fn set_dot(dot: HWND, detected: &Detected) {
    let id = match detected {
        Detected::Present(_) => ID_DOT_SUCCESS,
        Detected::Attention(_) => ID_DOT_WARNING,
        Detected::Unknown | Detected::NotFound(_) => ID_DOT_FAINT,
    };
    unsafe {
        SetWindowLongPtrW(dot, GWLP_ID, id as isize);
        let _ = InvalidateRect(Some(dot), None, true);
    }
}

fn detected_text(detected: &Detected, subject: &str) -> String {
    match detected {
        Detected::Unknown => "Status not detected".to_owned(),
        Detected::NotFound(detail) => {
            if detail.trim().is_empty() {
                format!("{subject}: not found")
            } else {
                detail.clone()
            }
        }
        Detected::Present(detail) => {
            if detail.trim().is_empty() {
                format!("{subject}: installed")
            } else {
                detail.clone()
            }
        }
        Detected::Attention(detail) => {
            if detail.trim().is_empty() {
                format!("{subject}: needs attention")
            } else {
                detail.clone()
            }
        }
    }
}

fn backup_text(available: Option<bool>) -> String {
    match available {
        Some(true) => "A Broadcast backup is available to restore.".to_owned(),
        Some(false) => "No Broadcast backup is available to restore.".to_owned(),
        None => "Backup status not detected.".to_owned(),
    }
}

fn confirm(owner: HWND, prompt: &str) -> bool {
    let text: Vec<u16> = prompt.encode_utf16().chain(Some(0)).collect();
    let caption: Vec<u16> = "Restore NVIDIA Broadcast backup"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let result = unsafe {
        MessageBoxW(
            Some(owner),
            windows::core::PCWSTR(text.as_ptr()),
            windows::core::PCWSTR(caption.as_ptr()),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        )
    };
    result == IDYES
}
