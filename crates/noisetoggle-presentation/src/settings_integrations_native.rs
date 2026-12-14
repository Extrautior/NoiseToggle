//! Native Settings "Integrations" page.
//!
//! Maintenance actions are immediate and independent of the settings draft:
//! they never touch it and Cancel does not undo them. Status is fetched when
//! the page is shown and after an action; there is no timer or polling.
//!
//! The "Discord screen share" card is different: it edits the settings draft
//! (`SettingsDraft::screen_share`) like the other pages, so Apply saves it and
//! Cancel discards it.

use std::rc::Rc;

use noisetoggle_core::settings_draft::{MAX_SCREEN_SHARE_EXCLUSIONS, SettingsDraft};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetDC, HDC, InvalidateRect, ReleaseDC};
use windows::Win32::UI::Controls::SetWindowTheme;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GWLP_ID, IDYES, LB_ADDSTRING, LB_GETCURSEL, LB_RESETCONTENT, LB_SETCURSEL, MB_DEFBUTTON2,
    MB_ICONWARNING, MB_YESNO, MessageBoxW, SW_HIDE, SW_SHOW, SendMessageW, SetWindowLongPtrW,
    ShowWindow, WM_KILLFOCUS, WM_NCDESTROY, WM_PAINT, WM_PRINT, WM_PRINTCLIENT, WM_SETFOCUS,
};
use windows::core::{PCWSTR, w};

use crate::settings_apps_native::{AppActions, create_settings_listbox};
use crate::settings_controls::{ControlId, SettingsControls, set_text};
use crate::settings_general::{Rect, rect};
use crate::settings_integrations::{
    Detected, IntegrationAction, IntegrationActions, IntegrationStatus,
};
use crate::settings_list_paint;

pub const TITLE: &str = "Integrations";
pub const SUBTITLE: &str =
    "Install bridges for Discord and NVIDIA Broadcast, and set screen share audio.";

const ID_INSTALL_DISCORD: ControlId = 7101;
const ID_INSTALL_BROADCAST: ControlId = 7102;
const ID_RESTORE_BROADCAST: ControlId = 7103;

/// Discord screen share card (part of the Apply/Cancel draft).
pub const ID_SCREEN_SHARE_EXCLUDE_WAVE_LINK: ControlId = 7111;
pub const ID_SCREEN_SHARE_APP_LIST: ControlId = 7112;
pub const ID_SCREEN_SHARE_ADD: ControlId = 7113;
pub const ID_SCREEN_SHARE_REMOVE: ControlId = 7114;

/// Labels drawn on the window background rather than a card surface.
pub(crate) const ID_INFO: ControlId = 7301;
pub(crate) const ID_RESULT_SUCCESS: ControlId = 7302;
pub(crate) const ID_RESULT_ERROR: ControlId = 7303;

/// Leading status dots; the id selects the semantic colour in the shell.
pub(crate) const ID_DOT_SUCCESS: ControlId = 7311;
pub(crate) const ID_DOT_WARNING: ControlId = 7312;
pub(crate) const ID_DOT_FAINT: ControlId = 7313;

pub const SCREEN_SHARE_TITLE: &str = "Discord screen share";
pub const EXCLUDE_WAVE_LINK_LABEL: &str = "Exclude Wave Link from screen share";
pub const EXCLUDE_WAVE_LINK_HINT: &str =
    "Viewers hear each app once, at full volume. Wave Link only changes what you hear.";
pub const EXCLUDED_APPS_LABEL: &str = "Also exclude these apps";
pub const EXCLUDED_APPS_EMPTY: &str =
    "No apps excluded. Everything except Discord (and Wave Link, if enabled above) is shared.";
pub const ADD_EXCLUDED_APP_LABEL: &str = "Add running app";
pub const REMOVE_EXCLUDED_APP_LABEL: &str = "Remove";

const LBN_SELCHANGE: u16 = 1;
const EXCLUDED_LIST_SUBCLASS_ID: usize = 0x4E56;
/// One line per app: 30 logical pixels, the dense control height.
const EXCLUDED_ROW_HEIGHT: i32 = 30;

