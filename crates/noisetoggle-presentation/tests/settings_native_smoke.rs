#![cfg(windows)]

//! Private-desktop smoke test for the modal settings shell.
//!
//! The worker thread creates a disposable desktop, owns a private window, and
//! runs `settings_dialog::show`. A driver thread attaches to the same desktop,
//! navigates through `WM_COMMAND`, and activates the actual Apply and Cancel
//! buttons. The test never switches desktops or sends global input.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::null;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use noisetoggle_config::{AppSettings, GameRule};
use noisetoggle_core::settings_draft::SettingsDraft;
use noisetoggle_presentation::message_window::HiddenMessageWindow;
use noisetoggle_presentation::settings_apps_native::AppActions;
use noisetoggle_presentation::settings_dialog::{self, SettingsStatus};
use noisetoggle_presentation::settings_integrations::{
    Detected, IntegrationAction, IntegrationActions, IntegrationStatus,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateCompatibleDC, DeleteDC, GetBkColor};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::WindowsAndMessaging::{
    BM_CLICK, EnumChildWindows, EnumWindows, GetClassNameW, GetDlgCtrlID, GetSystemMetrics,
    GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible, PostMessageW,
    PostThreadMessageW, SM_CMONITORS, SendMessageW, SetWindowTextW, WM_APP, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLORLISTBOX, WM_HOTKEY, WM_QUIT, WM_TIMER,
};
use windows::core::{BOOL, PCWSTR};

const DESKTOP_CREATEWINDOW: u32 = 0x0002;
const DESKTOP_ENUMERATE: u32 = 0x0040;
const DESKTOP_READOBJECTS: u32 = 0x0001;
const DESKTOP_WRITEOBJECTS: u32 = 0x0080;

// Modal button and control ids from `settings_dialog`, `settings_general_native`,
// `settings_apps_native` and `settings_wave_native`.
const ID_NAV_GENERAL: usize = 3001;
const ID_NAV_APPS: usize = 3002;
const ID_NAV_WAVE: usize = 3003;
const ID_APPLY: usize = 3004;
const ID_CANCEL: usize = 3005;
const ID_NAV_INTEGRATIONS: usize = 3006;
const ID_HOTKEY: i32 = 2001;
const ID_APPS_TOGGLE: i32 = 2101;
const ID_RULE_LIST: i32 = 2102;
const ID_ADD_RUNNING: usize = 2104;
const ID_WAVE_TOGGLE: i32 = 1001;
const ID_INTEGRATION_INSTALL_DISCORD: i32 = 7101;
const ID_SCREEN_SHARE_EXCLUDE_WAVE_LINK: usize = 7111;
const ID_SCREEN_SHARE_ADD: usize = 7113;
const ID_SCREEN_SHARE_REMOVE: usize = 7114;

const DIALOG_TITLE: &str = "NoiseToggle Settings";
const DIALOG_CLASS_PREFIX: &str = "NoiseToggle.SettingsForm.";
const EDITED_HOTKEY: &str = "Ctrl+Shift+F9";
const SECOND_HOTKEY: &str = "Ctrl+Shift+F10";
const WAVE_UNAVAILABLE: &str = "Wave Link wheel: test connection lost";
const WORKER_DEADLINE: Duration = Duration::from_secs(30);

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateDesktopW(
        desktop: *const u16,
        device: *const u16,
        dev_mode: *const c_void,
        flags: u32,
        desired_access: u32,
        security_attributes: *const c_void,
    ) -> *mut c_void;
    fn SetThreadDesktop(desktop: *mut c_void) -> BOOL;
    fn CloseDesktop(desktop: *mut c_void) -> BOOL;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn baseline_settings() -> AppSettings {
    AppSettings {
        hotkey: Some("Ctrl+Alt+K".to_owned()),
        bridge_token: "settings-native-smoke-token".to_owned(),
        ..AppSettings::default()
    }
}

