//! Data-only port of `TrayAppContext` menu construction (upstream v0.1.19, f85298).
//! No HWND, NotifyIcon, timers or callbacks: host/rendering lives elsewhere.
//!
//! The redesign keeps the same [`Action`] values the desktop dispatches, but
//! groups the menu: status rows, quick actions, persistent switches, an
//! "Integrations" submenu and Exit. The submenu labels and actions come from
//! [`crate::settings_integrations::IntegrationAction`] so the tray and the
//! Settings page cannot drift apart.

pub const STATUS_CLIP_UTF16: usize = 55;
pub const STATUS_ELLIPSIS: &str = "...";
pub const TOOLTIP_CLIP_UTF16: usize = 63;
pub const WAVE_LINK_STARTING: &str = "Wave Link wheel: starting...";
pub const TRAY_TOOLTIP: &str = "NoiseToggle";
pub const INTEGRATIONS_LABEL: &str = "Integrations";
pub const CLIP_STUDIO_LABEL: &str = "Open Clip Studio";
pub const CLIP_STUDIO_GET_LABEL: &str = "Get Clip Studio\u{2026}";
pub const INSTALL_UPDATE_LABEL: &str = "Install update and restart";

#[cfg(windows)]
use crate::settings_integrations::IntegrationAction;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    ToggleNow,
    ShowWaveLinkHud,
    ShowSettings,
    OpenClipStudio,
    ToggleUseIcue,
    ToggleStartup,
    InstallUpdate,
    InstallDiscordBridge,
    InstallNvidiaBroadcastBridge,
    RestoreNvidiaBroadcastBackup,
    Exit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    pub action: Option<Action>,
    pub label: String,
    pub enabled: bool,
    pub checked: bool,
}

/// A top-level row that opens a second level of items beside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submenu {
    pub label: String,
    pub items: Vec<MenuItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntry {
    Separator,
    Item(MenuItem),
    Submenu(Submenu),
}

/// Inputs that drive the tray menu; all runtime state is passed in, never held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraySnapshot {
    pub mode: String,
    pub hotkey: String,
    pub wave_link_status: String,
    pub use_icue_broadcast: bool,
    pub start_with_windows: bool,
    pub busy: bool,
    pub active_game_process: Option<String>,
    pub pre_game_state: Option<String>,
    /// A standalone Clip Studio installation was discovered.
    pub clip_studio_installed: bool,
    /// A verified update is staged and the host uses the "ask" install mode.
    pub update_ready: Option<String>,
}

impl Default for TraySnapshot {
    fn default() -> Self {
        Self {
            mode: String::new(),
            hotkey: String::new(),
            wave_link_status: WAVE_LINK_STARTING.to_owned(),
            use_icue_broadcast: false,
            start_with_windows: false,
            busy: false,
            active_game_process: None,
            pre_game_state: None,
            // A host that has not run discovery yet keeps the historical label.
            clip_studio_installed: true,
            update_ready: None,
        }
    }
}

/// `UpdateStatus`: status item clips at 55 UTF-16 units then appends "...".
/// C# may split a surrogate pair; Rust cannot store a lone surrogate, so the
/// split unit is replaced per `from_utf16_lossy`.
pub fn clip_status(text: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() > STATUS_CLIP_UTF16 {
        let mut out = String::from_utf16_lossy(&units[..STATUS_CLIP_UTF16]);
        out.push_str(STATUS_ELLIPSIS);
        out
    } else {
        text.to_owned()
    }
}

/// Tray icon tooltip clips at 63 UTF-16 units with no ellipsis.
pub fn clip_tooltip(text: &str) -> String {
    String::from_utf16_lossy(
        &text
            .encode_utf16()
            .take(TOOLTIP_CLIP_UTF16)
            .collect::<Vec<_>>(),
    )
}

pub fn mode_status_label(mode: &str, hotkey: &str) -> String {
    format!("Mode: {mode} ({hotkey})")
}

impl TraySnapshot {
    /// `UpdateWaveLinkStatus`: set verbatim; the Wave Link label is not clipped.
    pub fn set_wave_link_status(&mut self, text: impl Into<String>) {
        self.wave_link_status = text.into();
    }
}

