//! Native Settings "Updates" page.
//!
//! Immediate-apply page: the two switches and the install-behavior choice are
//! written to the host at once (they live in `preferences.json`, not in the
//! `settings.json` draft). "Check for updates", "Download update", "Install
//! update and restart" and the two links are actions; the status line is
//! refreshed when the page is shown and whenever the dialog processes an
//! updater wake-up message, never on a timer.

use std::rc::Rc;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    GWLP_ID, GetParent, GetWindowLongPtrW, SW_HIDE, SW_SHOW, SW_SHOWNORMAL, SetWindowLongPtrW,
    ShowWindow,
};
use windows::core::PCWSTR;

use crate::settings_controls::{ControlId, ID_CARD_STATIC, SettingsControls, set_text};
use crate::settings_general::rect;
use crate::settings_updates::{
    REPOSITORY_URL, RenderCache, UpdateActions, UpdateInstallMode, UpdatePageState,
    UpdatePreferences,
};

pub(crate) use crate::settings_updates::CARDS;
pub use crate::settings_updates::{SUBTITLE, TITLE};

const BN_CLICKED: u16 = 0;
const CBN_SELCHANGE: u16 = 1;

const ID_CHECK: ControlId = 7401;
const ID_DOWNLOAD: ControlId = 7402;
const ID_INSTALL: ControlId = 7403;
const ID_AUTO_CHECK: ControlId = 7404;
const ID_AUTO_DOWNLOAD: ControlId = 7405;
const ID_INSTALL_MODE: ControlId = 7406;
const ID_VIEW_RELEASE: ControlId = 7407;
const ID_REPOSITORY: ControlId = 7408;

/// Release-notes label; the shell colours it as secondary card text.
pub(crate) const ID_NOTES: ControlId = 7409;
/// Status label id used while the status shows an error.
pub(crate) const ID_STATUS_ERROR: ControlId = 7410;
/// Chatty status label id used for the page's own pending action hints.
pub(crate) const ID_PENDING: ControlId = 7411;

const PENDING_INSTALL: &str = "Apply or cancel your other changes before installing the update.";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn show(hwnd: HWND, visible: bool) {
    unsafe {
        let _ = ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE });
    }
}

fn set_status_colour(hwnd: HWND, id: ControlId) {
    unsafe {
        // The id selects the label colour via WM_CTLCOLORSTATIC. Only change
        // (and erase-repaint) the label when the semantic id actually changed.
        if GetWindowLongPtrW(hwnd, GWLP_ID) == id as isize {
            return;
        }
        SetWindowLongPtrW(hwnd, GWLP_ID, id as isize);
        let _ = InvalidateRect(Some(hwnd), None, true);
    }
}