// Logical (96 DPI) page geometry. One 714 wide content column; cards are
// separated by 16 and padded by 24 horizontally, 16 vertically.
const DISCORD_CARD: Rect = rect(28, 100, 714, 150);
const BROADCAST_CARD: Rect = rect(28, 266, 714, 170);
const SCREEN_SHARE_CARD: Rect = rect(28, 512, 714, 250);
const TOGGLE_BOUNDS: Rect = rect(672, 563, 46, 26);
const EXCLUDED_LIST_BOUNDS: Rect = rect(52, 634, 472, 112);
const ADD_BOUNDS: Rect = rect(544, 634, 166, 30);
const REMOVE_BOUNDS: Rect = rect(544, 672, 166, 30);

/// Page-local card surfaces painted by the settings shell.
pub(crate) const CARDS: &[Rect] = &[DISCORD_CARD, BROADCAST_CARD, SCREEN_SHARE_CARD];

pub struct IntegrationsPage {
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
    exclude_wave_link: HWND,
    excluded_list: HWND,
    /// Names shown in `excluded_list`, in list order.
    excluded_names: Vec<String>,
    add_excluded: HWND,
    remove_excluded: HWND,
}

impl IntegrationsPage {
    pub fn new(
        parent: HWND,
        integrations: Rc<dyn IntegrationActions>,
        draft: &SettingsDraft,
    ) -> Self {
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
        // Install and restore sit side by side so the screen share card fits
        // the default window height.
        controls.push_button(
            ID_INSTALL_BROADCAST,
            IntegrationAction::InstallNvidiaBroadcastBridge.label(),
            rect(52, 358, 320, 32),
            false,
        );
        let restore = controls.push_button(
            ID_RESTORE_BROADCAST,
            IntegrationAction::RestoreNvidiaBroadcastBackup.label(),
            rect(388, 358, 320, 32),
            false,
        );
        let backup_status = controls.label_styled(
            "Backup status not detected.",
            rect(52, 400, 640, 18),
            9.0,
            false,
            true,
        );

        controls.label_id(
            ID_INFO,
            "Maintenance actions run immediately and are not affected by Apply or Cancel.",
            rect(52, 452, 640, 18),
            9.0,
            false,
        );
        let success = controls.label_id(ID_RESULT_SUCCESS, "", rect(52, 476, 660, 20), 9.5, false);
        let error = controls.label_id(ID_RESULT_ERROR, "", rect(52, 476, 660, 20), 9.5, false);
        unsafe {
            let _ = ShowWindow(success, SW_HIDE);
            let _ = ShowWindow(error, SW_HIDE);
        }

        // Discord screen share: draft-bound, so Apply saves and Cancel drops it.
        controls.label_styled(
            SCREEN_SHARE_TITLE,
            rect(52, 528, 400, 20),
            10.5,
            true,
            false,
        );
        controls.label_styled(
            EXCLUDE_WAVE_LINK_LABEL,
            rect(52, 558, 600, 18),
            10.0,
            false,
            false,
        );
        controls.label_styled(
            EXCLUDE_WAVE_LINK_HINT,
            rect(52, 578, 600, 16),
            9.0,
            false,
            true,
        );
        let exclude_wave_link = controls.checkbox(
            ID_SCREEN_SHARE_EXCLUDE_WAVE_LINK,
            EXCLUDE_WAVE_LINK_LABEL,
            TOGGLE_BOUNDS,
            draft.screen_share.exclude_wave_link,
        );
        controls.label_styled(
            EXCLUDED_APPS_LABEL,
            rect(52, 610, 472, 18),
            10.0,
            false,
            false,
        );
        let excluded_list = create_settings_listbox(
            parent,
            ID_SCREEN_SHARE_APP_LIST,
            EXCLUDED_LIST_BOUNDS.at_dpi(dpi),
            dpi,
            controls.font(),
            EXCLUDED_ROW_HEIGHT,
        );
        // The window text is the list's accessible name.
        set_text(excluded_list, EXCLUDED_APPS_LABEL);
        unsafe {
            // Dark scroll bar once the list outgrows its four visible rows.
            let _ = SetWindowTheme(excluded_list, w!("DarkMode_Explorer"), PCWSTR::null());
            let _ = SetWindowSubclass(
                excluded_list,
                Some(excluded_list_subclass_proc),
                EXCLUDED_LIST_SUBCLASS_ID,
                0,
            );
        }
        let add_excluded = controls.push_button(
            ID_SCREEN_SHARE_ADD,
            ADD_EXCLUDED_APP_LABEL,
            ADD_BOUNDS,
            false,
        );
        let remove_excluded = controls.push_button(
            ID_SCREEN_SHARE_REMOVE,
            REMOVE_EXCLUDED_APP_LABEL,
            REMOVE_BOUNDS,
            false,
        );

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
            exclude_wave_link,
            excluded_list,
            excluded_names: Vec::new(),
            add_excluded,
            remove_excluded,
        };
        page.populate_excluded(draft, None);
        page.refresh_status();
        page
    }

    /// Re-reads detection. Called when the page becomes visible and after each
    /// action; never on a timer.
    pub fn on_shown(&mut self) {
        self.refresh_status();
    }

    /// Copies the screen share switch into `draft`. The excluded-app list is
    /// edited on the draft directly by [`Self::on_command`].
    pub fn read(&self, draft: &mut SettingsDraft) -> Result<(), String> {
        draft.screen_share.exclude_wave_link = self.controls.is_checked(self.exclude_wave_link);
        Ok(())
    }

    /// Non-click notifications (list selection) for this page's controls.
    pub fn on_notify(&mut self, id: u16, notification: u16) {
        if id as ControlId == ID_SCREEN_SHARE_APP_LIST && notification == LBN_SELCHANGE {
            self.sync_excluded_actions();
        }
    }

    /// `WM_COMMAND` (`BN_CLICKED`) router. Returns `true` when the id belonged
    /// to this page. Maintenance actions never touch `draft`; the screen share
    /// list buttons edit it.
    pub fn on_command(
        &mut self,
        id: u16,
        owner: HWND,
        draft: &mut SettingsDraft,
        actions: &dyn AppActions,
    ) -> bool {
        let action = match id as ControlId {
            ID_INSTALL_DISCORD => IntegrationAction::InstallDiscordBridge,
            ID_INSTALL_BROADCAST => IntegrationAction::InstallNvidiaBroadcastBridge,
            ID_RESTORE_BROADCAST => IntegrationAction::RestoreNvidiaBroadcastBackup,
            ID_SCREEN_SHARE_ADD => {
                self.add_excluded_app(owner, draft, actions);
                return true;
            }
            ID_SCREEN_SHARE_REMOVE => {
                self.remove_excluded_app(draft);
                return true;
            }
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

    fn add_excluded_app(
        &mut self,
        owner: HWND,
        draft: &mut SettingsDraft,
        actions: &dyn AppActions,
    ) {
        let existing = draft.screen_share.excluded_apps.clone();
        let Some(picked) = actions.pick_screen_share_exclusion(owner, &existing) else {
            return;
        };
        let name = SettingsDraft::screen_share_app_name(&picked);
        // Adding an app that is already listed just selects it.
        draft.add_screen_share_exclusion(&name);
        self.populate_excluded(draft, Some(&name));
    }

    fn remove_excluded_app(&mut self, draft: &mut SettingsDraft) {
        let Some(index) = self.selected_excluded_index() else {
            return;
        };
        let name = self.excluded_names[index].clone();
        if !draft.remove_screen_share_exclusion(&name) {
            return;
        }
        // Keep a selection at the same position so Remove can be repeated.
        let next = draft
            .screen_share
            .excluded_apps
            .get(index.min(draft.screen_share.excluded_apps.len().saturating_sub(1)))
            .cloned();
        let remove_had_focus = unsafe { GetFocus() } == self.remove_excluded;
        self.populate_excluded(draft, next.as_deref());
        if remove_had_focus && self.selected_excluded_index().is_none() {
            // Remove is now disabled; keep keyboard focus on the card.
            unsafe {
                let _ = SetFocus(Some(self.add_excluded));
            }
        }
    }

    /// Rebuilds the list from the draft and selects `select` when present.
    fn populate_excluded(&mut self, draft: &SettingsDraft, select: Option<&str>) {
        unsafe {
            SendMessageW(
                self.excluded_list,
                LB_RESETCONTENT,
                Some(WPARAM(0)),
                Some(LPARAM(0)),
            );
        }
        self.excluded_names = draft.screen_share.excluded_apps.clone();
        for name in &self.excluded_names {
            let text: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
            unsafe {
                SendMessageW(
                    self.excluded_list,
                    LB_ADDSTRING,
                    Some(WPARAM(0)),
                    Some(LPARAM(text.as_ptr() as isize)),
                );
            }
        }
        if let Some(index) = select.and_then(|wanted| {
            self.excluded_names
                .iter()
                .position(|name| name.eq_ignore_ascii_case(wanted))
        }) {
            unsafe {
                SendMessageW(
                    self.excluded_list,
                    LB_SETCURSEL,
                    Some(WPARAM(index)),
                    Some(LPARAM(0)),
                );
            }
        }
        unsafe {
            // The empty-state hint is painted over the list after its own paint.
            let _ = InvalidateRect(Some(self.excluded_list), None, true);
        }
        self.sync_excluded_actions();
    }

    /// Remove acts on the selected app; Add stops at the list limit.
    fn sync_excluded_actions(&self) {
        let selected = self.selected_excluded_index().is_some();
        let room = self.excluded_names.len() < MAX_SCREEN_SHARE_EXCLUSIONS;
        unsafe {
            let _ = EnableWindow(self.remove_excluded, selected);
            let _ = EnableWindow(self.add_excluded, room);
        }
    }

    fn selected_excluded_index(&self) -> Option<usize> {
        let result = unsafe {
            SendMessageW(
                self.excluded_list,
                LB_GETCURSEL,
                Some(WPARAM(0)),
                Some(LPARAM(0)),
            )
        };
        let index = usize::try_from(result.0).ok()?;
        (index < self.excluded_names.len()).then_some(index)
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
            let _ = EnableWindow(self.restore, enabled);
        }
    }
}

