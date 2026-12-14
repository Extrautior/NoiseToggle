//! Tray composition: hidden message window, tray menu/balloon/settings/startup/
//! Discord/NVIDIA/HUD dispatch, global hotkey, 5 s game timer, and owned worker
//! notice pumps. Workers never touch the window directly: they hand messages to
//! an mpsc queue and post `WM_APP_NOTICE` with the HWND encoded as isize.

use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    KillTimer, PostMessageW, SW_SHOWNORMAL, SetTimer, WM_APP, WM_CLOSE, WM_HOTKEY,
    WM_LBUTTONDBLCLK, WM_RBUTTONUP, WM_TIMER,
};
use windows::core::PCWSTR;

use app_update::InstallMode;
use noisetoggle_config::{AppLog, AppSettings, GameRule, WaveLinkSettings};
use noisetoggle_core::{
    audio::{AudioEvent, Severity},
    settings_draft::SettingsDraft,
};
use noisetoggle_integrations::wave_actions::WheelAction;
use noisetoggle_platform::foreground_events::ForegroundEvents;
use noisetoggle_platform::hotkey::{
    CLIP_STUDIO_LATEST_HOTKEY_ID, CLIP_STUDIO_OPEN_HOTKEY_ID, CLIP_STUDIO_QUICK_SHARE_HOTKEY_ID,
    GlobalHotkey, HOTKEY_ID, HotkeyDefinition, watch_clip_studio_hotkey_changes,
};
use noisetoggle_platform::media_key_hook::{MediaWheelAction, MediaWheelHook};
use noisetoggle_platform::startup;
use noisetoggle_presentation::message_window::HiddenMessageWindow;
use noisetoggle_presentation::settings_apps_native::AppActions;
use noisetoggle_presentation::settings_integrations::{IntegrationAction, IntegrationActions};
use noisetoggle_presentation::settings_updates::{UpdateActions, UpdatePageState};
use noisetoggle_presentation::tray_items::{self, Action, TraySnapshot};
use noisetoggle_presentation::{hud_native, settings_dialog, tray_surface};
use noisetoggle_presentation::{icon::AppIcon, tray::TrayIcon};

use crate::audio_worker::{AudioAction, AudioNotice, AudioWorker, SettingsChange, SettingsFailure};
use crate::clip_studio_discovery::{RELEASES_URL, discover_installed};
use crate::clip_studio_hotkeys::{
    ClipStudioHotkeys, ClipStudioLaunch, GameRuleActiveSignal, game_rule_active_transition,
};
use crate::clip_studio_monitor::{
    ClipStudioRecordingMonitor, RecordingMonitorEvent, RecordingNotification,
};
use crate::headset_guard::HeadsetGuard;
use crate::integrations_service::IntegrationsService;
use crate::session::Session;
use crate::updater::{Updates, WM_APP_UPDATE, WM_APP_UPDATE_INSTALL};
use crate::wave_actor::{WaveActor, WaveEvent};

const WM_APP_NOTICE: u32 = WM_APP + 51;
const WM_APP_TRAY: u32 = WM_APP + 52;
const WM_APP_CLIP_STUDIO_PREFERENCES: u32 = WM_APP + 53;
const GAME_TIMER_ID: usize = 0x4E55;
const WM_APP_FOREGROUND: u32 = WM_APP + 56;
const WM_APP_HUD_PREVIEW: u32 = WM_APP + 57;
const HOOK_FRONT_TIMER_ID: usize = 0x4E56;
const HOOK_FRONT_FOLLOW_UP_MS: u32 = 1500;
const GAME_POLL_MS: u32 = 5000;

enum Notice {
    Audio(AudioNotice),
    ClipStudio(RecordingMonitorEvent),
    Wave(WaveEvent),
}