/// `menu.Opening`: `useIcue.Enabled = !_busy && _activeGameProcess is null && _preGameState is null`.
pub fn use_icue_enabled(s: &TraySnapshot) -> bool {
    !s.busy && s.active_game_process.is_none() && s.pre_game_state.is_none()
}

fn item(action: Action, label: &str, enabled: bool, checked: bool) -> MenuEntry {
    MenuEntry::Item(MenuItem {
        action: Some(action),
        label: label.to_owned(),
        enabled,
        checked,
    })
}

fn status_item(label: String) -> MenuEntry {
    MenuEntry::Item(MenuItem {
        action: None,
        label,
        enabled: false,
        checked: false,
    })
}

/// The three maintenance actions, taken verbatim from the shared contract so
/// the tray submenu and the Settings page show the same wording. The tray is
/// only presented on Windows; the data module stays portable by returning an
/// empty submenu elsewhere (nothing draws it).
#[cfg(windows)]
fn integration_items() -> Vec<MenuItem> {
    IntegrationAction::ALL
        .iter()
        .map(|action| MenuItem {
            action: Some(action.tray_action()),
            label: action.label().to_owned(),
            enabled: true,
            checked: false,
        })
        .collect()
}

#[cfg(not(windows))]
fn integration_items() -> Vec<MenuItem> {
    Vec::new()
}