fn open_url(url: &str) {
    let operation = wide("open");
    let target = wide(url);
    unsafe {
        ShellExecuteW(
            None,
            PCWSTR(operation.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub struct UpdatesPage {
    controls: SettingsControls,
    actions: Rc<dyn UpdateActions>,
    page: HWND,
    installed: HWND,
    latest: HWND,
    status: HWND,
    notes: HWND,
    check: HWND,
    download: HWND,
    install: HWND,
    auto_check: HWND,
    auto_download: HWND,
    install_mode: HWND,
    view_release: HWND,
    release_url: Option<String>,
    pending_install: bool,
    rendered: RenderCache,
}

impl UpdatesPage {
    pub fn new(parent: HWND, actions: Rc<dyn UpdateActions>) -> Self {
        let raw_dpi = unsafe { GetDpiForWindow(parent) };
        let dpi = if raw_dpi == 0 { 96 } else { raw_dpi };
        let preferences = actions.status().preferences;
        let mut controls = SettingsControls::new(parent, dpi);

        controls.label_styled(
            "Version and status",
            rect(52, 116, 400, 20),
            10.5,
            true,
            false,
        );
        let installed = controls.label_styled("", rect(52, 144, 470, 20), 9.5, false, false);
        let latest = controls.label_styled("", rect(52, 166, 470, 18), 9.0, false, true);
        let status = controls.label_styled("", rect(52, 194, 470, 22), 9.5, false, false);
        let check = controls.push_button(
            ID_CHECK,
            "Check for updates",
            rect(536, 112, 180, 32),
            false,
        );
        let download = controls.push_button(
            ID_DOWNLOAD,
            "Download update",
            rect(536, 152, 180, 30),
            false,
        );
        let install = controls.push_button(
            ID_INSTALL,
            "Install update and restart",
            rect(522, 190, 194, 30),
            false,
        );

        controls.label_styled("Update behavior", rect(52, 282, 400, 20), 10.5, true, false);
        controls.label_styled(
            "Check for updates automatically",
            rect(52, 310, 540, 20),
            10.5,
            false,
            false,
        );
        controls.label_styled(
            "Checks about a minute after start, then once a day.",
            rect(52, 330, 560, 16),
            9.0,
            false,
            true,
        );
        let auto_check = controls.checkbox(
            ID_AUTO_CHECK,
            "Check for updates automatically",
            rect(672, 311, 46, 26),
            preferences.auto_check,
        );
        controls.label_styled(
            "Download updates automatically",
            rect(52, 352, 540, 20),
            10.5,
            false,
            false,
        );
        controls.label_styled(
            "Verified packages are staged in the background.",
            rect(52, 372, 560, 16),
            9.0,
            false,
            true,
        );
        let auto_download = controls.checkbox(
            ID_AUTO_DOWNLOAD,
            "Download updates automatically",
            rect(672, 353, 46, 26),
            preferences.auto_download,
        );
        controls.label_styled(
            "Install behavior",
            rect(52, 398, 300, 20),
            10.5,
            false,
            false,
        );
        controls.label_styled(
            "Automatic installs wait until no game rule is switching.",
            rect(52, 418, 500, 16),
            9.0,
            false,
            true,
        );
        let install_mode = controls.combo(ID_INSTALL_MODE, rect(472, 394, 246, 32));
        for mode in UpdateInstallMode::ALL {
            controls.add_combo_item(install_mode, mode.label());
        }
        controls.select_combo(install_mode, preferences.install_mode.index());

        controls.label_styled("Release notes", rect(52, 474, 400, 20), 10.5, true, false);
        let notes = controls.label_id(ID_NOTES, "", rect(52, 496, 660, 96), 9.0, false);
        let view_release = controls.push_button(
            ID_VIEW_RELEASE,
            "View release",
            rect(52, 600, 150, 30),
            false,
        );
        let _repository = controls.push_button(
            ID_REPOSITORY,
            "GitHub repository",
            rect(212, 600, 190, 30),
            false,
        );

        let mut page = Self {
            controls,
            actions,
            page: parent,
            installed,
            latest,
            status,
            notes,
            check,
            download,
            install,
            auto_check,
            auto_download,
            install_mode,
            view_release,
            release_url: None,
            pending_install: false,
            rendered: RenderCache::default(),
        };
        page.refresh_status();
        page
    }

    /// Re-reads the snapshot. Called when the page becomes visible, after each
    /// action and when the dialog receives an updater wake-up message.
    pub fn on_shown(&mut self) {
        self.refresh_status();
    }

    /// `WM_COMMAND` router. Returns `true` when the id belonged to this page.
    pub fn on_command(&mut self, id: u16, code: u16) -> bool {
        let control = id as ControlId;
        if control != ID_INSTALL {
            self.pending_install = false;
        }
        match control {
            ID_CHECK if code == BN_CLICKED => {
                self.pending_install = false;
                self.actions.check_now();
                self.refresh_status();
                true
            }
            ID_DOWNLOAD if code == BN_CLICKED => {
                self.pending_install = false;
                self.actions.download_now();
                self.refresh_status();
                true
            }
            ID_INSTALL if code == BN_CLICKED => {
                self.install_clicked();
                true
            }
            ID_AUTO_CHECK if code == BN_CLICKED => {
                self.apply_preferences();
                true
            }
            ID_AUTO_DOWNLOAD if code == BN_CLICKED => {
                self.apply_preferences();
                true
            }
            ID_INSTALL_MODE if code == CBN_SELCHANGE => {
                self.apply_preferences();
                true
            }
            ID_VIEW_RELEASE if code == BN_CLICKED => {
                if let Some(url) = self.release_url.clone() {
                    open_url(&url);
                }
                true
            }
            ID_REPOSITORY if code == BN_CLICKED => {
                open_url(REPOSITORY_URL);
                true
            }
            _ => false,
        }
    }

    fn install_clicked(&mut self) {
        let root = unsafe { GetParent(self.page) }.unwrap_or_default();
        if crate::settings_dialog::has_unapplied_changes(root) {
            // The host installs only at a safe moment; refuse to start one while
            // another page still holds unapplied settings.
            self.pending_install = true;
            self.refresh_status();
            return;
        }
        self.pending_install = false;
        self.actions.install_now();
        // The host closes the dialog and restarts once the install is safe.
    }

    fn apply_preferences(&mut self) {
        self.pending_install = false;
        let preferences = UpdatePreferences {
            auto_check: self.controls.is_checked(self.auto_check),
            auto_download: self.controls.is_checked(self.auto_download),
            install_mode: UpdateInstallMode::from_index(
                self.controls.selected_combo(self.install_mode).unwrap_or(0),
            ),
        };
        self.actions.set_preferences(preferences);
        self.refresh_status();
    }

    fn refresh_status(&mut self) {
        let status = self.actions.status();
        if self.pending_install {
            let root = unsafe { GetParent(self.page) }.unwrap_or_default();
            if !crate::settings_dialog::has_unapplied_changes(root) {
                self.pending_install = false;
            }
        }
        // The dialog refreshes after every WM_APP wake-up, including the wave
        // HUD stream (~100 ms). Writing the same text back or re-invalidating
        // an unchanged control makes the whole page flicker; skip it.
        if !self.rendered.should_render(&status, self.pending_install) {
            return;
        }

        set_text(
            self.installed,
            &format!("Installed version {}", status.installed_version),
        );
        match &status.latest_version {
            Some(version) => {
                set_text(self.latest, &format!("Latest available {version}"));
                show(self.latest, true);
            }
            None => show(self.latest, false),
        }

        if self.pending_install {
            set_text(self.status, PENDING_INSTALL);
            set_status_colour(self.status, ID_PENDING);
        } else {
            set_text(self.status, &status.status_line());
            set_status_colour(
                self.status,
                if status.is_error() {
                    ID_STATUS_ERROR
                } else {
                    ID_CARD_STATIC
                },
            );
        }

        let notes = status.notes_preview();
        let has_notes = !notes.is_empty();
        set_text(self.notes, &notes);
        show(self.notes, has_notes);
        self.release_url = status.release_url().map(str::to_owned);
        show(self.view_release, self.release_url.is_some());
        show(self.download, status.can_download());
        show(self.install, status.is_ready());

        self.controls
            .set_checked(self.auto_check, status.preferences.auto_check);
        self.controls
            .set_checked(self.auto_download, status.preferences.auto_download);
        self.controls
            .select_combo(self.install_mode, status.preferences.install_mode.index());
        unsafe {
            let _ = EnableWindow(self.auto_download, status.preferences.auto_check);
            let _ = EnableWindow(
                self.check,
                !matches!(
                    status.state,
                    UpdatePageState::Checking | UpdatePageState::Installing
                ),
            );
        }
    }
}