fn hwnd_of(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

/// Opens an https URL through the default browser (ShellExecuteW).
fn open_url(url: &str) -> Result<(), String> {
    let operation: Vec<u16> = "open".encode_utf16().chain([0]).collect();
    let target: Vec<u16> = url.encode_utf16().chain([0]).collect();
    let launched = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(operation.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if launched.0 as isize <= 32 {
        Err(format!("{url}: {}", std::io::Error::last_os_error()))
    } else {
        Ok(())
    }
}

/// After a failed hotkey registration, the value to keep and persist again:
/// the previous (working) text when the attempt changed it, otherwise `None`
/// because there is nothing to revert.
fn hotkey_after_failed_registration(
    previous: &Option<String>,
    attempted: &Option<String>,
) -> Option<Option<String>> {
    (previous != attempted).then(|| previous.clone())
}

fn merge_dialog_settings(current: &mut AppSettings, saved: &AppSettings) {
    current.hotkey = saved.hotkey.clone();
    current.start_with_windows = saved.start_with_windows;
    current.auto_switch_for_games = saved.auto_switch_for_games;
    current.game_rules = saved.game_rules.clone();
    current.wave_link = saved.wave_link.clone();
}

/// Worker-side sender: queue the owned message, then wake the UI thread.
fn poster(hwnd: isize, tx: Sender<Notice>) -> impl Fn(Notice) + Send + 'static {
    move |notice| {
        if tx.send(notice).is_ok() {
            unsafe {
                let _ = PostMessageW(Some(hwnd_of(hwnd)), WM_APP_NOTICE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

fn integration_failure_title(action: IntegrationAction) -> &'static str {
    match action {
        IntegrationAction::InstallDiscordBridge => "Discord bridge install failed",
        IntegrationAction::InstallNvidiaBroadcastBridge => "Broadcast bridge install failed",
        IntegrationAction::RestoreNvidiaBroadcastBackup => "Broadcast restore failed",
    }
}

fn wheel(action: MediaWheelAction) -> WheelAction {
    match action {
        MediaWheelAction::Clockwise => WheelAction::Clockwise,
        MediaWheelAction::CounterClockwise => WheelAction::CounterClockwise,
        MediaWheelAction::Press => WheelAction::Press,
    }
}

struct Desktop {
    hwnd: isize,
    settings: AppSettings,
    log: AppLog,
    /// One shared install/restore implementation for the tray and Settings.
    integrations: Rc<IntegrationsService>,
    snapshot: TraySnapshot,
    audio: AudioWorker,
    wave: WaveActor,
    headset: Option<HeadsetGuard>,
    _icon: AppIcon,
    status: String,
    provider_available: bool,
    hook: Option<MediaWheelHook>,
    foreground_events: Option<ForegroundEvents>,
    hud: hud_native::HudWindow,
    /// Draft Wave Link settings handed over by the Settings "Preview HUD"
    /// button; the UI thread reads it from `WM_APP_HUD_PREVIEW`.
    hud_preview: Rc<RefCell<Option<WaveLinkSettings>>>,
    stream_audio: Option<crate::stream_audio::StreamAudioController>,
    tray: TrayIcon,
    hotkey: GlobalHotkey,
    clip_studio_hotkeys: ClipStudioHotkeys,
    clip_studio_recordings: ClipStudioRecordingMonitor,
    game_rule_active_signal: Option<GameRuleActiveSignal>,
    /// One background updater thread; `on_change` posts `WM_APP_UPDATE`.
    updates: Rc<Updates>,
    /// A staged update has been handed to the installer; do not launch twice.
    install_started: bool,
    /// Another page's Apply draft is dirty (reported by the settings shell).
    settings_dirty: bool,
    /// An app rule is currently applied.
    game_rule_active: bool,
    /// A game rule is switching to or restoring from its pre-game state.
    game_rule_transitioning: bool,
    rx: Receiver<Notice>,
    busy: bool,
    settings_pending: usize,
    /// Last hotkey text the platform actually registered (None when the saved
    /// hotkey could not be registered at startup).
    registered_hotkey: Option<String>,
    /// The next Dialog settings reply only re-saves a reverted hotkey.
    reverting_hotkey: bool,
    pending_modal: Option<Modal>,
    modal_active: bool,
    exit_requested: bool,
    shutting_down: bool,
}

enum Modal {
    Tray(Vec<tray_items::MenuEntry>),
    // Boxed: the draft is much larger than the tray entry list.
    Settings(Box<SettingsDraft>),
}

/// App rules actions plus the Settings "Preview HUD" hand-off. The draft is
/// parked in a shared slot and the UI thread is woken with `WM_APP_HUD_PREVIEW`
/// so the HUD preview never runs inside the dialog's borrow or message stack.
struct SettingsActionsWithPreview {
    preview: Rc<RefCell<Option<WaveLinkSettings>>>,
    hwnd: isize,
}

impl AppActions for SettingsActionsWithPreview {
    fn running_process(&self, owner: HWND) -> Option<GameRule> {
        crate::settings_actions::WindowsSettings.running_process(owner)
    }

    fn scan_games(&self, owner: HWND, existing: &[GameRule]) -> Vec<GameRule> {
        crate::settings_actions::WindowsSettings.scan_games(owner, existing)
    }

    fn pick_screen_share_exclusion(&self, owner: HWND, existing: &[String]) -> Option<String> {
        crate::settings_actions::WindowsSettings.pick_screen_share_exclusion(owner, existing)
    }

    fn format_hotkey(
        &self,
        vk: u32,
        ctrl: bool,
        alt: bool,
        shift: bool,
        win: bool,
    ) -> Result<String, String> {
        crate::settings_actions::WindowsSettings.format_hotkey(vk, ctrl, alt, shift, win)
    }

    fn preview_hud(&self, draft: &WaveLinkSettings) {
        *self.preview.borrow_mut() = Some(draft.clone());
        unsafe {
            let _ = PostMessageW(
                Some(hwnd_of(self.hwnd)),
                WM_APP_HUD_PREVIEW,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

impl Desktop {
    fn sync_snapshot(&mut self) {
        self.snapshot.mode = self.settings.last_mode.to_string();
        self.snapshot.hotkey = self.settings.hotkey.clone().unwrap_or_default();
        self.snapshot.use_icue_broadcast = self.settings.use_icue_broadcast;
        self.snapshot.start_with_windows = self.settings.start_with_windows;
        self.snapshot.busy = self.busy;
        // Re-read discovery when the menu/snapshot is rebuilt so installing
        // Clip Studio while NoiseToggle runs updates the tray label.
        self.snapshot.clip_studio_installed = discover_installed().is_some();
        // The "install update and restart" item is only offered in ask mode; a
        // ready package is staged by the controller either way.
        self.snapshot.update_ready = if self.updates.preferences().install_mode == InstallMode::Ask
        {
            self.updates
                .ready()
                .map(|(info, _)| info.version.to_string())
        } else {
            None
        };
    }

    fn balloon(&mut self, title: &str, message: &str, icon: Severity) {
        let _ = self.tray.show_balloon(title, message, icon);
    }

    fn queue_settings_action(&mut self, action: AudioAction) -> bool {
        let posted = self.audio.post(action);
        if posted {
            self.settings_pending += 1;
        }
        posted
    }

    fn report_settings_error(&mut self, context: &str, message: &str) {
        self.log
            .error(context, Some(&std::io::Error::other(message.to_owned())));
        self.balloon("NoiseToggle settings error", message, Severity::Error);
    }

    fn handle_settings_applied(
        &mut self,
        change: SettingsChange,
        result: Result<Box<AppSettings>, SettingsFailure>,
    ) {
        match change {
            SettingsChange::Dialog => match result {
                Ok(saved) => {
                    // A failed hotkey registration queues one quiet re-save of
                    // the previously working text; do not announce that save.
                    let hotkey_reverted = std::mem::take(&mut self.reverting_hotkey);
                    merge_dialog_settings(&mut self.settings, &saved);
                    match self.apply_settings() {
                        Ok(()) if hotkey_reverted => {}
                        Ok(()) => self.balloon("NoiseToggle", "Settings saved.", Severity::Info),
                        Err(error) => self.report_settings_error(
                            "Failed to apply saved NoiseToggle settings.",
                            &error,
                        ),
                    }
                }
                Err(failure) => {
                    self.reverting_hotkey = false;
                    self.report_settings_error(
                        "Failed to save NoiseToggle settings.",
                        &failure.message,
                    );
                }
            },
            SettingsChange::UseIcueBroadcast { enabled } => match result {
                Ok(saved) => {
                    self.settings.use_icue_broadcast = saved.use_icue_broadcast;
                    self.sync_snapshot();
                }
                Err(failure) => {
                    self.settings.use_icue_broadcast = failure.current.use_icue_broadcast;
                    self.sync_snapshot();
                    self.report_settings_error(
                        &format!("Failed to save Use iCUE broadcast setting ({enabled})."),
                        &failure.message,
                    );
                }
            },
            SettingsChange::StartWithWindows { enabled } => match result {
                Ok(saved) => {
                    self.settings.start_with_windows = saved.start_with_windows;
                    self.sync_snapshot();
                    if let Err(error) = startup::set_enabled(saved.start_with_windows) {
                        self.report_settings_error(
                            "Failed to update the Windows startup registration.",
                            &error.to_string(),
                        );
                    }
                }
                Err(failure) => {
                    self.settings.start_with_windows = failure.current.start_with_windows;
                    self.sync_snapshot();
                    self.report_settings_error(
                        &format!("Failed to save Start with Windows setting ({enabled})."),
                        &failure.message,
                    );
                }
            },
        }
    }

    fn close_after_settings(&mut self) {
        if self.exit_requested && self.settings_pending == 0 && !self.shutting_down {
            self.shutting_down = true;
            unsafe {
                let _ = PostMessageW(Some(hwnd_of(self.hwnd)), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn drain(&mut self) {
        while let Ok(notice) = self.rx.try_recv() {
            match notice {
                Notice::Audio(notice) => self.on_audio(notice),
                Notice::ClipStudio(event) => self.on_clip_studio_record(event),
                Notice::Wave(event) => self.on_wave(event),
            }
        }
    }

    fn on_audio(&mut self, notice: AudioNotice) {
        match notice {
            // Log events are already written by the worker's observer.
            AudioNotice::Event(AudioEvent::Log { .. }) => {}
            AudioNotice::Event(AudioEvent::Status(status)) => {
                if let Some(active) = game_rule_active_transition(&status) {
                    if let Some(signal) = &mut self.game_rule_active_signal {
                        signal.set_active(active);
                    }
                    self.game_rule_active = active;
                    // An update install must wait for the rule to settle.
                    self.game_rule_transitioning = true;
                    // The iCUE preference is unavailable while a game rule is
                    // active, exactly like the reference `_activeGameProcess`.
                    self.snapshot.active_game_process = if active {
                        Some(status.trim_start_matches("Game: ").to_owned())
                    } else {
                        None
                    };
                } else {
                    // The restore path ends with a normal mode row; any other
                    // status means no rule transition is in flight.
                    self.game_rule_transitioning = false;
                }
                self.set_status(status);
            }
            AudioNotice::Event(AudioEvent::ToggleEnabled(enabled)) => {
                self.busy = !enabled;
                if enabled {
                    self.game_rule_transitioning = false;
                }
            }
            AudioNotice::Event(AudioEvent::Balloon {
                title,
                message,
                severity,
            }) => self.balloon(&title, &message, severity),
            AudioNotice::ModeChanged(mode) => {
                self.settings.last_mode = mode;
                self.sync_snapshot();
            }
            AudioNotice::SettingsApplied { change, result } => {
                self.settings_pending = self.settings_pending.saturating_sub(1);
                self.handle_settings_applied(change, result);
                self.close_after_settings();
            }
            AudioNotice::ProviderAvailable(available) => {
                self.provider_available = available;
                self.sync_snapshot();
            }
        }
    }

    fn on_wave(&mut self, event: WaveEvent) {
        match event {
            WaveEvent::Hud(model) => self.hud.update(model),
            WaveEvent::Status(text) => self.snapshot.set_wave_link_status(text),
            WaveEvent::Show(duration) => self.hud.show(duration),
            WaveEvent::Capture { media, headset } => {
                if let Some(hook) = &self.hook {
                    hook.set_capture(media);
                }
                if let Some(guard) = &mut self.headset {
                    guard.set_capture(headset);
                }
            }
        }
    }

    fn on_clip_studio_record(&mut self, event: RecordingMonitorEvent) {
        match event {
            RecordingMonitorEvent::Discovered(notification) => {
                self.show_clip_studio_recording(&notification)
            }
            RecordingMonitorEvent::Error(message) => self.log.error(
                "Clip Studio recording monitoring failed.",
                Some(&std::io::Error::other(message)),
            ),
        }
    }

    fn show_clip_studio_recording(&mut self, notification: &RecordingNotification) {
        self.balloon(
            notification.title(),
            &notification.message(),
            Severity::Info,
        );
    }

    fn on_tray(&mut self, lparam: LPARAM) {
        match lparam.0 as u32 {
            WM_LBUTTONDBLCLK => self.request_settings(),
            WM_RBUTTONUP if !self.modal_active && self.pending_modal.is_none() => {
                let entries = self.menu_entries();
                self.pending_modal = Some(Modal::Tray(entries));
            }
            _ => {}
        }
    }

    fn menu_entries(&mut self) -> Vec<tray_items::MenuEntry> {
        self.sync_snapshot();
        let mut entries = tray_items::menu(&self.snapshot);
        let broadcast_maintenance = self.integrations.broadcast_maintenance_running();
        for (index, entry) in entries.iter_mut().enumerate() {
            match entry {
                tray_items::MenuEntry::Item(item) => match item.action {
                    None if index == 0 => item.label = tray_items::clip_status(&self.status),
                    Some(Action::ToggleNow) => item.enabled = !self.busy,
                    Some(Action::ToggleUseIcue) => item.enabled &= self.provider_available,
                    _ => {}
                },
                // The elevated install/restore runs in its own process; keep a
                // second launch unavailable until the child exits.
                tray_items::MenuEntry::Submenu(submenu) => {
                    for item in &mut submenu.items {
                        if matches!(
                            item.action,
                            Some(
                                Action::InstallNvidiaBroadcastBridge
                                    | Action::RestoreNvidiaBroadcastBackup
                            )
                        ) {
                            item.enabled &= !broadcast_maintenance;
                        }
                    }
                }
                tray_items::MenuEntry::Separator => {}
            }
        }
        entries
    }

    fn dispatch(&mut self, action: Action) {
        match action {
            Action::ToggleNow => self.toggle_now(),
            Action::ShowWaveLinkHud => self.hud.show(Some(5000)),
            Action::ShowSettings => self.request_settings(),
            Action::OpenClipStudio => self.open_clip_studio(),
            Action::ToggleUseIcue => {
                if self.provider_available && tray_items::use_icue_enabled(&self.snapshot) {
                    let previous = self.settings.use_icue_broadcast;
                    let next = !previous;
                    self.settings.use_icue_broadcast = next;
                    self.snapshot.use_icue_broadcast = next;
                    if !self.queue_settings_action(AudioAction::SetUseIcueBroadcast(next)) {
                        self.settings.use_icue_broadcast = previous;
                        self.snapshot.use_icue_broadcast = previous;
                        self.report_settings_error(
                            "Failed to queue the Use iCUE broadcast setting.",
                            "Could not save settings.",
                        );
                    }
                }
            }
            Action::ToggleStartup => self.toggle_startup(),
            Action::InstallUpdate => {
                self.updates.install_now();
                self.maybe_install();
            }
            Action::InstallDiscordBridge => {
                self.run_integration(IntegrationAction::InstallDiscordBridge)
            }
            Action::InstallNvidiaBroadcastBridge => {
                self.run_integration(IntegrationAction::InstallNvidiaBroadcastBridge)
            }
            Action::RestoreNvidiaBroadcastBackup => {
                self.run_integration(IntegrationAction::RestoreNvidiaBroadcastBackup)
            }
            Action::Exit => self.close(),
        }
    }

    fn toggle_now(&mut self) {
        if self.audio.post(AudioAction::Toggle) {
            self.busy = true;
            self.snapshot.busy = true;
        }
    }

    fn game_poll(&mut self) {
        let _ = self.audio.post(AudioAction::GamePoll);
    }

    fn toggle_startup(&mut self) {
        let previous = self.settings.start_with_windows;
        let next = !previous;
        self.settings.start_with_windows = next;
        self.snapshot.start_with_windows = next;
        if !self.queue_settings_action(AudioAction::SetStartWithWindows(next)) {
            self.settings.start_with_windows = previous;
            self.snapshot.start_with_windows = previous;
            self.report_settings_error(
                "Failed to queue the Start with Windows setting.",
                "Could not save settings.",
            );
        }
    }

    /// Runs one integration action through the shared service. The tray keeps
    /// its balloon feedback; destructive actions ask first with the shared
    /// confirmation text (default button: No).
    fn run_integration(&mut self, action: IntegrationAction) {
        let owner = hwnd_of(self.hwnd);
        if !crate::integrations_service::confirm(owner, action) {
            return;
        }
        match self.integrations.run(owner, action) {
            Ok(message) => self.balloon("NoiseToggle", &message, Severity::Info),
            Err(message) => {
                self.balloon(integration_failure_title(action), &message, Severity::Error)
            }
        }
    }

    /// Tray "Open Clip Studio" / "Get Clip Studio…". When no installation is
    /// discovered the release page opens in the browser; nothing is downloaded
    /// or installed automatically.
    fn open_clip_studio(&mut self) {
        if discover_installed().is_none() {
            if let Err(message) = open_url(RELEASES_URL) {
                self.log.error(
                    "Failed to open the Clip Studio release page.",
                    Some(&std::io::Error::other(message)),
                );
            }
            return;
        }
        self.launch_clip_studio(ClipStudioLaunch::Open);
    }

    /// Launcher hotkeys. When Clip Studio is not installed the request is
    /// ignored with a log line only (no popup).
    fn launch_clip_studio(&mut self, request: ClipStudioLaunch) {
        if discover_installed().is_none() {
            self.log
                .info("Clip Studio hotkey ignored: NoiseToggle Clip Studio is not installed.");
            return;
        }
        if let Err(message) = self.clip_studio_hotkeys.launch(request) {
            self.log.error(
                "Failed to launch Clip Studio.",
                Some(&std::io::Error::other(message.clone())),
            );
            self.balloon("Clip Studio launch failed", &message, Severity::Error);
        }
    }

    /// Reacts to an updater status change: one ask-mode notification per
    /// version, then install automatically when the policy allows and the
    /// moment is safe.
    fn on_update_change(&mut self) {
        let status = self.updates.status();
        // Progress ticks arrive per 64 KiB; they only repaint the page. Menu,
        // notification and install decisions run on the coarse state changes.
        let progress_only = matches!(status.state, UpdatePageState::Downloading { .. });
        if !progress_only {
            if self.updates.preferences().install_mode == InstallMode::Ask {
                let version = match &status.state {
                    UpdatePageState::Available { version, .. }
                    | UpdatePageState::Ready { version, .. } => Some(version.clone()),
                    _ => None,
                };
                if let Some(version) = version
                    && self.updates.should_notify(&version)
                {
                    self.balloon(
                        "NoiseToggle update",
                        &format!(
                            "Version {version} is ready. Choose Install update and restart from the tray menu or the Updates page."
                        ),
                        Severity::Info,
                    );
                }
            }
            self.sync_snapshot();
        }
        self.maybe_install();
    }

    /// Installs a staged update at a safe moment. Explicit requests from the
    /// user are honored in both install modes; automatic installs only in
    /// `Automatic` mode. Never while a settings draft is dirty, an apply is in
    /// flight, or a game rule is active/transitioning.
    fn maybe_install(&mut self) {
        if self.install_started || self.exit_requested || self.shutting_down {
            return;
        }
        let explicit = self.updates.install_requested();
        let automatic = self.updates.preferences().install_mode == InstallMode::Automatic;
        if !explicit && !automatic {
            return;
        }
        // A failed launch is reported once; automatic installs must not retry
        // it on every status wake-up. A manual Check or install clears it.
        if !explicit && self.updates.has_install_error() {
            return;
        }
        let modal_blocks = if explicit {
            // An explicit click may close the dialog, but never discards a draft.
            self.settings_dirty
        } else {
            self.modal_active || self.pending_modal.is_some()
        };
        if modal_blocks
            || self.settings_pending > 0
            || self.busy
            || self.game_rule_active
            || self.game_rule_transitioning
        {
            return;
        }
        let Some((info, package)) = self.updates.ready() else {
            if explicit {
                self.updates.clear_install_request();
            }
            return;
        };
        match self.updates.launch_installer(&info, &package) {
            Ok(()) => {
                self.install_started = true;
                self.updates.clear_install_request();
                // Normal Exit path: releases Wave Link/Broadcast/hotkey state,
                // then the message loop ends so the installer can replace this
                // process.
                self.close();
            }
            Err(message) => {
                self.updates.clear_install_request();
                self.updates.set_install_error(message.clone());
                self.log.error(
                    "Failed to start the NoiseToggle updater.",
                    Some(&std::io::Error::other(message)),
                );
            }
        }
    }

    fn reload_clip_studio_preferences(&mut self) {
        if let Err(message) = self.clip_studio_hotkeys.reload(&mut self.hotkey) {
            self.log.error(
                "Failed to apply Clip Studio hotkey preferences.",
                Some(&std::io::Error::other(message)),
            );
        }
        if let Err(message) = self.clip_studio_recordings.reload() {
            self.log.error(
                "Failed to apply Clip Studio recording preferences.",
                Some(&std::io::Error::other(message)),
            );
        }
    }

    fn request_settings(&mut self) {
        if self.settings_pending == 0
            && !self.modal_active
            && !self.exit_requested
            && self.pending_modal.is_none()
        {
            self.pending_modal = Some(Modal::Settings(Box::new(SettingsDraft::new(
                &self.settings,
            ))));
        }
    }

    fn submit_settings(&mut self, draft: SettingsDraft) {
        let mut next = self.settings.clone();
        let display_count = unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(
                windows::Win32::UI::WindowsAndMessaging::SM_CMONITORS,
            )
        };
        draft.apply(&mut next, display_count);

        // The iCUE preference is maintenance, not part of the Apply draft: it
        // must use the tray's gated SetUseIcueBroadcast path, never ride along
        // in ApplySettings (which bypasses the busy/active-game guard).
        let icue_requested = next.use_icue_broadcast;
        let icue_changed = icue_requested != self.settings.use_icue_broadcast;
        next.use_icue_broadcast = self.settings.use_icue_broadcast;

        if !self.queue_settings_action(AudioAction::ApplySettings(Box::new(next))) {
            self.balloon(
                "NoiseToggle settings error",
                "Could not save settings.",
                Severity::Error,
            );
        }
        if icue_changed {
            if self.provider_available && tray_items::use_icue_enabled(&self.snapshot) {
                if !self.queue_settings_action(AudioAction::SetUseIcueBroadcast(icue_requested)) {
                    self.report_settings_error(
                        "Failed to queue the Use iCUE broadcast setting.",
                        "Could not save settings.",
                    );
                }
            } else {
                self.report_settings_error(
                    "Use iCUE broadcast could not be changed",
                    "Finish the active game or wait for the current toggle before changing the iCUE preference.",
                );
            }
        }
    }

    fn apply_settings(&mut self) -> Result<(), String> {
        let attempted_hotkey = self.settings.hotkey.clone();
        let definition = HotkeyDefinition::parse(attempted_hotkey.as_deref());
        let mut errors = Vec::new();
        match self.hotkey.register(&definition) {
            Ok(()) => {
                self.settings.hotkey = Some(definition.display_text.clone());
                self.registered_hotkey = self.settings.hotkey.clone();
            }
            Err(error) => {
                errors.push(error.to_string());
                // `GlobalHotkey` already restored the previous OS registration.
                // Keep that last working value instead of the one that just
                // failed, and persist it (the worker saved the dialog value
                // before the UI thread registered it). The re-save is a Dialog
                // change, so it is applied once more; the flag suppresses its
                // success balloon.
                if let Some(previous) =
                    hotkey_after_failed_registration(&self.registered_hotkey, &attempted_hotkey)
                {
                    self.settings.hotkey = previous;
                    self.reverting_hotkey = true;
                    let reverted = self.settings.clone();
                    if !self.queue_settings_action(AudioAction::ApplySettings(Box::new(reverted))) {
                        self.reverting_hotkey = false;
                    }
                }
            }
        }
        if let Err(error) = self.clip_studio_hotkeys.register(&mut self.hotkey) {
            errors.push(error);
        }
        if let Err(error) = startup::set_enabled(self.settings.start_with_windows) {
            errors.push(error.to_string());
        }
        let _ = self.audio.post(AudioAction::RecordCurrentGame);
        self.refresh_wheel_inputs();
        self.hud.configure(&self.settings.wave_link);
        if let Some(stream_audio) = &self.stream_audio {
            stream_audio.update(&self.settings.screen_share);
        }
        self.wave.configure(self.settings.wave_link.clone());
        self.sync_snapshot();
        self.set_status(tray_items::mode_status_label(
            &self.snapshot.mode,
            &self.snapshot.hotkey,
        ));
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("\r\n"))
        }
    }

    fn refresh_wheel_inputs(&mut self) {
        if !self.settings.wave_link.enabled {
            self.foreground_events = None;
            self.hook = None;
            self.headset = None;
            unsafe {
                let _ = KillTimer(Some(hwnd_of(self.hwnd)), HOOK_FRONT_TIMER_ID);
            }
            return;
        }
        if self.hook.is_none() {
            let receiver = self.wave.handle();
            self.hook = MediaWheelHook::install(false, move |key| receiver.turn(wheel(key.action)))
                .inspect_err(|error| {
                    self.log
                        .error("Could not register the media wheel.", Some(error))
                })
                .ok();
        }
        if self.hook.is_some() && self.foreground_events.is_none() {
            self.foreground_events = ForegroundEvents::start(hwnd_of(self.hwnd), WM_APP_FOREGROUND);
            if self.foreground_events.is_none() {
                self.log.error(
                    "Could not watch foreground changes for the media wheel.",
                    None,
                );
            }
        }
        if self.headset.is_none() {
            self.headset = HeadsetGuard::new(hwnd_of(self.hwnd), self.log.clone())
                .inspect_err(|error| {
                    self.log
                        .error("Could not register the HS80 MAX wheel.", Some(error))
                })
                .ok();
        }
    }

    /// Another application became the foreground app: put the media wheel
    /// hook back in front of any hook that app (or its overlay) installed, and
    /// once more shortly after for hooks installed late during activation.
    /// Event driven, never polled.
    fn on_foreground_change(&mut self) {
        if self.move_hook_to_front() {
            unsafe {
                SetTimer(
                    Some(hwnd_of(self.hwnd)),
                    HOOK_FRONT_TIMER_ID,
                    HOOK_FRONT_FOLLOW_UP_MS,
                    None,
                );
            }
        }
    }

    fn on_hook_front_timer(&mut self) {
        unsafe {
            let _ = KillTimer(Some(hwnd_of(self.hwnd)), HOOK_FRONT_TIMER_ID);
        }
        self.move_hook_to_front();
    }

    fn move_hook_to_front(&mut self) -> bool {
        let Some(hook) = self.hook.as_mut() else {
            return false;
        };
        if let Err(error) = hook.move_to_front() {
            self.log
                .error("Could not refresh the media wheel hook.", Some(&error));
        }
        true
    }

    fn set_status(&mut self, status: String) {
        let _ = self.tray.update_status(&status);
        self.status = status;
    }

    fn on_message(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        if let Some(headset) = &mut self.headset
            && let Some(turns) = headset.on_message(msg, wparam, lparam)
        {
            for turn in turns {
                self.wave.turn(wheel(turn));
            }
        }
        match msg {
            WM_APP_NOTICE => {
                self.drain();
                self.maybe_install();
            }
            WM_APP_UPDATE => self.on_update_change(),
            WM_APP_UPDATE_INSTALL => self.maybe_install(),
            WM_TIMER if wparam.0 == GAME_TIMER_ID => self.game_poll(),
            WM_TIMER if wparam.0 == HOOK_FRONT_TIMER_ID => self.on_hook_front_timer(),
            WM_APP_FOREGROUND => self.on_foreground_change(),
            WM_APP_HUD_PREVIEW => {
                let draft = self.hud_preview.borrow_mut().take();
                if let Some(draft) = draft {
                    self.hud.preview(&draft);
                }
            }
            WM_HOTKEY if wparam.0 == HOTKEY_ID as usize => self.toggle_now(),
            WM_HOTKEY if wparam.0 == CLIP_STUDIO_OPEN_HOTKEY_ID as usize => {
                self.launch_clip_studio(ClipStudioLaunch::Open)
            }
            WM_HOTKEY if wparam.0 == CLIP_STUDIO_LATEST_HOTKEY_ID as usize => {
                self.launch_clip_studio(ClipStudioLaunch::Latest)
            }
            WM_HOTKEY if wparam.0 == CLIP_STUDIO_QUICK_SHARE_HOTKEY_ID as usize => {
                self.launch_clip_studio(ClipStudioLaunch::QuickShare)
            }
            WM_APP_CLIP_STUDIO_PREFERENCES => self.reload_clip_studio_preferences(),
            WM_APP_TRAY => self.on_tray(lparam),
            _ => return None,
        }
        Some(LRESULT(0))
    }

    fn close(&mut self) {
        if self.shutting_down || self.exit_requested {
            return;
        }
        self.exit_requested = true;
        self.audio.request_shutdown();
        self.close_after_settings();
    }
}

fn run_pending_modals(slot: &Rc<RefCell<Option<Desktop>>>) {
    loop {
        let (owner, request) = {
            let mut active = slot.borrow_mut();
            let Some(desktop) = active.as_mut().filter(|desktop| !desktop.shutting_down) else {
                return;
            };
            let Some(request) = desktop.pending_modal.take() else {
                return;
            };
            desktop.modal_active = true;
            (hwnd_of(desktop.hwnd), request)
        };

        match request {
            Modal::Tray(entries) => {
                let action = tray_surface::show(owner, &entries);
                if let Some(desktop) = slot.borrow_mut().as_mut() {
                    desktop.modal_active = false;
                    if let Some(action) = action {
                        desktop.dispatch(action);
                    }
                    desktop.maybe_install();
                }
            }
            Modal::Settings(draft) => {
                // The Settings Integrations page calls the same service as the
                // tray; it confirms destructive actions itself with
                // `IntegrationAction::confirm_text()` and shows the returned
                // message inline.
                let integrations: Rc<dyn IntegrationActions> = match slot.borrow().as_ref() {
                    Some(desktop) => Rc::clone(&desktop.integrations) as Rc<dyn IntegrationActions>,
                    None => return,
                };
                let updates: Rc<dyn UpdateActions> = match slot.borrow().as_ref() {
                    Some(desktop) => Rc::clone(&desktop.updates) as Rc<dyn UpdateActions>,
                    None => return,
                };
                let settings_actions: Rc<dyn AppActions> = match slot.borrow().as_ref() {
                    Some(desktop) => Rc::new(SettingsActionsWithPreview {
                        preview: Rc::clone(&desktop.hud_preview),
                        hwnd: desktop.hwnd,
                    }),
                    None => return,
                };
                let status_source = Rc::clone(slot);
                let dirty_source = Rc::clone(slot);
                settings_dialog::show_with_updates(
                    owner,
                    *draft,
                    settings_actions,
                    integrations,
                    updates,
                    move || {
                        status_source
                            .borrow()
                            .as_ref()
                            .map(|desktop| settings_dialog::SettingsStatus {
                                mode: desktop.snapshot.mode.clone(),
                                hotkey: desktop.snapshot.hotkey.clone(),
                                wave_link: desktop.snapshot.wave_link_status.clone(),
                                audio_notice: if desktop.status.starts_with("Mode: ") {
                                    String::new()
                                } else {
                                    desktop.status.clone()
                                },
                                provider_available: desktop.provider_available,
                                busy: desktop.busy,
                                active_game_process: desktop.snapshot.active_game_process.clone(),
                                pre_game_state: desktop.snapshot.pre_game_state.clone(),
                            })
                            .unwrap_or_default()
                    },
                    |edited| {
                        if let Some(desktop) = slot.borrow_mut().as_mut() {
                            desktop.submit_settings(edited);
                        }
                    },
                    Some(Rc::new(move |dirty: bool| {
                        if let Some(desktop) = dirty_source.borrow_mut().as_mut() {
                            desktop.settings_dirty = dirty;
                        }
                    }) as Rc<dyn Fn(bool)>),
                );
                if let Some(desktop) = slot.borrow_mut().as_mut() {
                    desktop.modal_active = false;
                    desktop.settings_dirty = false;
                    desktop.maybe_install();
                }
            }
        }
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.shutting_down = true;
        self.hotkey.dispose();
        self.foreground_events = None;
        self.hook = None;
        self.headset = None;
        self.tray.remove();
        unsafe {
            let _ = KillTimer(Some(hwnd_of(self.hwnd)), GAME_TIMER_ID);
            let _ = KillTimer(Some(hwnd_of(self.hwnd)), HOOK_FRONT_TIMER_ID);
        }
    }
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let session = Session::open()?;
    session.repair_discord_bridge_on_start();

    let log = session.log.clone();
    let roaming = session.roaming.clone();
    let local = session.local.clone();
    let settings = session.settings.clone();
    let integrations = Rc::new(IntegrationsService::new(roaming.clone(), log.clone()));

    let slot = Rc::new(RefCell::<Option<Desktop>>::new(None));
    let window = HiddenMessageWindow::new(Box::new({
        let slot = Rc::clone(&slot);
        move |_, msg, wp, lp| {
            slot.try_borrow_mut()
                .ok()?
                .as_mut()?
                .on_message(msg, wp, lp)
        }
    }))?;
    let hwnd = window.hwnd().0 as isize;
    let (tx, rx) = mpsc::channel::<Notice>();
    let icon = AppIcon::load(include_bytes!("../../../assets/noisetoggle.ico"));
    let tray = TrayIcon::new(window.hwnd(), icon.handle(), 1, WM_APP_TRAY)?;
    let hud = hud_native::HudWindow::new(&settings.wave_link)?;

    let mut hotkey = GlobalHotkey::new(window.hwnd());
    let definition = HotkeyDefinition::parse(settings.hotkey.as_deref());
    // A settings file naming a hotkey another app has taken must not stop the
    // tray from starting: log it and continue with no global hotkey.
    let startup_hotkey_error = hotkey.register(&definition).err();
    let registered_hotkey = startup_hotkey_error
        .is_none()
        .then(|| definition.display_text.clone());
    let mut session = session;
    if registered_hotkey.is_some() {
        session.settings.hotkey = registered_hotkey.clone();
    }
    session.store.save(&mut session.settings)?;
    let settings = session.settings.clone();
    // An isolated run (`NOISETOGGLE_PROFILE_DIR`) keeps updater state in that
    // disposable profile instead of the real LocalAppData.
    let update_root = noisetoggle_platform::known_folders::profile_root()
        .map(|root| root.join("Local"))
        .unwrap_or_else(|| local.clone());
    let updates = Rc::new(Updates::start(&update_root, hwnd));
    let clip_studio_hotkeys = ClipStudioHotkeys::new(&local);
    let clip_studio_recordings = ClipStudioRecordingMonitor::new(clip_studio_hotkeys.path(), {
        let post = poster(hwnd, tx.clone());
        move |event| post(Notice::ClipStudio(event))
    });
    let game_rule_active_signal = GameRuleActiveSignal::new()
        .inspect_err(|message| {
            log.error(
                "Failed to create the Clip Studio game-rule signal.",
                Some(&std::io::Error::other(message.clone())),
            );
        })
        .ok();
    let audio = AudioWorker::start(session, {
        let post = poster(hwnd, tx.clone());
        move |notice| post(Notice::Audio(notice))
    })?;
    let wave = WaveActor::start(settings.wave_link.clone(), local, Some(log.clone()), {
        let post = poster(hwnd, tx);
        move |notice| post(Notice::Wave(notice))
    })?;
    // An isolated run must not register with the user's Discord bridge.
    let stream_audio = noisetoggle_platform::known_folders::profile_root()
        .is_none()
        .then(|| {
            crate::stream_audio::StreamAudioController::start(
                settings.bridge_port,
                settings.bridge_token.clone(),
                &settings.screen_share,
                log.clone(),
            )
        });
    let mut desktop = Desktop {
        hwnd,
        settings,
        log,
        integrations,
        snapshot: TraySnapshot::default(),
        audio,
        wave,
        hook: None,
        foreground_events: None,
        headset: None,
        hud,
        hud_preview: Rc::new(RefCell::new(None)),
        stream_audio,
        tray,
        hotkey,
        clip_studio_hotkeys,
        clip_studio_recordings,
        game_rule_active_signal,
        updates,
        install_started: false,
        settings_dirty: false,
        game_rule_active: false,
        game_rule_transitioning: false,
        _icon: icon,
        rx,
        status: String::new(),
        busy: false,
        settings_pending: 0,
        registered_hotkey,
        reverting_hotkey: false,
        pending_modal: None,
        modal_active: false,
        exit_requested: false,
        shutting_down: false,
        provider_available: true,
    };
    let clip_studio_watch_error =
        watch_clip_studio_hotkey_changes(window.hwnd(), WM_APP_CLIP_STUDIO_PREFERENCES).err();
    desktop.reload_clip_studio_preferences();
    desktop.refresh_wheel_inputs();
    desktop.sync_snapshot();
    desktop.set_status(tray_items::mode_status_label(
        &desktop.snapshot.mode,
        &desktop.snapshot.hotkey,
    ));
    if let Some(error) = &startup_hotkey_error {
        desktop
            .log
            .error("Could not register the saved global hotkey.", Some(error));
        desktop.balloon(
            "NoiseToggle hotkey unavailable",
            &format!(
                "{error} NoiseToggle started without a global hotkey; choose a different hotkey in Settings to restore it."
            ),
            Severity::Warning,
        );
    }
    *slot.borrow_mut() = Some(desktop);
    if let Some(message) = clip_studio_watch_error
        && let Some(desktop) = slot.borrow().as_ref()
    {
        desktop.log.error(
            "Failed to watch Clip Studio hotkey preferences.",
            Some(&std::io::Error::other(message)),
        );
    }
    if unsafe { SetTimer(Some(window.hwnd()), GAME_TIMER_ID, GAME_POLL_MS, None) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    if let Some(desktop) = slot.borrow_mut().as_mut() {
        desktop.maybe_install();
    }

    let code = window.run(|| run_pending_modals(&slot));
    drop(slot.borrow_mut().take());
    if code == -1 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use noisetoggle_config::{ToggleMode, WaveLinkSettings};

    #[test]
    fn failed_hotkey_registration_keeps_the_previous_value_once() {
        let previous = Some("Ctrl+Alt+K".to_owned());
        let attempted = Some("Ctrl+Shift+F12".to_owned());
        assert_eq!(
            hotkey_after_failed_registration(&previous, &attempted),
            Some(previous.clone())
        );

        // Applying unrelated settings while the saved hotkey is still the one
        // that cannot register must not queue an endless revert loop.
        assert_eq!(hotkey_after_failed_registration(&previous, &previous), None);

        // With no previously configured text, clearing the failed value is the
        // only way to keep the next launch from retrying it.
        assert_eq!(
            hotkey_after_failed_registration(&None, &attempted),
            Some(None)
        );
        assert_eq!(hotkey_after_failed_registration(&None, &None), None);
    }

    #[test]
    fn dialog_ack_merges_dialog_fields_without_reverting_latest_unrelated_values() {
        let mut current = AppSettings {
            bridge_token: "keep-current-token".to_owned(),
            last_mode: ToggleMode::KRISP,
            use_icue_broadcast: true,
            ..AppSettings::default()
        };

        let saved = AppSettings {
            hotkey: Some("Ctrl+Alt+J".to_owned()),
            start_with_windows: true,
            auto_switch_for_games: true,
            wave_link: WaveLinkSettings {
                step_percent: 9,
                ..WaveLinkSettings::default()
            },
            bridge_token: "stale-dialog-snapshot".to_owned(),
            last_mode: ToggleMode::BROADCAST,
            use_icue_broadcast: false,
            ..AppSettings::default()
        };

        merge_dialog_settings(&mut current, &saved);

        assert_eq!(current.hotkey.as_deref(), Some("Ctrl+Alt+J"));
        assert!(current.start_with_windows);
        assert!(current.auto_switch_for_games);
        assert_eq!(current.wave_link.step_percent, 9);
        assert_eq!(current.bridge_token, "keep-current-token");
        assert_eq!(current.last_mode, ToggleMode::KRISP);
        assert!(current.use_icue_broadcast);
    }
}