/// Paints the excluded-app list frame (focus ring) and its empty-state hint.
unsafe extern "system" fn excluded_list_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    _refdata: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let _ = unsafe {
            RemoveWindowSubclass(
                hwnd,
                Some(excluded_list_subclass_proc),
                EXCLUDED_LIST_SUBCLASS_ID,
            )
        };
        return unsafe { DefSubclassProc(hwnd, msg, wp, lp) };
    }

    let result = unsafe { DefSubclassProc(hwnd, msg, wp, lp) };
    match msg {
        WM_SETFOCUS | WM_KILLFOCUS => {
            let _ = unsafe { InvalidateRect(Some(hwnd), None, true) };
        }
        WM_PAINT => {
            let hdc = unsafe { GetDC(Some(hwnd)) };
            if !hdc.is_invalid() {
                settings_list_paint::draw_list_chrome(hwnd, hdc, EXCLUDED_APPS_EMPTY);
                let _ = unsafe { ReleaseDC(Some(hwnd), hdc) };
            }
        }
        WM_PRINT | WM_PRINTCLIENT => {
            let hdc = HDC(wp.0 as *mut _);
            if !hdc.is_invalid() {
                settings_list_paint::draw_list_chrome(hwnd, hdc, EXCLUDED_APPS_EMPTY);
            }
        }
        _ => {}
    }
    result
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

