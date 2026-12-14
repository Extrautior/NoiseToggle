//! Native App rules page. The shell paints the card surfaces and status strip;
//! this module owns the page controls, rule editor and saved-rule list.

use crate::settings_apps::AppsPageGeometry;
pub(crate) use crate::settings_apps::{CARDS, DIVIDERS};
use crate::settings_controls::{ControlId, SettingsControls, get_text, set_text};
use crate::settings_general::{Rect, palette, scale};
use crate::settings_list_paint;
use noisetoggle_config::{GameRule, WaveLinkSettings, ordinal_ignore_case_eq};
use noisetoggle_core::settings_draft::{RULE_ACTION_LABELS, SettingsDraft};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE, DrawTextW, GetDC, HDC, HFONT, HGDIOBJ, InvalidateRect,
    ReleaseDC, RestoreDC, SaveDC, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, GWLP_ID, GetClientRect, GetWindowTextLengthW, LB_ADDSTRING, LB_GETCURSEL,
    LB_RESETCONTENT, LB_SETCURSEL, LB_SETITEMHEIGHT, LBS_HASSTRINGS, LBS_NOINTEGRALHEIGHT,
    LBS_NOTIFY, LBS_OWNERDRAWFIXED, SendMessageW, SetWindowLongPtrW, SetWindowTextW,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_GETFONT, WM_KILLFOCUS, WM_NCDESTROY, WM_PAINT, WM_PRINT,
    WM_PRINTCLIENT, WM_SETFOCUS, WM_SETFONT, WS_CHILD, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};
use windows::core::{PCWSTR, w};

const BN_CLICKED: u16 = 0;
const LBN_SELCHANGE: u16 = 1;
const ID_AUTO_SWITCH: u16 = 2101;
const ID_RULE_LIST: u16 = 2102;
const ID_REMOVE: u16 = 2103;
const ID_ADD_RUNNING: u16 = 2104;
const ID_SCAN: u16 = 2105;
const ID_PROCESS: u16 = 2106;
const ID_ACTION: u16 = 2107;
const ID_ADD_UPDATE: u16 = 2108;
pub(crate) const ID_EDIT: u16 = 2109;
const PROCESS_CUE_SUBCLASS_ID: usize = 0x4e54;
const RULE_LIST_SUBCLASS_ID: usize = 0x4e55;

pub trait AppActions {
    fn running_process(&self, owner: HWND) -> Option<GameRule>;
    fn scan_games(&self, owner: HWND, existing: &[GameRule]) -> Vec<GameRule>;
    fn format_hotkey(
        &self,
        vk: u32,
        ctrl: bool,
        alt: bool,
        shift: bool,
        win: bool,
    ) -> Result<String, String>;

    /// Shows the real Wave Link HUD with the settings currently being edited.
    /// This preview must not apply or persist anything; hosts that cannot
    /// preview inherit this no-op.
    fn preview_hud(&self, _draft: &WaveLinkSettings) {}

    /// Picks a running app to leave out of Discord screen-share audio and
    /// returns its process name. `existing` holds the names already listed
    /// (without ".exe"). Hosts without a dedicated picker fall back to the
    /// app-rule picker.
    fn pick_screen_share_exclusion(&self, owner: HWND, _existing: &[String]) -> Option<String> {
        self.running_process(owner).map(|rule| rule.process_name)
    }
}

pub struct AppsPage {
    controls: SettingsControls,
    auto_switch: HWND,
    rule_list: HWND,
    rule_process_names: Vec<String>,
    process_box: HWND,
    action_box: HWND,
    edit_button: HWND,
    remove_button: HWND,
}