fn describe_difference(actual: &AppSettings, expected: &AppSettings) -> Option<String> {
    if actual.hotkey != expected.hotkey {
        return Some(format!(
            "hotkey actual {:?}, expected {:?}",
            actual.hotkey, expected.hotkey
        ));
    }
    if actual.bridge_token != expected.bridge_token {
        return Some("bridge_token changed".to_owned());
    }
    if actual.bridge_port != expected.bridge_port {
        return Some(format!(
            "bridge_port actual {}, expected {}",
            actual.bridge_port, expected.bridge_port
        ));
    }
    if actual.broadcast_bridge_port != expected.broadcast_bridge_port {
        return Some(format!(
            "broadcast_bridge_port actual {}, expected {}",
            actual.broadcast_bridge_port, expected.broadcast_bridge_port
        ));
    }
    if actual.use_icue_broadcast != expected.use_icue_broadcast {
        return Some("use_icue_broadcast changed".to_owned());
    }
    if actual.last_mode != expected.last_mode {
        return Some(format!(
            "last_mode actual {:?}, expected {:?}",
            actual.last_mode, expected.last_mode
        ));
    }
    if actual.start_with_windows != expected.start_with_windows {
        return Some("start_with_windows changed".to_owned());
    }
    if actual.auto_switch_for_games != expected.auto_switch_for_games {
        return Some("auto_switch_for_games changed".to_owned());
    }
    if actual.game_processes != expected.game_processes {
        return Some(format!(
            "game_processes actual {:?}, expected {:?}",
            actual.game_processes, expected.game_processes
        ));
    }
    if actual.game_rules != expected.game_rules {
        return Some(format!(
            "game_rules actual {:?}, expected {:?}",
            actual.game_rules, expected.game_rules
        ));
    }
    if actual.wave_link != expected.wave_link {
        return Some(format!(
            "wave_link actual {:?}, expected {:?}",
            actual.wave_link, expected.wave_link
        ));
    }
    if actual.screen_share != expected.screen_share {
        return Some(format!(
            "screen_share actual {:?}, expected {:?}",
            actual.screen_share, expected.screen_share
        ));
    }
    None
}

struct MockActions {
    list_background_is_dark: Rc<Cell<bool>>,
}

fn picked_rule() -> GameRule {
    GameRule {
        process_name: "test-game.exe".to_owned(),
        broadcast_noise_removal_enabled: true,
        krisp_enabled: false,
    }
}

impl AppActions for MockActions {
    fn running_process(&self, owner: HWND) -> Option<GameRule> {
        if let Some(list) = find_child(owner, ID_RULE_LIST) {
            let hdc = unsafe { CreateCompatibleDC(None) };
            if !hdc.is_invalid() {
                let brush = unsafe {
                    SendMessageW(
                        owner,
                        WM_CTLCOLORLISTBOX,
                        Some(WPARAM(hdc.0 as usize)),
                        Some(LPARAM(list.0 as isize)),
                    )
                };
                // COLORREF stores the shared field color (#25262A) in BGR order.
                self.list_background_is_dark
                    .set(brush.0 != 0 && unsafe { GetBkColor(hdc).0 } == 0x2A_26_25);
                let _ = unsafe { DeleteDC(hdc) };
            }
        }
        Some(picked_rule())
    }

    fn scan_games(&self, _owner: HWND, _existing: &[GameRule]) -> Vec<GameRule> {
        Vec::new()
    }

    fn format_hotkey(
        &self,
        _vk: u32,
        _ctrl: bool,
        _alt: bool,
        _shift: bool,
        _win: bool,
    ) -> Result<String, String> {
        Err("the settings smoke drives the edit text directly".to_owned())
    }
}

struct FakeIntegrations;

impl IntegrationActions for FakeIntegrations {
    fn status(&self) -> IntegrationStatus {
        IntegrationStatus {
            discord: Detected::Unknown,
            broadcast: Detected::Unknown,
            broadcast_backup_available: None,
        }
    }

    fn run(&self, _owner: HWND, _action: IntegrationAction) -> Result<String, String> {
        Ok("test action completed".to_owned())
    }
}

struct PrivateDesktop(*mut c_void);

