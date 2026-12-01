//! General settings tab (NoiseToggle/SettingsForm.cs:136-158) and shared page types.
//!
//! Coordinates are parent-page local. The settings shell paints the two card
//! surfaces and the status strip. This page owns the native labels, hotkey
//! edit and startup switch.

use std::rc::Rc;

use noisetoggle_core::settings_draft::SettingsDraft;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetKeyState};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    EN_CHANGE, GetParent, SendMessageW, WM_CHAR, WM_COMMAND, WM_KEYDOWN, WM_SETTEXT, WM_SYSCHAR,
    WM_SYSKEYDOWN,
};

use crate::settings_controls::{ControlId, SettingsControls, get_text, set_text};

use crate::settings_apps_native::AppActions;
use crate::settings_general::rect;

pub const ID_HOTKEY: ControlId = 2001;
pub const ID_STARTUP: ControlId = 2002;
pub const ID_ICUE: ControlId = 2003;
const SUBCLASS_ID: usize = 1;
pub(crate) const DEFAULT_HOTKEY: &str = "Ctrl+Alt+K";

/// Generic key event independent of noisetoggle-platform.
#[derive(Clone, Copy, Debug)]
pub struct KeyboardEvent {
    pub vk: u32,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
}

impl KeyboardEvent {
    pub fn is_modifier_only(self) -> bool {
        matches!(self.vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C)
    }
}

struct CaptureState {
    actions: Rc<dyn AppActions>,
    edit: HWND,
    error: HWND,
}

pub struct GeneralPage {
    controls: SettingsControls,
    actions: Rc<dyn AppActions>,
    hotkey_box: HWND,
    startup_toggle: HWND,
    icue_toggle: HWND,
    error_label: HWND,
    capture: *mut CaptureState,
}

fn key_down(vk: i32) -> bool {
    unsafe { ((GetKeyState(vk) as u16) & 0x8000) != 0 }
}

fn capture_hotkey(
    actions: &dyn AppActions,
    edit: HWND,
    error: HWND,
    event: KeyboardEvent,
) -> Result<(), String> {
    if event.is_modifier_only() {
        let message = "Press a normal key.".to_string();
        set_text(error, &message);
        return Err(message);
    }
    match actions.format_hotkey(event.vk, event.ctrl, event.alt, event.shift, event.win) {
        Ok(text) => {
            set_text(edit, &text);
            set_text(error, "");
            Ok(())
        }
        Err(message) => {
            set_text(error, &message);
            Err(message)
        }
    }
}