fn r(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

pub(crate) fn page_rect(value: crate::settings_apps::Rect) -> Rect {
    r(value.at.x, value.at.y, value.size.w, value.size.h)
}

impl AppsPage {
    pub fn new(parent: HWND, draft: &SettingsDraft) -> Self {
        let dpi = match unsafe { GetDpiForWindow(parent) } {
            0 => 96,
            d => d,
        };
        let mut controls = SettingsControls::new(parent, dpi);
        controls.label_styled(
            AppsPageGeometry::AUTO_SWITCH_TITLE,
            page_rect(AppsPageGeometry::AUTO_SWITCH_TITLE_BOUNDS),
            11.0,
            true,
            false,
        );
        controls.label_styled(
            AppsPageGeometry::AUTO_SWITCH_HINT,
            page_rect(AppsPageGeometry::AUTO_SWITCH_HINT_BOUNDS),
            9.0,
            false,
            true,
        );
        let auto_switch = controls.checkbox(
            ID_AUTO_SWITCH as i32,
            AppsPageGeometry::AUTO_SWITCH_TITLE,
            page_rect(AppsPageGeometry::AUTO_SWITCH_TOGGLE_BOUNDS),
            draft.auto_switch_for_games,
        );
        controls.label_styled(
            AppsPageGeometry::RULES_TITLE,
            r(52, 272, 300, 22),
            11.0,
            true,
            false,
        );
        let rule_list = create_listbox(
            parent,
            ID_RULE_LIST as i32,
            r(52, 300, 472, 166).at_dpi(dpi),
            dpi,
            controls.font(),
        );
        let list_name: Vec<u16> = AppsPageGeometry::RULES_TITLE
            .encode_utf16()
            .chain(Some(0))
            .collect();
        unsafe {
            let _ = SetWindowTextW(rule_list, PCWSTR(list_name.as_ptr()));
            let _ = SetWindowSubclass(
                rule_list,
                Some(rule_list_subclass_proc),
                RULE_LIST_SUBCLASS_ID,
                0,
            );
        }
        let edit_button = controls.push_button(
            ID_EDIT as i32,
            AppsPageGeometry::EDIT_LABEL,
            r(544, 300, 166, 30),
            false,
        );
        let remove_button = controls.push_button(
            ID_REMOVE as i32,
            AppsPageGeometry::REMOVE_LABEL,
            r(544, 338, 166, 30),
            false,
        );
        controls.push_button(
            ID_ADD_RUNNING as i32,
            AppsPageGeometry::RUNNING_LABEL,
            r(544, 376, 166, 30),
            false,
        );
        controls.push_button(
            ID_SCAN as i32,
            AppsPageGeometry::SCAN_LABEL,
            r(544, 414, 166, 30),
            false,
        );
        controls.label_styled(
            AppsPageGeometry::PROCESS_LABEL,
            r(52, 478, 200, 18),
            8.5,
            true,
            true,
        );
        let process_box = controls.edit(
            ID_PROCESS as i32,
            &draft.process_name,
            r(52, 502, 200, 36),
            false,
        );
        unsafe {
            let _ = SetWindowSubclass(
                process_box,
                Some(process_edit_subclass_proc),
                PROCESS_CUE_SUBCLASS_ID,
                0,
            );
        }
        controls.label_styled(
            AppsPageGeometry::ACTION_LABEL,
            r(260, 478, 276, 18),
            8.5,
            true,
            true,
        );
        let action_box = controls.combo(ID_ACTION as i32, r(260, 502, 276, 36));
        for label in RULE_ACTION_LABELS {
            controls.add_combo_item(action_box, label);
        }
        controls.select_combo(
            action_box,
            draft.action_index.min(RULE_ACTION_LABELS.len() - 1),
        );
        controls.push_button(
            ID_ADD_UPDATE as i32,
            AppsPageGeometry::UPDATE_LABEL,
            r(544, 502, 166, 36),
            true,
        );
        let mut page = Self {
            controls,
            auto_switch,
            rule_list,
            rule_process_names: Vec::new(),
            process_box,
            action_box,
            edit_button,
            remove_button,
        };
        page.populate_rule_list(draft);
        page.sync_context_actions();
        page
    }

    pub fn read(&self, draft: &mut SettingsDraft) -> Result<(), String> {
        self.sync_fields(draft);
        draft.auto_switch_for_games = self.controls.is_checked(self.auto_switch);
        Ok(())
    }

    /// Current persisted-editor state for the shared Settings status strip.
    pub fn auto_switch_enabled(&self) -> bool {
        self.controls.is_checked(self.auto_switch)
    }

    pub fn on_command(
        &mut self,
        id: u16,
        notification: u16,
        owner: HWND,
        draft: &mut SettingsDraft,
        actions: &dyn AppActions,
    ) {
        match (id, notification) {
            (ID_ADD_UPDATE, BN_CLICKED) => {
                self.sync_fields(draft);
                if draft.add_from_fields() {
                    let process_name = draft.process_name.clone();
                    self.refresh_rule_list(draft);
                    draft.process_name = process_name;
                    set_text(self.process_box, &draft.process_name);
                }
            }
            (ID_EDIT, BN_CLICKED) => {
                if let Some(i) = list_selected(self.rule_list)
                    && let Some(rule) = draft.rules.get(i).cloned()
                {
                    self.apply_selected_rule(draft, &rule);
                }
            }
            (ID_REMOVE, BN_CLICKED) => {
                if let Some(i) = list_selected(self.rule_list)
                    && let Some(rule) = draft.rules.get(i).cloned()
                    && draft.remove(&rule.process_name)
                {
                    self.refresh_rule_list(draft);
                }
            }
            (ID_ADD_RUNNING, BN_CLICKED) => {
                if let Some(rule) = actions.running_process(owner) {
                    let process_name = rule.process_name.clone();
                    draft.add_or_update(rule);
                    self.refresh_rule_list(draft);
                    draft.process_name = process_name;
                    set_text(self.process_box, &draft.process_name);
                }
            }
            (ID_SCAN, BN_CLICKED) => {
                for rule in actions.scan_games(owner, &draft.rules) {
                    let process_name = rule.process_name.clone();
                    draft.add_or_update(rule);
                    self.refresh_rule_list(draft);
                    draft.process_name = process_name;
                    set_text(self.process_box, &draft.process_name);
                }
            }
            (ID_RULE_LIST, LBN_SELCHANGE) => {
                if let Some(i) = list_selected(self.rule_list)
                    && let Some(rule) = draft.rules.get(i).cloned()
                {
                    self.apply_selected_rule(draft, &rule);
                }
            }
            _ => {}
        }
        self.sync_context_actions();
    }

    /// Edit and Remove act on the selected rule only.
    fn sync_context_actions(&self) {
        let selected = self.selected_list_index().is_some();
        unsafe {
            let _ = EnableWindow(self.edit_button, selected);
            let _ = EnableWindow(self.remove_button, selected);
        }
    }

    fn sync_fields(&self, draft: &mut SettingsDraft) {
        draft.process_name = get_text(self.process_box);
        if let Some(i) = self.controls.selected_combo(self.action_box) {
            draft.action_index = i.min(RULE_ACTION_LABELS.len() - 1);
        }
    }

    fn apply_selected_rule(&self, draft: &mut SettingsDraft, rule: &GameRule) {
        draft.select_rule(rule);
        set_text(self.process_box, &draft.process_name);
        self.controls.select_combo(
            self.action_box,
            draft.action_index.min(RULE_ACTION_LABELS.len() - 1),
        );
    }

    fn refresh_rule_list(&mut self, draft: &mut SettingsDraft) {
        if let Some(rule) = self.populate_rule_list(draft) {
            self.apply_selected_rule(draft, &rule);
        }
    }

    fn populate_rule_list(&mut self, draft: &SettingsDraft) -> Option<GameRule> {
        let selected_process = self
            .selected_list_index()
            .and_then(|index| self.rule_process_names.get(index).cloned());
        unsafe {
            SendMessageW(
                self.rule_list,
                LB_RESETCONTENT,
                Some(WPARAM(0)),
                Some(LPARAM(0)),
            );
        }
        self.rule_process_names.clear();
        for rule in &draft.rules {
            // Two lines: the process is primary, the behaviour is muted.
            let label = format!("{}\n{}", rule.process_name, rule.action_text());
            let text: Vec<u16> = label.encode_utf16().chain(Some(0)).collect();
            unsafe {
                SendMessageW(
                    self.rule_list,
                    LB_ADDSTRING,
                    Some(WPARAM(0)),
                    Some(LPARAM(text.as_ptr() as isize)),
                );
            }
            self.rule_process_names.push(rule.process_name.clone());
        }

        let selected_process = selected_process?;
        let selected_index = retained_process_index(&self.rule_process_names, &selected_process)?;
        unsafe {
            SendMessageW(
                self.rule_list,
                LB_SETCURSEL,
                Some(WPARAM(selected_index)),
                Some(LPARAM(0)),
            );
        }
        draft.rules.get(selected_index).cloned()
    }

    fn selected_list_index(&self) -> Option<usize> {
        let index = list_selected(self.rule_list)?;
        self.rule_process_names.get(index)?;
        Some(index)
    }
}

fn list_selected(listbox: HWND) -> Option<usize> {
    let result = unsafe { SendMessageW(listbox, LB_GETCURSEL, Some(WPARAM(0)), Some(LPARAM(0))) };
    if result.0 < 0 {
        None
    } else {
        Some(result.0 as usize)
    }
}

fn retained_process_index(process_names: &[String], selected_process: &str) -> Option<usize> {
    process_names
        .iter()
        .rposition(|process_name| ordinal_ignore_case_eq(process_name, selected_process))
}

fn create_listbox(parent: HWND, id: ControlId, rect: Rect, dpi: u32, font: HFONT) -> HWND {
    create_settings_listbox(parent, id, rect, dpi, font, 48)
}

/// Owner-drawn settings list (`settings_list_paint` rows) with `row_height`
/// logical pixels per row. `rect` is already in physical pixels.
pub(crate) fn create_settings_listbox(
    parent: HWND,
    id: ControlId,
    rect: Rect,
    dpi: u32,
    font: HFONT,
    row_height: i32,
) -> HWND {
    let style = WS_CHILD
        | WS_VISIBLE
        | WS_TABSTOP
        | WS_VSCROLL
        | WINDOW_STYLE(
            (LBS_NOTIFY | LBS_HASSTRINGS | LBS_NOINTEGRALHEIGHT | LBS_OWNERDRAWFIXED) as u32,
        );
    unsafe {
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("LISTBOX"),
            w!(""),
            style,
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            Some(parent),
            None,
            None,
            None,
        )
        .unwrap_or_default();
        if hwnd == HWND::default() {
            return hwnd;
        }
        SetWindowLongPtrW(hwnd, GWLP_ID, id as isize);
        let row_height = scale(row_height, dpi);
        let _ = SendMessageW(
            hwnd,
            LB_SETITEMHEIGHT,
            Some(WPARAM(0)),
            Some(LPARAM(row_height as isize)),
        );
        SendMessageW(
            hwnd,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
        hwnd
    }
}

unsafe extern "system" fn process_edit_subclass_proc(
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
                Some(process_edit_subclass_proc),
                PROCESS_CUE_SUBCLASS_ID,
            )
        };
        return unsafe { DefSubclassProc(hwnd, msg, wp, lp) };
    }

    let result = unsafe { DefSubclassProc(hwnd, msg, wp, lp) };
    match msg {
        WM_SETFOCUS | WM_KILLFOCUS => {
            let _ = unsafe { InvalidateRect(Some(hwnd), None, true) };
        }
        WM_PAINT if process_cue_visible(hwnd) => {
            let hdc = unsafe { GetDC(Some(hwnd)) };
            if !hdc.is_invalid() {
                unsafe { draw_process_cue(hwnd, hdc) };
                let _ = unsafe { ReleaseDC(Some(hwnd), hdc) };
            }
        }
        WM_PRINT | WM_PRINTCLIENT if process_cue_visible(hwnd) => {
            let hdc = HDC(wp.0 as *mut _);
            if !hdc.is_invalid() {
                unsafe { draw_process_cue(hwnd, hdc) };
            }
        }
        _ => {}
    }
    result
}