impl PrivateDesktop {
    fn create(name: &str) -> Result<Self, String> {
        let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let access =
            DESKTOP_READOBJECTS | DESKTOP_CREATEWINDOW | DESKTOP_ENUMERATE | DESKTOP_WRITEOBJECTS;
        let handle = unsafe { CreateDesktopW(name.as_ptr(), null(), null(), 0, access, null()) };
        if handle.is_null() {
            return Err(format!(
                "CreateDesktopW failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(Self(handle))
    }

    fn attach_current_thread(&self) -> Result<(), String> {
        if unsafe { SetThreadDesktop(self.0) }.as_bool() {
            Ok(())
        } else {
            Err(format!(
                "SetThreadDesktop failed: {}",
                std::io::Error::last_os_error()
            ))
        }
    }
}

impl Drop for PrivateDesktop {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseDesktop(self.0);
        }
    }
}

struct Ready {
    thread_id: u32,
    desktop_name: String,
}

struct Outcome {
    applied: Vec<AppSettings>,
    driver: Result<(), String>,
}

struct WorkerGuard {
    thread_id: u32,
    worker: Option<JoinHandle<()>>,
    deadline: Instant,
}

impl WorkerGuard {
    fn new(thread_id: u32, worker: JoinHandle<()>, deadline: Instant) -> Self {
        Self {
            thread_id,
            worker: Some(worker),
            deadline,
        }
    }