unsafe extern "system" fn hotkey_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    refdata: usize,
) -> LRESULT {
    if msg == WM_CHAR || msg == WM_SYSCHAR {
        return LRESULT(0);
    }
    if msg == WM_SETTEXT {
        // A read-only EDIT does not raise EN_CHANGE for a programmatic update,
        // including the hotkey capture path. Notify the parent explicitly so
        // Apply's enabled state and validation stay accurate.
        let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        let parent = unsafe { GetParent(hwnd) }.unwrap_or_default();
        if !parent.is_invalid() {
            let command = ((EN_CHANGE as usize) << 16) | (ID_HOTKEY as usize & 0xFFFF);
            unsafe {
                SendMessageW(
                    parent,
                    WM_COMMAND,
                    Some(WPARAM(command)),
                    Some(LPARAM(hwnd.0 as isize)),
                );
            }
        }
        return result;
    }
    if (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN) && refdata != 0 {
        let event = KeyboardEvent {
            vk: wparam.0 as u32,
            ctrl: key_down(0x11),
            alt: key_down(0x12),
            shift: key_down(0x10),
            win: key_down(0x5B) || key_down(0x5C),
        };
        let state = unsafe { &*(refdata as *const CaptureState) };
        let _ = capture_hotkey(&*state.actions, state.edit, state.error, event);
        return LRESULT(0);
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

impl GeneralPage {
    pub fn new(
        parent: HWND,
        draft: &SettingsDraft,
        actions: Rc<dyn AppActions>,
        error_label: HWND,
    ) -> Self {
        let dpi = unsafe { GetDpiForWindow(parent) };
        let dpi = if dpi == 0 { 96 } else { dpi };
        let mut controls = SettingsControls::new(parent, dpi);

        controls.label_styled("Global hotkey", rect(52, 188, 240, 22), 11.0, true, false);
        controls.label_styled(
            "Click the field, then press any key combination.",
            rect(52, 212, 380, 20),
            9.0,
            false,
            true,
        );
        let initial = if draft.hotkey.trim().is_empty() {
            DEFAULT_HOTKEY
        } else {
            draft.hotkey.as_str()
        };
        let hotkey_box = controls.edit(ID_HOTKEY, initial, rect(472, 196, 246, 36), true);
        controls.label_styled(
            "Start with Windows",
            rect(52, 292, 240, 22),
            11.0,
            true,
            false,
        );
        controls.label_styled(
            "Keep NoiseToggle available in the system tray after sign-in.",
            rect(52, 316, 560, 20),
            9.0,
            false,
            true,
        );
        let startup_toggle = controls.checkbox(
            ID_STARTUP,
            "Start with Windows",
            rect(672, 305, 46, 26),
            draft.start_with_windows,
        );
        controls.label_styled(
            "Use iCUE for NVIDIA noise removal",
            rect(52, 392, 460, 22),
            11.0,
            true,
            false,
        );
        controls.label_styled(
            "Send Broadcast noise removal through Corsair iCUE.",
            rect(52, 416, 560, 20),
            9.0,
            false,
            true,
        );
        let icue_toggle = controls.checkbox(
            ID_ICUE,
            "Use iCUE for NVIDIA noise removal",
            rect(672, 405, 46, 26),
            draft.use_icue_broadcast,
        );
        controls.label_styled(
            "Available when no app rule is active and the provider is available.",
            rect(52, 440, 600, 18),
            8.5,
            false,
            true,
        );
        let state = Box::new(CaptureState {
            actions: actions.clone(),
            edit: hotkey_box,
            error: error_label,
        });
        let capture = Box::into_raw(state);
        unsafe {
            let _ = SetWindowSubclass(
                hotkey_box,
                Some(hotkey_subclass_proc),
                SUBCLASS_ID,
                capture as usize,
            );
        }

        Self {
            controls,
            actions,
            hotkey_box,
            startup_toggle,
            icue_toggle,
            error_label,
            capture,
        }
    }

    /// Mirrors the tray's iCUE gating: the preference can be edited only while
    /// no app rule is active and the provider is available.
    pub fn set_icue_enabled(&self, enabled: bool) {
        unsafe {
            let _ = EnableWindow(self.icue_toggle, enabled);
        }
    }

    pub fn set_hotkey_capture(&self, event: KeyboardEvent) -> Result<(), String> {
        capture_hotkey(&*self.actions, self.hotkey_box, self.error_label, event)
    }

    pub fn read(&self, draft: &mut SettingsDraft) -> Result<(), String> {
        let mut hotkey = get_text(self.hotkey_box);
        if hotkey.trim().is_empty() {
            hotkey = DEFAULT_HOTKEY.to_string();
        }
        draft.hotkey = hotkey;
        draft.start_with_windows = self.controls.is_checked(self.startup_toggle);
        draft.use_icue_broadcast = self.controls.is_checked(self.icue_toggle);
        Ok(())
    }
}

impl Drop for GeneralPage {
    fn drop(&mut self) {
        unsafe {
            let _ = RemoveWindowSubclass(self.hotkey_box, Some(hotkey_subclass_proc), SUBCLASS_ID);
        }
        if !self.capture.is_null() {
            unsafe {
                drop(Box::from_raw(self.capture));
            }
        }
    }
}