unsafe extern "system" fn rule_list_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    _refdata: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let _ = unsafe {
            RemoveWindowSubclass(hwnd, Some(rule_list_subclass_proc), RULE_LIST_SUBCLASS_ID)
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
                settings_list_paint::draw_list_chrome(hwnd, hdc, AppsPageGeometry::EMPTY_RULES);
                let _ = unsafe { ReleaseDC(Some(hwnd), hdc) };
            }
        }
        WM_PRINT | WM_PRINTCLIENT => {
            let hdc = HDC(wp.0 as *mut _);
            if !hdc.is_invalid() {
                settings_list_paint::draw_list_chrome(hwnd, hdc, AppsPageGeometry::EMPTY_RULES);
            }
        }
        _ => {}
    }
    result
}

fn process_cue_visible(hwnd: HWND) -> bool {
    unsafe { GetFocus() != hwnd && GetWindowTextLengthW(hwnd) == 0 }
}

unsafe fn draw_process_cue(hwnd: HWND, hdc: HDC) {
    let mut bounds = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut bounds) }.is_err() {
        return;
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    bounds.left += scaled_cue_inset(8, dpi);
    bounds.top += scaled_cue_inset(6, dpi);
    bounds.right -= scaled_cue_inset(4, dpi);
    bounds.bottom -= scaled_cue_inset(3, dpi);
    if bounds.right <= bounds.left || bounds.bottom <= bounds.top {
        return;
    }

    let saved = unsafe { SaveDC(hdc) };
    if saved == 0 {
        return;
    }
    let font = HFONT(
        unsafe { SendMessageW(hwnd, WM_GETFONT, Some(WPARAM(0)), Some(LPARAM(0))) }.0 as *mut _,
    );
    unsafe {
        if !font.is_invalid() {
            SelectObject(hdc, HGDIOBJ(font.0));
        }
        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextColor(hdc, cue_text_color());
        let mut text: Vec<u16> = AppsPageGeometry::PROCESS_PLACEHOLDER
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let flags = DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS;
        let _ = DrawTextW(hdc, &mut text, &mut bounds, flags);
        let _ = RestoreDC(hdc, saved);
    }
}

fn scaled_cue_inset(value: i32, dpi: u32) -> i32 {
    ((i64::from(value) * i64::from(dpi) + 48) / 96) as i32
}

fn cue_text_color() -> COLORREF {
    let color = palette::SECONDARY_TEXT;
    COLORREF(color.0 as u32 | ((color.1 as u32) << 8) | ((color.2 as u32) << 16))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_selection_uses_ordinal_case_insensitive_process_identity() {
        let process_names = vec!["alpha.exe".to_owned(), "beta.exe".to_owned()];

        assert_eq!(retained_process_index(&process_names, "ALPHA.EXE"), Some(0));
        assert_eq!(retained_process_index(&process_names, "gamma.exe"), None);
    }
}