    fn deadline(&self) -> Instant {
        self.deadline
    }
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[test]
fn private_desktop_settings_navigation_apply_cancel_smoke() {
    let original = baseline_settings();
    let ui_state_path = std::env::temp_dir().join(format!(
        "noisetoggle-settings-smoke-ui-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&ui_state_path);
    unsafe {
        std::env::set_var("NOISETOGGLE_UI_STATE_PATH", &ui_state_path);
    }
    let worker_settings = original.clone();
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let (start_tx, start_rx) = mpsc::channel::<Instant>();
    let (result_tx, result_rx) = mpsc::channel::<Outcome>();

    let worker = thread::Builder::new()
        .name("settings-private-desktop-smoke".to_owned())
        .spawn(move || run_worker(worker_settings, ready_tx, start_rx, result_tx))
        .expect("failed to start the settings smoke worker thread");

    let ready = match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(ready)) => ready,
        Ok(Err(error)) => {
            let _ = worker.join();
            panic!("settings smoke worker setup failed: {error}");
        }
        Err(error) => {
            let _ = worker.join();
            panic!("settings smoke worker did not become ready: {error}");
        }
    };
    let guard = WorkerGuard::new(ready.thread_id, worker, Instant::now() + WORKER_DEADLINE);
    start_tx
        .send(guard.deadline())
        .expect("settings smoke worker stopped before the dialog was requested");

    let remaining = guard.deadline().saturating_duration_since(Instant::now());
    let outcome = match result_rx.recv_timeout(remaining) {
        Ok(outcome) => outcome,
        Err(error) => panic!("settings smoke worker did not finish before the deadline: {error}"),
    };

    let mut expected = original.clone();
    let mut draft = SettingsDraft::new(&original);
    draft.hotkey = EDITED_HOTKEY.to_owned();
    draft.add_or_update(picked_rule());
    draft.screen_share.exclude_wave_link = false;
    draft.add_screen_share_exclusion(&picked_rule().process_name);
    draft.apply(
        &mut expected,
        unsafe { GetSystemMetrics(SM_CMONITORS) }.max(1),
    );

    if let Err(error) = outcome.driver {
        panic!("settings dialog navigation failed: {error}");
    }
    assert_eq!(outcome.applied.len(), 2, "only Apply should submit edits");
    let applied = &outcome.applied[0];
    assert!(
        *applied == expected,
        "Apply must return exactly the draft values, including the edited hotkey{}",
        describe_difference(applied, &expected)
            .map(|difference| format!(": {difference}"))
            .unwrap_or_default()
    );
    expected.hotkey = Some(SECOND_HOTKEY.to_owned());
    assert_eq!(outcome.applied[1], expected);
    let _ = std::fs::remove_file(&ui_state_path);

    eprintln!(
        "settings smoke passed on private desktop {desktop:?}; nested hotkey and timer dispatched; page navigation verified; Apply submitted both hotkeys and preserved the picked app-rule action while Settings stayed open; Cancel and window close submitted nothing",
        desktop = ready.desktop_name,
    );
}

fn run_worker(
    settings: AppSettings,
    ready_tx: SyncSender<Result<Ready, String>>,
    start_rx: Receiver<Instant>,
    result_tx: Sender<Outcome>,
) {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let desktop_name = format!("NoiseToggle.SettingsSmoke.{}.{}", std::process::id(), nonce);
    let desktop = match PrivateDesktop::create(&desktop_name) {
        Ok(desktop) => desktop,
        Err(error) => {
            let _ = ready_tx.send(Err(error));
            return;
        }
    };
    if let Err(error) = desktop.attach_current_thread() {
        let _ = ready_tx.send(Err(error));
        return;
    }
    let (lifecycle_tx, lifecycle_rx) = mpsc::channel();
    let window = match HiddenMessageWindow::new(Box::new(move |_, message, _, _| match message {
        WM_HOTKEY | WM_TIMER => {
            let _ = lifecycle_tx.send(message);
            Some(LRESULT(0))
        }
        _ => None,
    })) {
        Ok(window) => window,
        Err(error) => {
            let _ = ready_tx.send(Err(error.to_string()));
            return;
        }
    };
    let owner = window.hwnd();
    let thread_id = unsafe { GetCurrentThreadId() };
    let ready = Ready {
        thread_id,
        desktop_name,
    };
    if ready_tx.send(Ok(ready)).is_err() {
        return;
    }
    let deadline = match start_rx.recv() {
        Ok(deadline) => deadline,
        Err(_) => return,
    };

    let abort = Arc::new(AtomicBool::new(false));
    let (apply_tx, apply_rx) = mpsc::channel();
    let driver = {
        let abort = Arc::clone(&abort);
        let desktop = desktop.0 as isize;
        let owner = owner.0 as isize;
        thread::Builder::new()
            .name("settings-private-desktop-driver".to_owned())
            .spawn(move || {
                drive(
                    desktop,
                    owner,
                    thread_id,
                    deadline,
                    abort,
                    lifecycle_rx,
                    apply_rx,
                )
            })
            .expect("failed to start the settings driver thread")
    };

    let dark_list = Rc::new(Cell::new(false));
    let actions: Rc<dyn AppActions> = Rc::new(MockActions {
        list_background_is_dark: Rc::clone(&dark_list),
    });
    let apply_draft = |draft: SettingsDraft| {
        let mut candidate = settings.clone();
        draft.apply(&mut candidate, unsafe { GetSystemMetrics(SM_CMONITORS) });
        candidate
    };
    let mut applied = Vec::new();
    let mut on_apply = |draft: SettingsDraft| {
        let _ = apply_tx.send(draft.hotkey.clone());
        applied.push(apply_draft(draft));
    };
    unsafe { PostMessageW(Some(owner), WM_APP, WPARAM(0), LPARAM(0)).unwrap() };
    window.run(|| {
        let configured_hotkey = settings.hotkey.clone().unwrap_or_default();
        settings_dialog::show_with_status(
            owner,
            SettingsDraft::new(&settings),
            Rc::clone(&actions),
            Rc::new(FakeIntegrations),
            move || SettingsStatus {
                mode: "Krisp".to_owned(),
                hotkey: configured_hotkey.clone(),
                wave_link: WAVE_UNAVAILABLE.to_owned(),
                ..SettingsStatus::default()
            },
            &mut on_apply,
        );
        if !abort.load(Ordering::SeqCst) {
            settings_dialog::show(
                owner,
                SettingsDraft::new(&settings),
                Rc::clone(&actions),
                Rc::new(FakeIntegrations),
                &mut on_apply,
            );
        }
        window.post_quit(0);
    });
    let driver = driver
        .join()
        .unwrap_or_else(|_| Err("the settings driver thread panicked".to_owned()))
        .and_then(|()| {
            if dark_list.get() {
                Ok(())
            } else {
                Err(
                    "the rules list must keep its dark colors during a reentrant command"
                        .to_owned(),
                )
            }
        });
    let _ = result_tx.send(Outcome { applied, driver });
}

fn drive(
    desktop: isize,
    owner: isize,
    worker_thread_id: u32,
    deadline: Instant,
    abort: Arc<AtomicBool>,
    lifecycle_rx: Receiver<u32>,
    apply_rx: Receiver<String>,
) -> Result<(), String> {
    if let Err(error) = attach_desktop(desktop) {
        abort.store(true, Ordering::SeqCst);
        return Err(error);
    }

    let dialog = match wait_for_dialog(worker_thread_id, deadline) {
        Ok(dialog) => dialog,
        Err(error) => {
            abort.store(true, Ordering::SeqCst);
            return Err(error);
        }
    };
    if let Err(error) = verify_nested_dispatch(HWND(owner as *mut c_void), &lifecycle_rx)
        .and_then(|()| drive_apply(dialog, &apply_rx))
    {
        abort.store(true, Ordering::SeqCst);
        cancel_if_open(dialog);
        return Err(error);
    }
    if let Err(error) = wait_for_destroyed(dialog, deadline) {
        abort.store(true, Ordering::SeqCst);
        return Err(error);
    }

    let dialog = match wait_for_dialog(worker_thread_id, deadline) {
        Ok(dialog) => dialog,
        Err(error) => {
            abort.store(true, Ordering::SeqCst);
            return Err(error);
        }
    };
    unsafe { SendMessageW(dialog, WM_CLOSE, None, None) };
    wait_for_destroyed(dialog, deadline)
}

fn verify_nested_dispatch(owner: HWND, lifecycle_rx: &Receiver<u32>) -> Result<(), String> {
    for message in [WM_HOTKEY, WM_TIMER] {
        unsafe { PostMessageW(Some(owner), message, WPARAM(0), LPARAM(0)) }
            .map_err(|error| format!("failed to post lifecycle message {message:#x}: {error}"))?;
        let received = lifecycle_rx
            .recv_timeout(Duration::from_secs(2))
            .map_err(|error| {
                format!("hidden owner did not handle {message:#x} during Settings: {error}")
            })?;
        if received != message {
            return Err(format!(
                "expected message {message:#x}, received {received:#x}"
            ));
        }
    }
    Ok(())
}

fn attach_desktop(desktop: isize) -> Result<(), String> {
    if unsafe { SetThreadDesktop(desktop as *mut c_void) }.as_bool() {
        Ok(())
    } else {
        Err(format!(
            "the settings driver could not attach to its private desktop: {}",
            std::io::Error::last_os_error()
        ))
    }
}

fn drive_apply(dialog: HWND, apply_rx: &Receiver<String>) -> Result<(), String> {
    expect_status(dialog, "Krisp")?;
    expect_visible(
        dialog,
        ID_HOTKEY,
        true,
        "General must open on the hotkey field",
    )?;
    expect_visible(
        dialog,
        ID_APPS_TOGGLE,
        false,
        "the apps page must start hidden",
    )?;
    expect_visible(
        dialog,
        ID_WAVE_TOGGLE,
        false,
        "the Wave Link page must start hidden",
    )?;

    send_command(dialog, ID_NAV_APPS);
    expect_visible(
        dialog,
        ID_HOTKEY,
        false,
        "App rules must hide the General page",
    )?;
    expect_visible(
        dialog,
        ID_APPS_TOGGLE,
        true,
        "App rules must show the apps page",
    )?;
    expect_visible(
        dialog,
        ID_WAVE_TOGGLE,
        false,
        "App rules must leave the Wave Link page hidden",
    )?;
    send_command(dialog, ID_ADD_RUNNING);

    send_command(dialog, ID_NAV_WAVE);
    expect_visible(
        dialog,
        ID_HOTKEY,
        false,
        "Wave Link must hide the General page",
    )?;
    expect_visible(
        dialog,
        ID_APPS_TOGGLE,
        false,
        "Wave Link must hide the apps page",
    )?;
    expect_visible(
        dialog,
        ID_WAVE_TOGGLE,
        true,
        "Wave Link must show the Wave Link page",
    )?;
    expect_status(dialog, WAVE_UNAVAILABLE)?;

    send_command(dialog, ID_NAV_INTEGRATIONS);
    expect_visible(
        dialog,
        ID_INTEGRATION_INSTALL_DISCORD,
        true,
        "Integrations must show its maintenance actions",
    )?;
    expect_visible(
        dialog,
        ID_HOTKEY,
        false,
        "Integrations must hide the General page",
    )?;
    expect_visible(
        dialog,
        ID_APPS_TOGGLE,
        false,
        "Integrations must hide the apps page",
    )?;
    expect_visible(
        dialog,
        ID_WAVE_TOGGLE,
        false,
        "Integrations must hide the Wave Link page",
    )?;
    // Maintenance runs immediately and must not submit a settings draft.
    click_button(dialog, ID_INTEGRATION_INSTALL_DISCORD as usize)?;
    // The Discord screen share card edits the draft: switch Wave Link
    // exclusion off, add the picked app, remove it again (Remove must then be
    // disabled) and add it back. Apply below must carry both values.
    expect_enabled(dialog, ID_SCREEN_SHARE_REMOVE, false, "nothing selected")?;
    click_button(dialog, ID_SCREEN_SHARE_EXCLUDE_WAVE_LINK)?;
    click_button(dialog, ID_SCREEN_SHARE_ADD)?;
    expect_enabled(dialog, ID_SCREEN_SHARE_REMOVE, true, "the added app")?;
    expect_enabled(dialog, ID_APPLY, true, "the screen share edit")?;
    click_button(dialog, ID_SCREEN_SHARE_REMOVE)?;
    expect_enabled(dialog, ID_SCREEN_SHARE_REMOVE, false, "an emptied list")?;
    click_button(dialog, ID_SCREEN_SHARE_ADD)?;

    send_command(dialog, ID_NAV_GENERAL);
    expect_visible(
        dialog,
        ID_HOTKEY,
        true,
        "General must bring the hotkey field back",
    )?;
    expect_visible(
        dialog,
        ID_APPS_TOGGLE,
        false,
        "General must hide the apps page",
    )?;
    expect_visible(
        dialog,
        ID_WAVE_TOGGLE,
        false,
        "General must hide the Wave Link page",
    )?;

    for hotkey in [EDITED_HOTKEY, SECOND_HOTKEY] {
        edit_hotkey(dialog, hotkey)?;
        click_button(dialog, ID_APPLY)?;
        let received = apply_rx
            .recv_timeout(Duration::from_secs(2))
            .map_err(|error| format!("Apply did not submit {hotkey:?}: {error}"))?;
        if received != hotkey || !unsafe { IsWindowVisible(dialog) }.as_bool() {
            return Err(format!(
                "Apply must submit {hotkey:?} and leave Settings visible"
            ));
        }
    }
    edit_hotkey(dialog, "Ctrl+Shift+F11")?;
    click_button(dialog, ID_CANCEL)
}

fn expect_status(dialog: HWND, text: &str) -> Result<(), String> {
    struct Search<'a> {
        text: &'a str,
        found: bool,
    }