#[cfg(test)]
mod tests {
    use super::*;

    fn bottom(card: Rect) -> i32 {
        card.y + card.h
    }

    #[test]
    fn cards_stack_in_one_column_inside_the_default_page() {
        // PAGE_HEIGHT in the settings shell is 788 logical pixels.
        assert!(bottom(SCREEN_SHARE_CARD) <= 788 - 16);
        assert!(bottom(DISCORD_CARD) + 16 <= BROADCAST_CARD.y);
        assert!(bottom(BROADCAST_CARD) + 16 <= SCREEN_SHARE_CARD.y);
        for card in CARDS {
            assert_eq!((card.x, card.w), (28, 714));
        }
    }

    #[test]
    fn screen_share_controls_sit_inside_their_card() {
        for control in [
            TOGGLE_BOUNDS,
            EXCLUDED_LIST_BOUNDS,
            ADD_BOUNDS,
            REMOVE_BOUNDS,
        ] {
            assert!(control.x >= SCREEN_SHARE_CARD.x + 24);
            assert!(control.x + control.w <= SCREEN_SHARE_CARD.x + SCREEN_SHARE_CARD.w - 24);
            assert!(control.y >= SCREEN_SHARE_CARD.y + 16);
            assert!(bottom(control) <= bottom(SCREEN_SHARE_CARD) - 16);
        }
    }
}
