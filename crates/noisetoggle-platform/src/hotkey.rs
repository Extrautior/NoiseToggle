use std::fmt;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{
    CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::PCWSTR;

use serde_json::Value;

use crate::hotkey_names::{DISPLAY_NAMES, PARSE_NAMES};

pub const HOTKEY_ID: i32 = 0x4E54;
pub const CLIP_STUDIO_OPEN_HOTKEY_ID: i32 = 0x4E56;
pub const CLIP_STUDIO_LATEST_HOTKEY_ID: i32 = 0x4E57;
pub const CLIP_STUDIO_QUICK_SHARE_HOTKEY_ID: i32 = 0x4E58;
pub const WM_HOTKEY: u32 = 0x0312;

/// Clip Studio sets this named event after atomically replacing
/// `hotkey-preferences.json`. NoiseToggle blocks on the event and never polls.
pub const CLIP_STUDIO_HOTKEYS_CHANGED_EVENT: &str =
    r"Local\NoiseToggle.ClipStudio.HotkeyPreferencesChanged";
/// Current state: signaled while the existing five-second game detector has a
/// rule active. This is a manual-reset event and can be opened while set.
pub const CLIP_STUDIO_GAME_RULE_ACTIVE_EVENT: &str = r"Local\NoiseToggle.ClipStudio.GameRuleActive";
/// Pulsed after every game-rule active/inactive transition. This auto-reset
/// companion lets Clip Studio block for changes without polling.
pub const CLIP_STUDIO_GAME_RULE_STATE_CHANGED_EVENT: &str =
    r"Local\NoiseToggle.ClipStudio.GameRuleStateChanged";

pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;
pub const MOD_NOREPEAT: u32 = 0x4000;

const VK_SHIFT: u32 = 0x10;
const VK_CONTROL: u32 = 0x11;
const VK_MENU: u32 = 0x12;
const VK_LWIN: u32 = 0x5B;
const VK_RWIN: u32 = 0x5C;
const VK_K: u32 = 0x4B;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotkeyDefinition {
    pub modifiers: u32,
    pub key: u32,
    pub display_text: String,
}

impl Default for HotkeyDefinition {
    fn default() -> Self {
        Self {
            modifiers: MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            key: VK_K,
            display_text: "Ctrl+Alt+K".to_owned(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct KeyEventArgs {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    pub modifiers: u32,
    pub key_code: u32,
}

impl HotkeyDefinition {
    /// Distinguishes an omitted hotkey from invalid input. Optional integrations
    /// use this so a blank value disables the hotkey without falling back to the
    /// application's Ctrl+Alt+K default.
    pub fn parse_optional(text: Option<&str>) -> Result<Option<Self>, String> {
        match text.map(str::trim).filter(|text| !text.is_empty()) {
            None => Ok(None),
            Some(text) => Self::try_parse(text).map(Some),
        }
    }

    pub fn try_parse(text: &str) -> Result<HotkeyDefinition, String> {
        let mut modifiers = MOD_NOREPEAT;
        let mut key: Option<u32> = None;
        for raw_part in text.split('+') {
            let part = raw_part.trim();
            if part.is_empty() {
                continue;
            }
            if part.eq_ignore_ascii_case("Ctrl") || part.eq_ignore_ascii_case("Control") {
                modifiers |= MOD_CONTROL;
            } else if part.eq_ignore_ascii_case("Alt") {
                modifiers |= MOD_ALT;
            } else if part.eq_ignore_ascii_case("Shift") {
                modifiers |= MOD_SHIFT;
            } else if part.eq_ignore_ascii_case("Win") || part.eq_ignore_ascii_case("Windows") {
                modifiers |= MOD_WIN;
            } else if let Some(parsed) = parse_key(part) {
                key = Some(parsed);
            }
        }

        let key = key.ok_or_else(|| format!("Hotkey '{text}' does not contain a key."))?;
        Ok(HotkeyDefinition {
            modifiers,
            key,
            display_text: text.to_owned(),
        })
    }

    pub fn from_key_event(e: &KeyEventArgs) -> Result<HotkeyDefinition, String> {
        let mut modifiers = MOD_NOREPEAT;
        let mut parts: Vec<String> = Vec::new();
        if e.control {
            modifiers |= MOD_CONTROL;
            parts.push("Ctrl".to_owned());
        }
        if e.alt {
            modifiers |= MOD_ALT;
            parts.push("Alt".to_owned());
        }
        if e.shift {
            modifiers |= MOD_SHIFT;
            parts.push("Shift".to_owned());
        }
        if (e.modifiers & VK_LWIN) == VK_LWIN || (e.modifiers & VK_RWIN) == VK_RWIN {
            modifiers |= MOD_WIN;
            parts.push("Win".to_owned());
        }

        let key = e.key_code;
        if key == VK_CONTROL
            || key == VK_MENU
            || key == VK_SHIFT
            || key == VK_LWIN
            || key == VK_RWIN
        {
            return Err("Press a normal key.".to_owned());
        }

        parts.push(display_name(key));
        Ok(HotkeyDefinition {
            modifiers,
            key,
            display_text: parts.join("+"),
        })
    }

    pub fn parse(text: Option<&str>) -> HotkeyDefinition {
        let Some(text) = text else {
            return HotkeyDefinition::default();
        };
        if text.trim().is_empty() {
            return HotkeyDefinition::default();
        }
        Self::try_parse(text).unwrap_or_default()
    }
}

/// The small, independently persisted preferences object shared with Clip
/// Studio. These values deliberately stay outside `settings.json`, preserving
/// the legacy NoiseToggle schema.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClipStudioHotkeyPreferences {
    pub open: Option<String>,
    pub latest: Option<String>,
    pub quick_share: Option<String>,
}

impl ClipStudioHotkeyPreferences {
    /// Canonical keys are `open`, `latest`, `quickShare`, and the optional
    /// `quickShareConfirmation`. Empty, null, or omitted hotkeys are disabled.
    /// `quickShareConfirmation` may be omitted or true; false is rejected so a
    /// preferences-file edit cannot weaken the confirmation contract.
    pub fn from_json(json: &str) -> Result<Self, String> {
        let root: Value = serde_json::from_str(json)
            .map_err(|error| format!("Invalid Clip Studio hotkey preferences: {error}"))?;
        let object = root
            .as_object()
            .ok_or_else(|| "Clip Studio hotkey preferences must be a JSON object.".to_owned())?;

        if let Some(confirmation) = object
            .get("quickShareConfirmation")
            .or_else(|| object.get("QuickShareConfirmation"))
            && confirmation != &Value::Bool(true)
        {
            return Err(
                "quickShareConfirmation must be true; quick sharing always requires explicit confirmation."
                    .to_owned(),
            );
        }

        Ok(Self {
            open: optional_hotkey(object, "open", "Open")?,
            latest: optional_hotkey(object, "latest", "Latest")?,
            quick_share: optional_hotkey(object, "quickShare", "QuickShare")?,
        })
    }
}

fn optional_hotkey(
    object: &serde_json::Map<String, Value>,
    canonical: &str,
    legacy_name: &str,
) -> Result<Option<String>, String> {
    let Some(value) = object.get(canonical).or_else(|| object.get(legacy_name)) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let text = value
        .as_str()
        .ok_or_else(|| format!("{canonical} must be a string or null."))?
        .trim();
    Ok((!text.is_empty()).then(|| text.to_owned()))
}

pub fn display_name(key: u32) -> String {
    let code = key as i32;
    DISPLAY_NAMES
        .iter()
        .find(|(value, _)| *value == code)
        .map(|(_, name)| (*name).to_owned())
        .unwrap_or_else(|| code.to_string())
}

fn parse_key(text: &str) -> Option<u32> {
    if let Ok(value) = text.parse::<i32>() {
        return Some(value as u32);
    }
    if text.contains(',') {
        let mut value: i32 = 0;
        for part in text.split(',') {
            value |= parse_key_name(part)?;
        }
        Some(value as u32)
    } else {
        parse_key_name(text).map(|value| value as u32)
    }
}

fn parse_key_name(text: &str) -> Option<i32> {
    let name = text.trim();
    PARSE_NAMES
        .iter()
        .find(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
        .map(|(_, value)| *value)
}

#[derive(Debug)]
pub struct RegisterError {
    pub code: i32,
    pub message: String,
}

impl fmt::Display for RegisterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RegisterError {}

pub struct GlobalHotkey {
    hwnd: HWND,
    disposed: bool,
    registered: Vec<(i32, HotkeyDefinition)>,
}

impl GlobalHotkey {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            disposed: false,
            registered: Vec::new(),
        }
    }

    pub fn register(&mut self, hotkey: &HotkeyDefinition) -> Result<(), RegisterError> {
        self.register_id(HOTKEY_ID, hotkey)
    }

    /// Registers an independently optional hotkey while retaining the existing
    /// Ctrl+Alt+K registration and all of its failure behavior.
    pub fn register_id(&mut self, id: i32, hotkey: &HotkeyDefinition) -> Result<(), RegisterError> {
        let previous = self
            .registered
            .iter()
            .find(|(registered_id, _)| *registered_id == id)
            .map(|(_, definition)| definition.clone());
        self.unregister_id(id);
        let result = unsafe {
            RegisterHotKey(
                Some(self.hwnd),
                id,
                HOT_KEY_MODIFIERS(hotkey.modifiers),
                hotkey.key,
            )
        };
        match result {
            Ok(()) => {
                self.registered.push((id, hotkey.clone()));
                Ok(())
            }
            Err(error) => {
                if let Some(previous) = previous {
                    let restored = unsafe {
                        RegisterHotKey(
                            Some(self.hwnd),
                            id,
                            HOT_KEY_MODIFIERS(previous.modifiers),
                            previous.key,
                        )
                    };
                    if restored.is_ok() {
                        self.registered.push((id, previous));
                    }
                }
                Err(RegisterError {
                    code: error.code().0 & 0xffff,
                    message: format!("Could not register hotkey {}.", hotkey.display_text),
                })
            }
        }
    }

    pub fn unregister_id(&mut self, id: i32) {
        let _ = unsafe { UnregisterHotKey(Some(self.hwnd), id) };
        self.registered
            .retain(|(registered_id, _)| *registered_id != id);
    }

    pub fn unregister(&mut self) {
        if !self.disposed {
            let ids: Vec<i32> = self
                .registered
                .iter()
                .map(|(registered_id, _)| *registered_id)
                .collect();
            for id in ids {
                self.unregister_id(id);
            }
        }
    }

    pub fn on_message<F: FnOnce()>(&self, msg: u32, pressed: F) -> bool {
        if msg == WM_HOTKEY {
            pressed();
            true
        } else {
            false
        }
    }

    pub fn dispose(&mut self) {
        if self.disposed {
            return;
        }
        self.unregister();
        self.disposed = true;
    }
}

/// Waits on the Clip Studio preferences event and posts a window message
/// for every save. The worker blocks in the OS, so no timer or polling loop is
/// introduced. Thread lifetime follows the process lifetime.
pub fn watch_clip_studio_hotkey_changes(hwnd: HWND, message: u32) -> Result<(), String> {
    let raw_hwnd = hwnd.0 as isize;
    let event = create_named_event(CLIP_STUDIO_HOTKEYS_CHANGED_EVENT, false, false)?;
    let raw_event = event.0 as usize;
    let result = std::thread::Builder::new()
        .name("NoiseToggle Clip Studio hotkeys".to_owned())
        .spawn(move || {
            let event = windows::Win32::Foundation::HANDLE(raw_event as *mut std::ffi::c_void);

            unsafe {
                while WaitForSingleObject(event, INFINITE)
                    == windows::Win32::Foundation::WAIT_OBJECT_0
                {
                    let _ = PostMessageW(
                        Some(HWND(raw_hwnd as *mut std::ffi::c_void)),
                        message,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
                let _ = CloseHandle(event);
            }
        })
        .map(|_| ())
        .map_err(|error| format!("Could not start Clip Studio hotkey watcher: {error}"));
    if result.is_err() {
        let _ = unsafe { CloseHandle(event) };
    }
    result
}

/// Read-only Windows signal for Clip Studio's queue/ask behavior. Both events
/// use `Local\` names and carry no permission or game contents. The app's UI
/// thread updates this handle from the existing game-detection status events.
pub struct ClipStudioGameRuleSignal {
    active_event: windows::Win32::Foundation::HANDLE,
    changed_event: windows::Win32::Foundation::HANDLE,
    active: bool,
}

impl ClipStudioGameRuleSignal {
    pub fn new() -> Result<Self, String> {
        Self::new_named(
            CLIP_STUDIO_GAME_RULE_ACTIVE_EVENT,
            CLIP_STUDIO_GAME_RULE_STATE_CHANGED_EVENT,
        )
    }

    fn new_named(active_name: &str, changed_name: &str) -> Result<Self, String> {
        let active_event = create_named_event(active_name, true, false)?;
        let changed_event = match create_named_event(changed_name, false, false) {
            Ok(event) => event,
            Err(error) => {
                let _ = unsafe { CloseHandle(active_event) };
                return Err(error);
            }
        };
        let _ = unsafe { ResetEvent(active_event) };
        Ok(Self {
            active_event,
            changed_event,
            active: false,
        })
    }

    pub fn set_active(&mut self, active: bool) {
        if self.active == active {
            return;
        }
        self.active = active;
        unsafe {
            if active {
                let _ = SetEvent(self.active_event);
            } else {
                let _ = ResetEvent(self.active_event);
            }
            let _ = SetEvent(self.changed_event);
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }
}

impl Drop for ClipStudioGameRuleSignal {
    fn drop(&mut self) {
        unsafe {
            let _ = ResetEvent(self.active_event);
            let _ = SetEvent(self.changed_event);
            let _ = CloseHandle(self.active_event);
            let _ = CloseHandle(self.changed_event);
        }
    }
}

fn create_named_event(
    name: &str,
    manual_reset: bool,
    initial_state: bool,
) -> Result<windows::Win32::Foundation::HANDLE, String> {
    let wide_name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    unsafe {
        CreateEventW(
            None,
            manual_reset,
            initial_state,
            PCWSTR(wide_name.as_ptr()),
        )
    }
    .map_err(|error| format!("Could not create Clip Studio event '{name}': {error}"))
}

impl Drop for GlobalHotkey {
    fn drop(&mut self) {
        self.dispose();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use windows::Win32::Foundation::WAIT_TIMEOUT;
    use windows::Win32::System::Threading::{OpenEventW, SYNCHRONIZATION_SYNCHRONIZE};

    fn open_event(name: &str) -> windows::Win32::Foundation::HANDLE {
        let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        unsafe {
            OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(name.as_ptr()))
                .expect("open test event")
        }
    }

    #[test]
    fn parses_default_and_case_insensitive_flags() {
        assert_eq!(HotkeyDefinition::parse(None), HotkeyDefinition::default());
        let parsed = HotkeyDefinition::parse(Some(" ctrl + alt + k "));
        assert_eq!(parsed.modifiers, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT);
        assert_eq!(parsed.key, VK_K);
        assert_eq!(parsed.display_text, " ctrl + alt + k ");
    }

    #[test]
    fn parses_numeric_and_comma_separated_names() {
        let parsed = HotkeyDefinition::parse(Some("Shift+75"));
        assert_eq!(parsed.modifiers, MOD_SHIFT | MOD_NOREPEAT);
        assert_eq!(parsed.key, 75);
        let parsed = HotkeyDefinition::parse(Some("Control, Alt"));
        assert_eq!(parsed.key, 0x60000);
        assert_eq!(
            HotkeyDefinition::parse(Some("A, 2")),
            HotkeyDefinition::default()
        );
    }

    #[test]
    fn optional_hotkey_remains_disabled_instead_of_using_the_application_default() {
        assert_eq!(HotkeyDefinition::parse_optional(None), Ok(None));
        assert_eq!(HotkeyDefinition::parse_optional(Some("  ")), Ok(None));
        assert_eq!(
            HotkeyDefinition::parse_optional(Some("Ctrl+Shift+A"))
                .expect("valid optional hotkey")
                .expect("configured hotkey")
                .key,
            0x41
        );
        assert!(HotkeyDefinition::parse_optional(Some("Ctrl+Alt+")).is_err());
    }

    #[test]
    fn clip_studio_preferences_are_separate_and_optional() {
        let preferences = ClipStudioHotkeyPreferences::from_json(
            r#"{
                "open": "Ctrl+Alt+1",
                "latest": "",
                "quickShare": "Ctrl+Alt+3",
                "quickShareConfirmation": true
            }"#,
        )
        .expect("valid preferences");

        assert_eq!(preferences.open.as_deref(), Some("Ctrl+Alt+1"));
        assert_eq!(preferences.latest, None);
        assert_eq!(preferences.quick_share.as_deref(), Some("Ctrl+Alt+3"));
    }

    #[test]
    fn clip_studio_preferences_cannot_disable_quick_share_confirmation() {
        let error = ClipStudioHotkeyPreferences::from_json(
            r#"{"quickShare": "Ctrl+Alt+3", "quickShareConfirmation": false}"#,
        )
        .expect_err("confirmation must remain mandatory");

        assert!(error.contains("always requires explicit confirmation"));
    }

    #[test]
    fn game_rule_signal_exposes_state_and_pulses_transitions() {
        let suffix = format!("{}", std::process::id());
        let active_name = format!(r"Local\NoiseToggle.Test.GameRuleActive.{suffix}");
        let changed_name = format!(r"Local\NoiseToggle.Test.GameRuleChanged.{suffix}");
        let mut signal = ClipStudioGameRuleSignal::new_named(&active_name, &changed_name)
            .expect("game-rule signal");
        let active = open_event(&active_name);
        let changed = open_event(&changed_name);

        unsafe {
            assert_eq!(WaitForSingleObject(active, 0), WAIT_TIMEOUT);
        }
        signal.set_active(true);
        unsafe {
            assert_eq!(
                WaitForSingleObject(active, 0),
                windows::Win32::Foundation::WAIT_OBJECT_0
            );
            assert_eq!(
                WaitForSingleObject(changed, 0),
                windows::Win32::Foundation::WAIT_OBJECT_0
            );
            assert_eq!(WaitForSingleObject(changed, 0), WAIT_TIMEOUT);
        }
        signal.set_active(false);
        unsafe {
            assert_eq!(WaitForSingleObject(active, 0), WAIT_TIMEOUT);
            assert_eq!(
                WaitForSingleObject(changed, 0),
                windows::Win32::Foundation::WAIT_OBJECT_0
            );
            let _ = CloseHandle(active);
            let _ = CloseHandle(changed);
        }
    }
}