    unsafe extern "system" fn check(hwnd: HWND, argument: LPARAM) -> BOOL {
        let search = unsafe { &mut *(argument.0 as *mut Search<'_>) };
        if unsafe { IsWindowVisible(hwnd) }.as_bool() && window_text(hwnd).contains(search.text) {
            search.found = true;
        }
        BOOL::from(!search.found)
    }

    let mut search = Search { text, found: false };
    unsafe {
        let _ = EnumChildWindows(
            Some(dialog),
            Some(check),
            LPARAM((&mut search as *mut Search<'_>) as isize),
        );
    }
    if search.found {
        Ok(())
    } else {
        Err(format!("the active page must show status {text:?}"))
    }
}

fn edit_hotkey(dialog: HWND, edited: &str) -> Result<(), String> {
    let hotkey = find_child(dialog, ID_HOTKEY)
        .ok_or_else(|| "the General hotkey field is missing".to_owned())?;
    let text = wide(edited);
    unsafe { SetWindowTextW(hotkey, PCWSTR(text.as_ptr())) }
        .map_err(|error| format!("unable to type into the hotkey field: {error}"))?;
    let readback = window_text(hotkey);
    if readback != edited {
        return Err(format!(
            "the hotkey field read back {readback:?} instead of {edited:?}"
        ));
    }

    Ok(())
}

fn click_button(dialog: HWND, id: usize) -> Result<(), String> {
    let button = find_child(dialog, id as i32)
        .ok_or_else(|| format!("the settings button {id} is missing"))?;
    unsafe {
        SendMessageW(button, BM_CLICK, None, None);
    }
    Ok(())
}

fn expect_enabled(dialog: HWND, id: usize, expected: bool, context: &str) -> Result<(), String> {
    let control = find_child(dialog, id as i32)
        .ok_or_else(|| format!("{context}: control {id} is missing"))?;
    let enabled = unsafe { IsWindowEnabled(control) }.as_bool();
    if enabled == expected {
        Ok(())
    } else {
        Err(format!(
            "{context}: control {id} enabled={enabled}, expected {expected}"
        ))
    }
}

fn send_command(dialog: HWND, id: usize) {
    unsafe {
        SendMessageW(dialog, WM_COMMAND, Some(WPARAM(id)), Some(LPARAM(0)));
    }
}

fn cancel_if_open(dialog: HWND) {
    if unsafe { IsWindow(Some(dialog)) }.as_bool() {
        send_command(dialog, ID_CANCEL);
    }
}

fn expect_visible(dialog: HWND, id: i32, expected: bool, context: &str) -> Result<(), String> {
    let control =
        find_child(dialog, id).ok_or_else(|| format!("{context}: control {id} is missing"))?;
    let visible = unsafe { IsWindowVisible(control) }.as_bool();
    if visible == expected {
        Ok(())
    } else {
        Err(format!(
            "{context}: control {id} visible={visible}, expected {expected}"
        ))
    }
}

struct ChildSearch {
    id: i32,
    found: Option<HWND>,
}

unsafe extern "system" fn find_child_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let search = unsafe { &mut *(lparam.0 as *mut ChildSearch) };
    if unsafe { GetDlgCtrlID(hwnd) } == search.id {
        search.found = Some(hwnd);
        return BOOL(0);
    }
    BOOL(1)
}

fn find_child(root: HWND, id: i32) -> Option<HWND> {
    let mut search = ChildSearch { id, found: None };
    unsafe {
        let _ = EnumChildWindows(
            Some(root),
            Some(find_child_proc),
            LPARAM((&mut search as *mut ChildSearch) as isize),
        );
    }
    search.found
}

struct DialogSearch {
    worker_thread_id: u32,
    found: Option<HWND>,
}

unsafe extern "system" fn find_dialog_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let search = unsafe { &mut *(lparam.0 as *mut DialogSearch) };
    if !window_class(hwnd).starts_with(DIALOG_CLASS_PREFIX) {
        return BOOL(1);
    }
    if window_text(hwnd) != DIALOG_TITLE {
        return BOOL(1);
    }
    let mut process_id = 0;
    let thread_id = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process_id)) };
    if thread_id != search.worker_thread_id || process_id != std::process::id() {
        return BOOL(1);
    }
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return BOOL(1);
    }
    if find_child(hwnd, ID_HOTKEY).is_none() {
        return BOOL(1);
    }
    search.found = Some(hwnd);
    BOOL(0)
}

fn wait_for_dialog(worker_thread_id: u32, deadline: Instant) -> Result<HWND, String> {
    loop {
        let mut search = DialogSearch {
            worker_thread_id,
            found: None,
        };
        unsafe {
            let _ = EnumWindows(
                Some(find_dialog_proc),
                LPARAM((&mut search as *mut DialogSearch) as isize),
            );
        }
        if let Some(hwnd) = search.found {
            return Ok(hwnd);
        }
        if Instant::now() >= deadline {
            return Err("the settings dialog did not appear before the worker deadline".to_owned());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_destroyed(hwnd: HWND, deadline: Instant) -> Result<(), String> {
    loop {
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(
                "the settings dialog did not close after its modal button command".to_owned(),
            );
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn window_text(hwnd: HWND) -> String {
    let mut buffer = [0u16; 260];
    let length = unsafe { GetWindowTextW(hwnd, &mut buffer) }.max(0) as usize;
    String::from_utf16_lossy(&buffer[..length])
}

fn window_class(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) }.max(0) as usize;
    String::from_utf16_lossy(&buffer[..length])
}