/// Redesigned tray order: status, quick actions, persistent switches, the
/// "Integrations" submenu and Exit. Index 0 remains the mode status row that
/// `desktop::menu_entries` patches with the live status text.
pub fn menu(s: &TraySnapshot) -> Vec<MenuEntry> {
    let clip_studio_label = if s.clip_studio_installed {
        CLIP_STUDIO_LABEL
    } else {
        CLIP_STUDIO_GET_LABEL
    };
    let mut entries = vec![
        status_item(clip_status(&mode_status_label(&s.mode, &s.hotkey))),
        status_item(s.wave_link_status.clone()),
        MenuEntry::Separator,
        item(Action::ToggleNow, "Toggle now", true, false),
        item(Action::ShowWaveLinkHud, "Show Wave Link HUD", true, false),
        item(Action::OpenClipStudio, clip_studio_label, true, false),
        item(Action::ShowSettings, "Settings...", true, false),
    ];
    if s.update_ready.is_some() {
        entries.push(item(
            Action::InstallUpdate,
            INSTALL_UPDATE_LABEL,
            true,
            false,
        ));
    }
    entries.extend([
        MenuEntry::Separator,
        item(
            Action::ToggleUseIcue,
            "Use iCUE for NVIDIA noise removal",
            use_icue_enabled(s),
            s.use_icue_broadcast,
        ),
        item(
            Action::ToggleStartup,
            "Start with Windows",
            true,
            s.start_with_windows,
        ),
        MenuEntry::Separator,
        MenuEntry::Submenu(Submenu {
            label: INTEGRATIONS_LABEL.to_owned(),
            items: integration_items(),
        }),
        MenuEntry::Separator,
        item(Action::Exit, "Exit", true, false),
    ]);
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn describe(entry: &MenuEntry) -> String {
        match entry {
            MenuEntry::Separator => "-".to_owned(),
            MenuEntry::Item(item) => item.label.clone(),
            MenuEntry::Submenu(sub) => {
                let children: Vec<&str> =
                    sub.items.iter().map(|item| item.label.as_str()).collect();
                format!("{}[{}]", sub.label, children.join("|"))
            }
        }
    }

    #[test]
    fn exact_order_and_gates() {
        let s = TraySnapshot {
            mode: "Noise Removal".into(),
            hotkey: "Ctrl+Alt+N".into(),
            busy: true,
            ..TraySnapshot::default()
        };
        let m = menu(&s);
        let labels: Vec<String> = m.iter().map(describe).collect();
        let integrations = format!(
            "Integrations[{}]",
            integration_items()
                .iter()
                .map(|item| item.label.as_str())
                .collect::<Vec<_>>()
                .join("|")
        );
        assert_eq!(
            labels,
            [
                "Mode: Noise Removal (Ctrl+Alt+N)",
                "Wave Link wheel: starting...",
                "-",
                "Toggle now",
                "Show Wave Link HUD",
                "Open Clip Studio",
                "Settings...",
                "-",
                "Use iCUE for NVIDIA noise removal",
                "Start with Windows",
                "-",
                integrations.as_str(),
                "-",
                "Exit",
            ]
        );
        // Busy blocks the iCUE toggle; both status rows stay disabled.
        assert!(matches!(&m[8], MenuEntry::Item(i) if !i.enabled));
        assert!(matches!(&m[0], MenuEntry::Item(i) if !i.enabled));
        assert!(matches!(&m[1], MenuEntry::Item(i) if !i.enabled));
        assert_eq!(clip_status(&"x".repeat(55)), "x".repeat(55));
        assert_eq!(
            clip_status(&"x".repeat(56)),
            format!("{}{}", "x".repeat(55), STATUS_ELLIPSIS)
        );
    }

    #[test]
    fn mode_status_row_stays_at_index_zero_for_the_host_patch() {
        let s = TraySnapshot::default();
        let m = menu(&s);
        match &m[0] {
            MenuEntry::Item(item) => {
                assert_eq!(item.action, None);
                assert!(!item.enabled);
            }
            other => panic!("index 0 must be the mode status row, got {other:?}"),
        }
    }

    #[test]
    fn missing_clip_studio_offers_the_release_page_label() {
        let s = TraySnapshot {
            clip_studio_installed: false,
            ..TraySnapshot::default()
        };
        let m = menu(&s);
        let clip = m
            .iter()
            .find_map(|entry| match entry {
                MenuEntry::Item(item) if item.action == Some(Action::OpenClipStudio) => Some(item),
                _ => None,
            })
            .expect("the tray exposes the Clip Studio action");
        assert_eq!(clip.label, CLIP_STUDIO_GET_LABEL);
        assert_eq!(clip.label, "Get Clip Studio\u{2026}");

        let installed = menu(&TraySnapshot::default());
        let clip = installed
            .iter()
            .find_map(|entry| match entry {
                MenuEntry::Item(item) if item.action == Some(Action::OpenClipStudio) => Some(item),
                _ => None,
            })
            .expect("the tray exposes the Clip Studio action");
        assert_eq!(clip.label, CLIP_STUDIO_LABEL);
    }

    #[test]
    fn ready_update_adds_one_install_item_before_the_separator() {
        let s = TraySnapshot {
            update_ready: Some("1.1.0".to_owned()),
            ..TraySnapshot::default()
        };
        let m = menu(&s);
        let install = m
            .iter()
            .position(|entry| {
                matches!(entry, MenuEntry::Item(item) if item.action == Some(Action::InstallUpdate))
            })
            .expect("a ready update adds the install action");
        assert!(matches!(&m[install], MenuEntry::Item(item) if item.label == INSTALL_UPDATE_LABEL));
        let settings = m
            .iter()
            .position(|entry| {
                matches!(entry, MenuEntry::Item(item) if item.action == Some(Action::ShowSettings))
            })
            .expect("Settings row");
        assert_eq!(install, settings + 1);
        // The default snapshot (no staged update) keeps the historical menu.
        assert!(!menu(&TraySnapshot::default()).iter().any(|entry| matches!(
            entry,
            MenuEntry::Item(item) if item.action == Some(Action::InstallUpdate)
        )));
    }

    #[cfg(windows)]
    #[test]
    fn integrations_submenu_uses_the_shared_contract() {
        let m = menu(&TraySnapshot::default());
        let sub = m
            .iter()
            .find_map(|entry| match entry {
                MenuEntry::Submenu(sub) => Some(sub),
                _ => None,
            })
            .expect("the tray menu must expose an Integrations submenu");
        assert_eq!(sub.label, INTEGRATIONS_LABEL);
        assert_eq!(sub.items.len(), IntegrationAction::ALL.len());
        for (item, action) in sub.items.iter().zip(IntegrationAction::ALL) {
            assert_eq!(item.action, Some(action.tray_action()));
            assert_eq!(item.label, action.label());
            assert!(item.enabled);
        }
    }
}
