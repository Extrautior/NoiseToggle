#![cfg(windows)]

//! Opt-in 96-DPI client-area captures of the three production settings pages.
//!
//! Set `NOISETOGGLE_SETTINGS_CAPTURE=1` to run this test. It creates a new
//! private desktop, shows the real `settings_dialog::show` on that desktop, and
//! writes its client area to a temporary directory (or the directory named by
//! `NOISETOGGLE_SETTINGS_CAPTURE_DIR`). The process and worker are made
//! DPI-unaware so the dialog is laid out at its default 980 x 660 logical size.
//!
//! `PrintWindow` with `PW_CLIENTONLY` supplies the card surfaces and controls.
//! Standard static controls can print an opaque rectangle through
//! `PrintWindow`, so their text pixels are taken from a `WM_PRINT` pass and
//! composited over a second `PrintWindow` made while those labels are hidden.
//! No desktop is switched, no settings file is loaded or saved, and no global
//! input is sent.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use noisetoggle_config::{AppSettings, GameRule};
use noisetoggle_core::settings_draft::SettingsDraft;
use noisetoggle_presentation::settings_apps_native::AppActions;
use noisetoggle_presentation::settings_dialog::{self, SettingsStatus};
use noisetoggle_presentation::settings_integrations::{
    Detected, IntegrationAction, IntegrationActions, IntegrationStatus,
};
use noisetoggle_presentation::settings_updates::{
    UpdateActions, UpdateInstallMode, UpdatePageState, UpdatePreferences, UpdatesStatus,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, ClientToScreen, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, HDC, HGDIOBJ, RDW_ALLCHILDREN,
    RDW_ERASE, RDW_INVALIDATE, RedrawWindow, ReleaseDC, SelectObject,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_UNAWARE, GetDpiForSystem, SetProcessDpiAwarenessContext,
    SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, EnumChildWindows, EnumWindows, GetClassNameW, GetClientRect,
    GetDlgCtrlID, GetParent, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsWindow,
    IsWindowVisible, PRF_CHILDREN, PRF_CLIENT, PRF_ERASEBKGND, PostThreadMessageW, SendMessageW,
    WINDOW_EX_STYLE, WM_APP, WM_COMMAND, WM_PRINT, WM_QUIT, WS_POPUP,
};
use windows::core::{BOOL, w};

const DESKTOP_CREATEWINDOW: u32 = 0x0002;
const DESKTOP_ENUMERATE: u32 = 0x0040;
const DESKTOP_READOBJECTS: u32 = 0x0001;
const DESKTOP_WRITEOBJECTS: u32 = 0x0080;

const ID_NAV_GENERAL: usize = 3001;
const ID_NAV_APPS: usize = 3002;
const ID_NAV_WAVE: usize = 3003;
const ID_NAV_INTEGRATIONS: usize = 3006;
const ID_NAV_UPDATES: usize = 3007;
const ID_CANCEL: usize = 3005;
const ID_HOTKEY: i32 = 2001;
const ID_APPS_TOGGLE: i32 = 2101;
const ID_WAVE_TOGGLE: i32 = 1001;
const ID_INTEGRATION_INSTALL_DISCORD: i32 = 7101;
const ID_UPDATES_CHECK: i32 = 7401;

const DIALOG_TITLE: &str = "NoiseToggle Settings";
const DIALOG_CLASS_PREFIX: &str = "NoiseToggle.SettingsForm.";
const OUTPUT_WIDTH: i32 = 980;
const OUTPUT_HEIGHT: i32 = 760;
const OUTPUT_DPI: u32 = 96;
const WORKER_DEADLINE: Duration = Duration::from_secs(45);
const READY_TIMEOUT: Duration = Duration::from_secs(10);

const CAPTURE_OPT_IN: &str = "NOISETOGGLE_SETTINGS_CAPTURE";
const CAPTURE_DIRECTORY: &str = "NOISETOGGLE_SETTINGS_CAPTURE_DIR";
/// When set, the Updates page capture is also copied here (the coordinator
/// review path, e.g. `...\reports\w4a-updates-page.png`).
const UPDATES_CAPTURE_PATH: &str = "NOISETOGGLE_UPDATES_CAPTURE_PATH";
const CAPTURE_REQUEST: u32 = WM_APP + 1;
const PAGES: [(&str, &str, usize, i32); 5] = [
    ("General", "01-general.png", ID_NAV_GENERAL, ID_HOTKEY),
    ("App rules", "02-app-rules.png", ID_NAV_APPS, ID_APPS_TOGGLE),
    ("Wave Link", "03-wave-link.png", ID_NAV_WAVE, ID_WAVE_TOGGLE),
    (
        "Integrations",
        "04-integrations.png",
        ID_NAV_INTEGRATIONS,
        ID_INTEGRATION_INSTALL_DISCORD,
    ),
    (
        "Updates",
        "05-updates.png",
        ID_NAV_UPDATES,
        ID_UPDATES_CHECK,
    ),
];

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
    fn PrintWindow(hwnd: *mut c_void, hdc: *mut c_void, flags: u32) -> BOOL;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

struct MockActions;

impl AppActions for MockActions {
    fn running_process(&self, _owner: HWND) -> Option<GameRule> {
        None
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
        Err("the capture does not edit the hotkey".to_owned())
    }
}

struct FakeIntegrations;

impl IntegrationActions for FakeIntegrations {
    fn status(&self) -> IntegrationStatus {
        IntegrationStatus {
            discord: Detected::Unknown,
            broadcast: Detected::Present("NVIDIA Broadcast bridge detected.".to_owned()),
            broadcast_backup_available: Some(true),
        }
    }

    fn run(&self, _owner: HWND, _action: IntegrationAction) -> Result<String, String> {
        unreachable!("the capture never runs a maintenance action")
    }
}

/// Deterministic Updates page content: a staged release with notes and links.
struct FakeUpdates;

impl UpdateActions for FakeUpdates {
    fn status(&self) -> UpdatesStatus {
        UpdatesStatus {
            installed_version: "1.0.0".to_owned(),
            latest_version: Some("1.1.0".to_owned()),
            state: UpdatePageState::Ready {
                version: "1.1.0".to_owned(),
                notes: "NoiseToggle 1.1.0\n\n- Signed automatic updates and a new Updates settings page.\n- Clip Studio discovery follows the installer registry keys.\n- Automatic installs wait for a safe moment and restart cleanly.".to_owned(),
                html_url: "https://github.com/Extrautior/NoiseToggle/releases/tag/v1.1.0".to_owned(),
            },
            preferences: UpdatePreferences {
                auto_check: true,
                auto_download: true,
                install_mode: UpdateInstallMode::Ask,
            },
        }
    }

    fn check_now(&self) {}

    fn download_now(&self) {}

    fn install_now(&self) {}

    fn set_preferences(&self, _preferences: UpdatePreferences) {}
}

struct PrivateDesktop(*mut c_void);

impl PrivateDesktop {
    fn create(name: &str) -> Result<Self, String> {
        let name = wide(name);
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
    dpi: u32,
    dpi_context: String,
}

struct Outcome {
    evidence: Option<CaptureEvidence>,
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

#[derive(Clone)]
struct CaptureEvidence {
    desktop_name: String,
    dpi: u32,
    dpi_context: String,
    client_width: i32,
    client_height: i32,
    output_directory: PathBuf,
    captures: Vec<CaptureRecord>,
    controls: Vec<ControlEvidence>,
}

#[derive(Clone)]
struct CaptureRecord {
    page: &'static str,
    file: &'static str,
    width: i32,
    height: i32,
    unique_colors: usize,
    non_background_pixels: usize,
    method: &'static str,
    print_window_result: bool,
    print_window_error: u32,
    wm_print_result: Option<isize>,
}

#[derive(Clone, Copy)]
struct ImageRect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

#[derive(Clone, Copy)]
struct StaticLabel {
    bounds: ImageRect,
}

#[derive(Clone, Debug)]
struct DirectPrintEvidence {
    print_window_returned: bool,
    print_window_error: u32,
    print_window_unique_colors: usize,
    print_window_dominant_pixels: usize,
    wm_print_result: Option<isize>,
    wm_print_unique_colors: usize,
    wm_print_dominant_pixels: usize,
}

#[derive(Clone)]
struct ControlEvidence {
    page: &'static str,
    id: i32,
    class: String,
    text: String,
    visible: bool,
    bounds: ImageRect,
    unique_colors: usize,
    dominant_pixels: usize,
    corner_color: u32,
    center_color: u32,
    direct_print: Option<DirectPrintEvidence>,
}

#[test]
fn candidate_settings_capture_96_dpi() {
    if std::env::var(CAPTURE_OPT_IN).as_deref() != Ok("1") {
        eprintln!(
            "settings capture skipped; set {CAPTURE_OPT_IN}=1 to run the opt-in private-desktop capture"
        );
        return;
    }

    let dpi_context = set_process_dpi_unaware();
    let ui_state_path = std::env::temp_dir().join(format!(
        "noisetoggle-settings-capture-ui-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&ui_state_path);
    unsafe {
        std::env::set_var("NOISETOGGLE_UI_STATE_PATH", &ui_state_path);
    }
    let original = AppSettings {
        hotkey: Some("Ctrl+Alt+K".to_owned()),
        bridge_token: "settings-capture-fixture-token".to_owned(),
        auto_switch_for_games: true,
        game_rules: vec![GameRule {
            process_name: "cs2.exe".to_owned(),
            broadcast_noise_removal_enabled: false,
            krisp_enabled: true,
        }],
        ..AppSettings::default()
    };
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let (start_tx, start_rx) = mpsc::channel::<Instant>();
    let (result_tx, result_rx) = mpsc::channel::<Outcome>();

    let worker = thread::Builder::new()
        .name("settings-capture-private-desktop".to_owned())
        .spawn(move || run_worker(original, dpi_context, ready_tx, start_rx, result_tx))
        .expect("failed to start the settings capture worker");

    let ready = match ready_rx.recv_timeout(READY_TIMEOUT) {
        Ok(Ok(ready)) => ready,
        Ok(Err(error)) => {
            let _ = worker.join();
            panic!("settings capture worker setup failed: {error}");
        }
        Err(error) => {
            let _ = worker.join();
            panic!("settings capture worker did not become ready: {error}");
        }
    };
    let desktop_name = ready.desktop_name.clone();
    let dpi_context = ready.dpi_context.clone();
    let guard = WorkerGuard::new(ready.thread_id, worker, Instant::now() + WORKER_DEADLINE);
    start_tx
        .send(guard.deadline())
        .expect("settings capture worker stopped before the dialog was requested");

    let remaining = guard.deadline().saturating_duration_since(Instant::now());
    let outcome = match result_rx.recv_timeout(remaining) {
        Ok(outcome) => outcome,
        Err(error) => panic!("settings capture did not finish before the deadline: {error}"),
    };
    outcome
        .driver
        .unwrap_or_else(|error| panic!("settings capture failed: {error}"));
    let evidence = outcome
        .evidence
        .expect("a successful capture must return its evidence");

    if ready.dpi != OUTPUT_DPI || evidence.dpi != OUTPUT_DPI {
        panic!(
            "capture was not rendered at 96 DPI: worker={} evidence={}",
            ready.dpi, evidence.dpi
        );
    }
    if evidence.client_width != OUTPUT_WIDTH || evidence.client_height != OUTPUT_HEIGHT {
        panic!(
            "dialog client area was {} x {}, expected {OUTPUT_WIDTH} x {OUTPUT_HEIGHT}",
            evidence.client_width, evidence.client_height
        );
    }
    assert_eq!(
        evidence.captures.len(),
        PAGES.len(),
        "all settings pages must be captured"
    );

    for record in &evidence.captures {
        assert_eq!(record.width, OUTPUT_WIDTH);
        assert_eq!(record.height, OUTPUT_HEIGHT);
        assert!(
            record.unique_colors >= 32,
            "{} capture has only {} unique colors",
            record.page,
            record.unique_colors
        );
        assert!(
            record.non_background_pixels >= (OUTPUT_WIDTH * OUTPUT_HEIGHT / 20) as usize,
            "{} capture appears mostly blank ({} non-background pixels)",
            record.page,
            record.non_background_pixels
        );
        eprintln!(
            "capture {} page={:?} size={}x{} unique_colors={} non_background_pixels={} method={} PrintWindow={} win32_error={} WM_PRINT={:?}",
            record.file,
            record.page,
            record.width,
            record.height,
            record.unique_colors,
            record.non_background_pixels,
            record.method,
            record.print_window_result,
            record.print_window_error,
            record.wm_print_result,
        );
    }

    // The sidebar is outside the page windows: every capture must show the
    // second navigation row ("App rules") with rendered text pixels. A partial
    // repaint/erase that clears this row must not slip through again.
    for page in [
        "General",
        "App rules",
        "Wave Link",
        "Integrations",
        "Updates",
    ] {
        let nav = evidence
            .controls
            .iter()
            .find(|control| control.page == page && control.id == 3002)
            .unwrap_or_else(|| panic!("the {page:?} capture lost the App rules nav row"));
        assert_eq!(nav.class, "BUTTON");
        assert_eq!(nav.text, "App rules");
        assert!(nav.visible, "the App rules nav row is not visible");
        assert!(
            nav.unique_colors >= 2,
            "the App rules nav row is blank in the {page:?} capture"
        );
        assert!(
            nav.dominant_pixels < (nav.bounds.width * nav.bounds.height) as usize,
            "the App rules nav row has no rendered text pixels in the {page:?} capture"
        );
    }

    if let Ok(target) = std::env::var(UPDATES_CAPTURE_PATH) {
        let updates = evidence
            .captures
            .iter()
            .find(|record| record.page == "Updates")
            .expect("the Updates page capture");
        let source = evidence.output_directory.join(updates.file);
        let target = PathBuf::from(target);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("create the Updates capture directory");
        }
        fs::copy(&source, &target).expect("copy the Updates page capture");
        eprintln!("updates page capture written to {}", target.display());
    }

    let hotkey = control_by_id(&evidence, "General", 2001);
    assert_eq!(hotkey.class, "EDIT");
    assert_eq!(hotkey.text, "Ctrl+Alt+K");
    assert_control_rect(hotkey, 682, 256, 246, 36);
    assert!(hotkey.unique_colors >= 4);
    assert!(hotkey.dominant_pixels < (246 * 36) as usize);
    assert_eq!(hotkey.center_color, 0x25_26_2A);
    let direct = hotkey
        .direct_print
        .as_ref()
        .expect("the hotkey EDIT must have a direct print result");
    assert!(
        direct.print_window_unique_colors >= 2 || direct.wm_print_unique_colors >= 2,
        "direct hotkey EDIT printing produced no visible variation: {direct:?}"
    );

    let apps_text = [
        "Automatic switching",
        "Apply a saved audio mode while a matching process is running.",
        "Process",
        "Action",
    ];
    for text in apps_text {
        let control = control_by_text(&evidence, "App rules", text);
        assert!(control.visible, "App rules label {text:?} is not visible");
        assert!(
            control.unique_colors >= 2,
            "App rules label {text:?} is blank"
        );
        assert!(
            control.dominant_pixels < (control.bounds.width * control.bounds.height) as usize,
            "App rules label {text:?} has no rendered text pixels"
        );
    }
    let rules_list = control_by_id(&evidence, "App rules", 2102);
    assert_eq!(rules_list.class, "LISTBOX");
    assert_control_rect(rules_list, 262, 360, 472, 166);
    let process_edit = control_by_id(&evidence, "App rules", 2106);
    assert_eq!(process_edit.class, "EDIT");
    assert_control_rect(process_edit, 262, 562, 200, 36);
    let action_combo = control_by_id(&evidence, "App rules", 2107);
    assert_eq!(action_combo.class, "COMBOBOX");
    assert_control_rect(action_combo, 470, 562, 276, 36);
    assert!(action_combo.unique_colors >= 4);

    let wave_fields = [
        (
            1010,
            "5",
            ImageRect {
                x: 292,
                y: 592,
                width: 50,
                height: 20,
            },
        ),
        (
            1011,
            "2",
            ImageRect {
                x: 452,
                y: 592,
                width: 50,
                height: 20,
            },
        ),
        (
            1012,
            "86",
            ImageRect {
                x: 612,
                y: 592,
                width: 50,
                height: 20,
            },
        ),
        (
            1013,
            "1800",
            ImageRect {
                x: 772,
                y: 592,
                width: 50,
                height: 20,
            },
        ),
        (
            1014,
            "3500",
            ImageRect {
                x: 292,
                y: 650,
                width: 50,
                height: 20,
            },
        ),
    ];
    for (id, value, bounds) in wave_fields {
        let control = control_by_id(&evidence, "Wave Link", id);
        assert_eq!(control.class, "EDIT");
        assert_eq!(control.text, value);
        assert_control_rect_rect(control, bounds);
        assert!(control.unique_colors >= 3);
        assert!(control.dominant_pixels < (bounds.width * bounds.height) as usize);
    }
    for id in 1020..1030 {
        let control = control_by_id(&evidence, "Wave Link", id);
        assert_eq!(control.class, "BUTTON");
        assert!(control.visible);
        assert!(control.unique_colors >= 2);
    }

    let integrations_install = control_by_id(&evidence, "Integrations", 7101);
    assert_eq!(integrations_install.class, "BUTTON");
    assert!(integrations_install.visible);
    assert!(integrations_install.unique_colors >= 2);
    let integrations_status = control_by_text(&evidence, "Integrations", "Status not detected");
    assert!(integrations_status.visible);
    assert!(integrations_status.unique_colors >= 2);

    for control in &evidence.controls {
        if control.class == "EDIT" || control.id == 2102 || control.id == 2107 {
            eprintln!(
                "control page={:?} id={} class={} text={:?} visible={} rect=({}, {}, {}x{}) colors={} center=#{:06X} direct={:?}",
                control.page,
                control.id,
                control.class,
                control.text,
                control.visible,
                control.bounds.x,
                control.bounds.y,
                control.bounds.width,
                control.bounds.height,
                control.unique_colors,
                control.center_color,
                control.direct_print,
            );
        }
    }
    let _ = std::fs::remove_file(&ui_state_path);
    eprintln!(
        "settings capture passed on private desktop {desktop_name:?}; dpi={} dpi_context={dpi_context} output={}",
        evidence.dpi,
        evidence.output_directory.display()
    );
}

fn control_by_id<'a>(evidence: &'a CaptureEvidence, page: &str, id: i32) -> &'a ControlEvidence {
    evidence
        .controls
        .iter()
        .find(|control| control.page == page && control.id == id)
        .unwrap_or_else(|| panic!("{page} control {id} was not captured"))
}

fn control_by_text<'a>(
    evidence: &'a CaptureEvidence,
    page: &str,
    text: &str,
) -> &'a ControlEvidence {
    evidence
        .controls
        .iter()
        .find(|control| control.page == page && control.text == text)
        .unwrap_or_else(|| panic!("{page} text control {text:?} was not captured"))
}

fn assert_control_rect(control: &ControlEvidence, x: i32, y: i32, width: i32, height: i32) {
    assert_control_rect_rect(
        control,
        ImageRect {
            x,
            y,
            width,
            height,
        },
    );
}

fn assert_control_rect_rect(control: &ControlEvidence, expected: ImageRect) {
    assert_eq!(
        (
            control.bounds.x,
            control.bounds.y,
            control.bounds.width,
            control.bounds.height
        ),
        (expected.x, expected.y, expected.width, expected.height),
        "{} control {} has the wrong client rectangle",
        control.page,
        control.id
    );
}

fn set_process_dpi_unaware() -> String {
    match unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE) } {
        Ok(()) => "process SetProcessDpiAwarenessContext(UNAWARE)=ok".to_owned(),
        Err(error) => format!(
            "process SetProcessDpiAwarenessContext(UNAWARE)=error {}; worker attempts thread context",
            error.code().0
        ),
    }
}

fn run_worker(
    settings: AppSettings,
    process_dpi_context: String,
    ready_tx: SyncSender<Result<Ready, String>>,
    start_rx: Receiver<Instant>,
    result_tx: Sender<Outcome>,
) {
    let previous_dpi = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE) };
    let dpi = unsafe { GetDpiForSystem() };
    let dpi_context = format!(
        "{}; worker SetThreadDpiAwarenessContext(UNAWARE) previous={:#x}; GetDpiForSystem={}",
        process_dpi_context, previous_dpi.0 as usize, dpi
    );
    if dpi != OUTPUT_DPI {
        let _ = ready_tx.send(Err(format!("DPI-unaware worker still reports {dpi} DPI")));
        return;
    }

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let desktop_name = format!(
        "NoiseToggle.SettingsCapture.{}.{}",
        std::process::id(),
        nonce
    );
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
    let owner = match create_owner_window() {
        Ok(owner) => owner,
        Err(error) => {
            let _ = ready_tx.send(Err(error));
            return;
        }
    };
    let thread_id = unsafe { GetCurrentThreadId() };
    let ready = Ready {
        thread_id,
        desktop_name: desktop_name.clone(),
        dpi,
        dpi_context: dpi_context.clone(),
    };
    if ready_tx.send(Ok(ready)).is_err() {
        return;
    }
    let deadline = match start_rx.recv() {
        Ok(deadline) => deadline,
        Err(_) => return,
    };

    let abort = Arc::new(AtomicBool::new(false));
    let driver = {
        let abort = Arc::clone(&abort);
        let desktop = desktop.0 as isize;
        let owner = owner.0 as isize;
        let desktop_name = desktop_name.clone();
        let dpi_context = dpi_context.clone();
        thread::Builder::new()
            .name("settings-capture-driver".to_owned())
            .spawn(move || {
                drive(
                    desktop,
                    owner,
                    thread_id,
                    deadline,
                    abort,
                    desktop_name,
                    dpi,
                    dpi_context,
                )
            })
            .expect("failed to start the settings capture driver")
    };

    let actions: Rc<dyn AppActions> = Rc::new(MockActions);
    let hotkey = settings.hotkey.clone().unwrap_or_default();
    settings_dialog::show_with_updates(
        owner,
        SettingsDraft::new(&settings),
        actions,
        Rc::new(FakeIntegrations),
        Rc::new(FakeUpdates),
        move || SettingsStatus {
            mode: settings.last_mode.to_string(),
            hotkey: hotkey.clone(),
            wave_link: "Wave Link wheel: ready".to_owned(),
            ..SettingsStatus::default()
        },
        |_| {},
        None,
    );
    let driver_result = driver
        .join()
        .unwrap_or_else(|_| Err("the settings capture driver panicked".to_owned()));
    let evidence = driver_result.as_ref().ok().cloned();
    let driver = driver_result.map(|_| ());
    unsafe {
        let _ = DestroyWindow(owner);
    }
    let _ = result_tx.send(Outcome { evidence, driver });
    if abort.load(Ordering::SeqCst) {
        eprintln!("settings capture driver requested the dialog to be canceled");
    }
}

fn create_owner_window() -> Result<HWND, String> {
    let owner = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("NoiseToggle settings capture owner"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        )
        .map_err(|error| format!("unable to create the private settings owner window: {error}"))
    }?;
    if !unsafe { SetWindowSubclass(owner, Some(capture_on_ui_thread), 1, 0) }.as_bool() {
        unsafe {
            let _ = DestroyWindow(owner);
        }
        return Err("unable to install the private capture callback".into());
    }
    Ok(owner)
}

struct CaptureRequest<'a> {
    dialog: HWND,
    page: &'static str,
    file: &'static str,
    directory: &'a Path,
    deadline: Instant,
    result: Option<Result<(CaptureRecord, Vec<ControlEvidence>), String>>,
}

unsafe extern "system" fn capture_on_ui_thread(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if message == CAPTURE_REQUEST {
        // The sending thread owns this request and waits for SendMessageW to return.
        let request = unsafe { &mut *(lparam.0 as *mut CaptureRequest<'_>) };
        request.result = Some(capture_client(
            request.dialog,
            request.page,
            request.file,
            request.directory,
            request.deadline,
        ));
        return LRESULT(1);
    }
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

#[allow(clippy::too_many_arguments)]
fn drive(
    desktop: isize,
    owner: isize,
    worker_thread_id: u32,
    deadline: Instant,
    abort: Arc<AtomicBool>,
    desktop_name: String,
    dpi: u32,
    dpi_context: String,
) -> Result<CaptureEvidence, String> {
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

    let result = capture_pages(
        HWND(owner as *mut c_void),
        dialog,
        deadline,
        desktop_name,
        dpi,
        dpi_context,
    );
    send_command(dialog, ID_CANCEL);
    let close_result = wait_for_destroyed(dialog, deadline);
    let evidence = result?;
    close_result?;
    Ok(evidence)
}

fn attach_desktop(desktop: isize) -> Result<(), String> {
    if unsafe { SetThreadDesktop(desktop as *mut c_void) }.as_bool() {
        Ok(())
    } else {
        Err(format!(
            "the capture driver could not attach to its private desktop: {}",
            std::io::Error::last_os_error()
        ))
    }
}

fn capture_pages(
    owner: HWND,
    dialog: HWND,
    deadline: Instant,
    desktop_name: String,
    dpi: u32,
    dpi_context: String,
) -> Result<CaptureEvidence, String> {
    let mut client = Default::default();
    unsafe {
        GetClientRect(dialog, &mut client)
            .map_err(|error| format!("GetClientRect failed for the settings dialog: {error}"))?;
    }
    let client_width = client.right - client.left;
    let client_height = client.bottom - client.top;
    if client_width != OUTPUT_WIDTH || client_height != OUTPUT_HEIGHT {
        return Err(format!(
            "settings dialog client area is {client_width} x {client_height}, expected {OUTPUT_WIDTH} x {OUTPUT_HEIGHT}"
        ));
    }

    let output_directory = candidate_output_directory();
    fs::create_dir_all(&output_directory).map_err(|error| {
        format!(
            "unable to create candidate capture directory {}: {error}",
            output_directory.display()
        )
    })?;

    let mut captures = Vec::with_capacity(PAGES.len());
    let mut controls = Vec::new();
    for (page, file, navigation_id, page_control_id) in PAGES {
        if Instant::now() >= deadline {
            return Err("settings capture reached its worker deadline".to_owned());
        }
        send_command(dialog, navigation_id);
        wait_for_visibility(dialog, page_control_id, true, deadline)?;
        settle_page(dialog);
        eprintln!("Capturing {page}");
        let mut request = CaptureRequest {
            dialog,
            page,
            file,
            directory: &output_directory,
            deadline,
            result: None,
        };
        unsafe {
            SendMessageW(
                owner,
                CAPTURE_REQUEST,
                None,
                Some(LPARAM((&mut request as *mut CaptureRequest<'_>) as isize)),
            );
        }
        let (record, page_controls) = request
            .result
            .ok_or_else(|| format!("missing UI capture result for {page}"))??;
        captures.push(record);
        controls.extend(page_controls);
    }

    let evidence = CaptureEvidence {
        desktop_name,
        dpi,
        dpi_context,
        client_width,
        client_height,
        output_directory: output_directory.clone(),
        captures,
        controls,
    };
    write_report(&output_directory.join("capture-report.json"), &evidence)?;
    Ok(evidence)
}

fn settle_page(dialog: HWND) {
    unsafe {
        let _ = RedrawWindow(
            Some(dialog),
            None,
            None,
            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
        );
    }
    thread::sleep(Duration::from_millis(40));
}

fn capture_client(
    dialog: HWND,
    page: &'static str,
    file: &'static str,
    output_directory: &Path,
    deadline: Instant,
) -> Result<(CaptureRecord, Vec<ControlEvidence>), String> {
    if Instant::now() >= deadline {
        return Err(format!("capture of {page} exceeded the worker deadline"));
    }

    let screen = unsafe { GetDC(None) };
    if screen.0.is_null() {
        return Err("GetDC(NULL) returned a null screen DC".to_owned());
    }
    let memory = unsafe { CreateCompatibleDC(Some(screen)) };
    if memory.0.is_null() {
        unsafe {
            let _ = ReleaseDC(None, screen);
        }
        return Err("CreateCompatibleDC returned a null memory DC".to_owned());
    }

    let (main_bitmap, main_bits) = match create_dib_surface(screen, page) {
        Ok(surface) => surface,
        Err(error) => {
            unsafe {
                let _ = DeleteDC(memory);
                let _ = ReleaseDC(None, screen);
            }
            return Err(error);
        }
    };
    let (text_bitmap, text_bits) = match create_dib_surface(screen, page) {
        Ok(surface) => surface,
        Err(error) => {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(main_bitmap.0));
                let _ = DeleteDC(memory);
                let _ = ReleaseDC(None, screen);
            }
            return Err(error);
        }
    };
    let old = unsafe { SelectObject(memory, HGDIOBJ(main_bitmap.0)) };

    let first_print = unsafe { PrintWindow(dialog.0, memory.0, 1) }.as_bool();
    let first_error = last_print_window_error();
    unsafe {
        let _ = GdiFlush();
    }

    let labels = visible_static_labels(dialog)?;
    let method = "PrintWindow(PW_CLIENTONLY) plus WM_PRINT static-label compositing";
    let print_window_result = first_print;
    let print_window_error = first_error;
    let mut wm_print_result = None;
    let mut composited_text_pixels = 0usize;

    if !labels.is_empty() {
        unsafe {
            let _ = SelectObject(memory, HGDIOBJ(text_bitmap.0));
        }
        let result = unsafe {
            SendMessageW(
                dialog,
                WM_PRINT,
                Some(WPARAM(memory.0 as usize)),
                Some(LPARAM(
                    (PRF_CLIENT | PRF_CHILDREN | PRF_ERASEBKGND) as isize,
                )),
            )
        };
        wm_print_result = Some(result.0);
        unsafe {
            let _ = GdiFlush();
        }

        unsafe {
            let _ = SelectObject(memory, HGDIOBJ(main_bitmap.0));
        }
        let (source_dx, source_dy) = client_frame_offset(dialog)?;
        for label in &labels {
            let background = surrounding_background(main_bits, label.bounds)?;
            clear_rect(main_bits, label.bounds, background)?;
            composited_text_pixels +=
                composite_static_text(text_bits, main_bits, label.bounds, source_dx, source_dy)?;
        }
    }

    let control_directory = output_directory.join("controls");
    fs::create_dir_all(&control_directory).map_err(|error| {
        format!(
            "unable to create control capture directory {}: {error}",
            control_directory.display()
        )
    })?;
    let file_stem = file.strip_suffix(".png").unwrap_or(file);
    let controls = collect_control_evidence(
        dialog,
        page,
        main_bits,
        screen,
        &control_directory,
        file_stem,
    )?;
    let (unique_colors, non_background_pixels, background) =
        inspect_dib(main_bits, OUTPUT_WIDTH, OUTPUT_HEIGHT);
    let minimum_non_background = (OUTPUT_WIDTH * OUTPUT_HEIGHT / 20) as usize;

    let path = output_directory.join(file);
    let save_result = write_png(
        &path,
        main_bits,
        OUTPUT_WIDTH as u32,
        OUTPUT_HEIGHT as u32,
        background,
    );

    unsafe {
        if !old.0.is_null() {
            let _ = SelectObject(memory, old);
        }
        let _ = DeleteObject(HGDIOBJ(main_bitmap.0));
        let _ = DeleteObject(HGDIOBJ(text_bitmap.0));
        let _ = DeleteDC(memory);
        let _ = ReleaseDC(None, screen);
    }
    save_result?;

    if !labels.is_empty() && (wm_print_result != Some(1) || composited_text_pixels < 32) {
        return Err(format!(
            "capture of {page} could not restore transparent static-label text: WM_PRINT={wm_print_result:?}, composited_text_pixels={composited_text_pixels}"
        ));
    }
    if unique_colors < 32 || non_background_pixels < minimum_non_background {
        return Err(format!(
            "capture of {page} is visibly incomplete after PrintWindow and WM_PRINT: PrintWindow={print_window_result}, last_error={print_window_error}, WM_PRINT={wm_print_result:?}, unique_colors={unique_colors}, non_background_pixels={non_background_pixels}, composited_text_pixels={composited_text_pixels}"
        ));
    }

    Ok((
        CaptureRecord {
            page,
            file,
            width: OUTPUT_WIDTH,
            height: OUTPUT_HEIGHT,
            unique_colors,
            non_background_pixels,
            method,
            print_window_result,
            print_window_error,
            wm_print_result,
        },
        controls,
    ))
}

fn create_dib_surface(
    screen: HDC,
    page: &str,
) -> Result<(windows::Win32::Graphics::Gdi::HBITMAP, *mut c_void), String> {
    create_dib_surface_size(screen, OUTPUT_WIDTH, OUTPUT_HEIGHT, page)
}

fn create_dib_surface_size(
    screen: HDC,
    width: i32,
    height: i32,
    label: &str,
) -> Result<(windows::Win32::Graphics::Gdi::HBITMAP, *mut c_void), String> {
    let header = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        biHeight: -height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let info = BITMAPINFO {
        bmiHeader: header,
        ..Default::default()
    };
    let mut bits: *mut c_void = null::<c_void>() as *mut c_void;
    let bitmap =
        unsafe { CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0) }
            .map_err(|error| format!("CreateDIBSection failed for {label}: {error}"))?;
    if bits.is_null() {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
        }
        return Err("CreateDIBSection returned a null pixel buffer".to_owned());
    }
    Ok((bitmap, bits))
}

fn last_print_window_error() -> u32 {
    std::io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or_default()
        .max(0) as u32
}

struct StaticSearch {
    dialog: HWND,
    labels: Vec<StaticLabel>,
}

unsafe extern "system" fn find_static_label_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let search = unsafe { &mut *(lparam.0 as *mut StaticSearch) };
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return BOOL(1);
    }
    let mut class = [0u16; 64];
    let length = unsafe { GetClassNameW(hwnd, &mut class) }.max(0) as usize;
    if !String::from_utf16_lossy(&class[..length]).eq_ignore_ascii_case("Static") {
        return BOOL(1);
    }
    if window_text(hwnd).is_empty() {
        return BOOL(1);
    }
    let mut window_rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut window_rect) }.is_err() {
        return BOOL(1);
    }
    let mut client_origin = POINT { x: 0, y: 0 };
    if !unsafe { ClientToScreen(search.dialog, &mut client_origin) }.as_bool() {
        return BOOL(1);
    }
    search.labels.push(StaticLabel {
        bounds: ImageRect {
            x: window_rect.left - client_origin.x,
            y: window_rect.top - client_origin.y,
            width: window_rect.right - window_rect.left,
            height: window_rect.bottom - window_rect.top,
        },
    });
    BOOL(1)
}

fn visible_static_labels(dialog: HWND) -> Result<Vec<StaticLabel>, String> {
    let mut search = StaticSearch {
        dialog,
        labels: Vec::new(),
    };
    unsafe {
        let _ = EnumChildWindows(
            Some(dialog),
            Some(find_static_label_proc),
            LPARAM((&mut search as *mut StaticSearch) as isize),
        );
    }
    Ok(search.labels)
}

struct ControlSearch {
    dialog: HWND,
    client_origin: POINT,
    controls: Vec<(HWND, i32, String, String, ImageRect)>,
}

unsafe extern "system" fn find_control_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let search = unsafe { &mut *(lparam.0 as *mut ControlSearch) };
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return BOOL(1);
    }
    let class = window_class(hwnd).to_ascii_uppercase();
    if !matches!(
        class.as_str(),
        "EDIT" | "BUTTON" | "COMBOBOX" | "LISTBOX" | "STATIC"
    ) {
        return BOOL(1);
    }
    let parent = unsafe { GetParent(hwnd) }.unwrap_or_default();
    let parent_class = window_class(parent);
    if parent != search.dialog && !parent_class.starts_with("NoiseToggle.SettingsPage.") {
        return BOOL(1);
    }
    let text = window_text(hwnd);
    if class == "STATIC" && text.is_empty() {
        return BOOL(1);
    }
    let mut window_rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut window_rect) }.is_err() {
        return BOOL(1);
    }
    search.controls.push((
        hwnd,
        unsafe { GetDlgCtrlID(hwnd) },
        class,
        text,
        ImageRect {
            x: window_rect.left - search.client_origin.x,
            y: window_rect.top - search.client_origin.y,
            width: window_rect.right - window_rect.left,
            height: window_rect.bottom - window_rect.top,
        },
    ));
    BOOL(1)
}

fn collect_control_evidence(
    dialog: HWND,
    page: &'static str,
    bits: *mut c_void,
    screen: HDC,
    directory: &Path,
    file_stem: &str,
) -> Result<Vec<ControlEvidence>, String> {
    let mut client_origin = POINT { x: 0, y: 0 };
    if !unsafe { ClientToScreen(dialog, &mut client_origin) }.as_bool() {
        return Err(format!(
            "ClientToScreen failed while collecting controls: {}",
            std::io::Error::last_os_error()
        ));
    }
    let mut search = ControlSearch {
        dialog,
        client_origin,
        controls: Vec::new(),
    };
    unsafe {
        let _ = EnumChildWindows(
            Some(dialog),
            Some(find_control_proc),
            LPARAM((&mut search as *mut ControlSearch) as isize),
        );
    }

    let mut evidence = Vec::with_capacity(search.controls.len());
    for (hwnd, id, class, text, bounds) in search.controls {
        let region = region_stats(bits, bounds)?;
        // Only the hotkey control has a direct Win32 print assertion. The
        // multi-control capture already verifies all the other EDIT pixels.
        let direct_print = if id == 2001 && class == "EDIT" {
            Some(direct_control_print(
                hwnd, bounds, screen, directory, file_stem,
            )?)
        } else {
            None
        };
        evidence.push(ControlEvidence {
            page,
            id,
            class,
            text,
            visible: unsafe { IsWindowVisible(hwnd) }.as_bool(),
            bounds,
            unique_colors: region.unique_colors,
            dominant_pixels: region.dominant_pixels,
            corner_color: region.corner_color,
            center_color: region.center_color,
            direct_print,
        });
    }
    evidence.sort_by_key(|control| (control.bounds.y, control.bounds.x, control.id));
    for (index, control) in evidence.iter().enumerate() {
        let safe_class = control.class.to_ascii_lowercase();
        let path = directory.join(format!(
            "{file_stem}-{index:02}-{safe_class}-{}-{}-{}.png",
            control.id, control.bounds.x, control.bounds.y
        ));
        write_image_crop(bits, control.bounds, &path)?;
    }
    Ok(evidence)
}

struct RegionStats {
    unique_colors: usize,
    dominant_pixels: usize,
    corner_color: u32,
    center_color: u32,
}

fn region_stats(bits: *mut c_void, bounds: ImageRect) -> Result<RegionStats, String> {
    let clipped = clip_rect(bounds)?;
    let length = (OUTPUT_WIDTH * OUTPUT_HEIGHT * 4) as usize;
    let pixels = unsafe { std::slice::from_raw_parts(bits as *const u8, length) };
    let corner_offset = (clipped.y as usize * OUTPUT_WIDTH as usize + clipped.x as usize) * 4;
    let center_offset = ((clipped.y + clipped.height / 2) as usize * OUTPUT_WIDTH as usize
        + (clipped.x + clipped.width / 2) as usize)
        * 4;
    let corner_color = color_at(pixels, corner_offset);
    let center_color = color_at(pixels, center_offset);
    let mut counts = BTreeMap::new();
    for y in clipped.y..clipped.y + clipped.height {
        for x in clipped.x..clipped.x + clipped.width {
            let offset = (y as usize * OUTPUT_WIDTH as usize + x as usize) * 4;
            *counts.entry(color_at(pixels, offset)).or_insert(0usize) += 1;
        }
    }
    let dominant_pixels = counts.values().copied().max().unwrap_or_default();
    Ok(RegionStats {
        unique_colors: counts.len(),
        dominant_pixels,
        corner_color,
        center_color,
    })
}

fn direct_control_print(
    hwnd: HWND,
    bounds: ImageRect,
    screen: HDC,
    directory: &Path,
    file_stem: &str,
) -> Result<DirectPrintEvidence, String> {
    let clipped = clip_rect(bounds)?;
    let memory = unsafe { CreateCompatibleDC(Some(screen)) };
    if memory.0.is_null() {
        return Err("CreateCompatibleDC failed for a control print".to_owned());
    }
    let (bitmap, bits) =
        match create_dib_surface_size(screen, clipped.width, clipped.height, "control") {
            Ok(surface) => surface,
            Err(error) => {
                unsafe {
                    let _ = DeleteDC(memory);
                }
                return Err(error);
            }
        };
    let old = unsafe { SelectObject(memory, HGDIOBJ(bitmap.0)) };
    unsafe {
        std::ptr::write_bytes(
            bits as *mut u8,
            0,
            (clipped.width * clipped.height * 4) as usize,
        );
    }
    let print_window_returned = unsafe { PrintWindow(hwnd.0, memory.0, 1) }.as_bool();
    let print_window_error = last_print_window_error();
    unsafe {
        let _ = GdiFlush();
    }
    let (print_window_unique_colors, print_window_dominant_pixels) =
        buffer_variation(bits, clipped.width, clipped.height);
    let id = unsafe { GetDlgCtrlID(hwnd) };
    let print_path = directory.join(format!(
        "{file_stem}-edit-{id}-{}-{}.printwindow.png",
        clipped.x, clipped.y
    ));
    let print_save = write_png(
        &print_path,
        bits,
        clipped.width as u32,
        clipped.height as u32,
        0,
    );

    unsafe {
        std::ptr::write_bytes(
            bits as *mut u8,
            0,
            (clipped.width * clipped.height * 4) as usize,
        );
    }
    let result = unsafe {
        SendMessageW(
            hwnd,
            WM_PRINT,
            Some(WPARAM(memory.0 as usize)),
            Some(LPARAM((PRF_CLIENT | PRF_ERASEBKGND) as isize)),
        )
    };
    unsafe {
        let _ = GdiFlush();
    }
    let (wm_print_unique_colors, wm_print_dominant_pixels) =
        buffer_variation(bits, clipped.width, clipped.height);
    let wm_path = directory.join(format!(
        "{file_stem}-edit-{id}-{}-{}.wmprint.png",
        clipped.x, clipped.y
    ));
    let wm_save = write_png(
        &wm_path,
        bits,
        clipped.width as u32,
        clipped.height as u32,
        0,
    );

    unsafe {
        if !old.0.is_null() {
            let _ = SelectObject(memory, old);
        }
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(memory);
    }
    print_save?;
    wm_save?;
    Ok(DirectPrintEvidence {
        print_window_returned,
        print_window_error,
        print_window_unique_colors,
        print_window_dominant_pixels,
        wm_print_result: Some(result.0),
        wm_print_unique_colors,
        wm_print_dominant_pixels,
    })
}

fn buffer_variation(bits: *mut c_void, width: i32, height: i32) -> (usize, usize) {
    let length = (width * height * 4) as usize;
    let pixels = unsafe { std::slice::from_raw_parts(bits as *const u8, length) };
    let mut counts = BTreeMap::new();
    for offset in (0..length).step_by(4) {
        *counts.entry(color_at(pixels, offset)).or_insert(0usize) += 1;
    }
    let dominant = counts.values().copied().max().unwrap_or_default();
    (counts.len(), dominant)
}

fn client_frame_offset(dialog: HWND) -> Result<(i32, i32), String> {
    let mut window_rect = RECT::default();
    unsafe {
        GetWindowRect(dialog, &mut window_rect)
            .map_err(|error| format!("GetWindowRect failed while composing labels: {error}"))?;
    }
    let mut client_origin = POINT { x: 0, y: 0 };
    if !unsafe { ClientToScreen(dialog, &mut client_origin) }.as_bool() {
        return Err(format!(
            "ClientToScreen failed while composing labels: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok((
        client_origin.x - window_rect.left,
        client_origin.y - window_rect.top,
    ))
}

fn surrounding_background(bits: *mut c_void, bounds: ImageRect) -> Result<u32, String> {
    let clipped = clip_rect(bounds)?;
    let length = (OUTPUT_WIDTH * OUTPUT_HEIGHT * 4) as usize;
    let pixels = unsafe { std::slice::from_raw_parts(bits as *const u8, length) };
    let mut counts = BTreeMap::new();
    let sample_x = |x: i32, counts: &mut BTreeMap<u32, usize>| {
        if (0..OUTPUT_WIDTH).contains(&x) {
            for y in clipped.y..clipped.y + clipped.height {
                let offset = (y as usize * OUTPUT_WIDTH as usize + x as usize) * 4;
                *counts.entry(color_at(pixels, offset)).or_insert(0usize) += 1;
            }
        }
    };
    let sample_y = |y: i32, counts: &mut BTreeMap<u32, usize>| {
        if (0..OUTPUT_HEIGHT).contains(&y) {
            for x in clipped.x..clipped.x + clipped.width {
                let offset = (y as usize * OUTPUT_WIDTH as usize + x as usize) * 4;
                *counts.entry(color_at(pixels, offset)).or_insert(0usize) += 1;
            }
        }
    };
    sample_x(clipped.x - 4, &mut counts);
    sample_x(clipped.x + clipped.width + 3, &mut counts);
    sample_y(clipped.y - 4, &mut counts);
    sample_y(clipped.y + clipped.height + 3, &mut counts);
    counts
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .map(|(color, _)| color)
        .ok_or_else(|| "unable to sample the background around a static label".to_owned())
}

fn clear_rect(bits: *mut c_void, bounds: ImageRect, color: u32) -> Result<(), String> {
    let clipped = clip_rect(bounds)?;
    let length = (OUTPUT_WIDTH * OUTPUT_HEIGHT * 4) as usize;
    let pixels = unsafe { std::slice::from_raw_parts_mut(bits as *mut u8, length) };
    let bgr = [
        (color & 0xff) as u8,
        ((color >> 8) & 0xff) as u8,
        ((color >> 16) & 0xff) as u8,
        0xff,
    ];
    for y in clipped.y..clipped.y + clipped.height {
        for x in clipped.x..clipped.x + clipped.width {
            let offset = (y as usize * OUTPUT_WIDTH as usize + x as usize) * 4;
            pixels[offset..offset + 4].copy_from_slice(&bgr);
        }
    }
    Ok(())
}

fn write_image_crop(bits: *mut c_void, bounds: ImageRect, path: &Path) -> Result<(), String> {
    let clipped = clip_rect(bounds)?;
    let source_length = (OUTPUT_WIDTH * OUTPUT_HEIGHT * 4) as usize;
    let source = unsafe { std::slice::from_raw_parts(bits as *const u8, source_length) };
    let mut crop = Vec::with_capacity((clipped.width * clipped.height * 4) as usize);
    for y in clipped.y..clipped.y + clipped.height {
        let row_start = (y as usize * OUTPUT_WIDTH as usize + clipped.x as usize) * 4;
        let row_end = row_start + clipped.width as usize * 4;
        crop.extend_from_slice(&source[row_start..row_end]);
    }
    write_png(
        path,
        crop.as_mut_ptr() as *mut c_void,
        clipped.width as u32,
        clipped.height as u32,
        0,
    )
}

fn composite_static_text(
    source_bits: *mut c_void,
    target_bits: *mut c_void,
    bounds: ImageRect,
    source_dx: i32,
    source_dy: i32,
) -> Result<usize, String> {
    let clipped = clip_rect(bounds)?;
    let source_x = clipped.x + source_dx;
    let source_y = clipped.y + source_dy;
    if !(0..=OUTPUT_WIDTH - clipped.width).contains(&source_x)
        || !(0..=OUTPUT_HEIGHT - clipped.height).contains(&source_y)
    {
        return Err(format!(
            "WM_PRINT text source ({source_x}, {source_y}) is outside the client image"
        ));
    }
    let length = (OUTPUT_WIDTH * OUTPUT_HEIGHT * 4) as usize;
    let source = unsafe { std::slice::from_raw_parts(source_bits as *const u8, length) };
    let target = unsafe { std::slice::from_raw_parts_mut(target_bits as *mut u8, length) };
    let mut counts = BTreeMap::new();
    for y in source_y..source_y + clipped.height {
        for x in source_x..source_x + clipped.width {
            let offset = (y as usize * OUTPUT_WIDTH as usize + x as usize) * 4;
            *counts.entry(color_at(source, offset)).or_insert(0usize) += 1;
        }
    }
    let background = counts
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .map(|(color, _)| color)
        .unwrap_or_default();

    let mut copied = 0usize;
    for y in clipped.y..clipped.y + clipped.height {
        for x in clipped.x..clipped.x + clipped.width {
            let target_offset = (y as usize * OUTPUT_WIDTH as usize + x as usize) * 4;
            let source_offset =
                ((y + source_dy) as usize * OUTPUT_WIDTH as usize + (x + source_dx) as usize) * 4;
            if color_at(source, source_offset) != background {
                target[target_offset..target_offset + 4]
                    .copy_from_slice(&source[source_offset..source_offset + 4]);
                copied += 1;
            }
        }
    }
    Ok(copied)
}

fn clip_rect(bounds: ImageRect) -> Result<ImageRect, String> {
    let left = bounds.x.max(0);
    let top = bounds.y.max(0);
    let right = (bounds.x + bounds.width).min(OUTPUT_WIDTH);
    let bottom = (bounds.y + bounds.height).min(OUTPUT_HEIGHT);
    if left >= right || top >= bottom {
        return Err(format!(
            "static label rectangle ({}, {}, {} x {}) is outside the client area",
            bounds.x, bounds.y, bounds.width, bounds.height
        ));
    }
    Ok(ImageRect {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    })
}

fn inspect_dib(bits: *mut c_void, width: i32, height: i32) -> (usize, usize, u32) {
    let length = width as usize * height as usize * 4;
    let pixels = unsafe { std::slice::from_raw_parts(bits as *const u8, length) };
    let background = color_at(pixels, 0);
    let mut colors = BTreeSet::new();
    let mut different = 0;
    for offset in (0..length).step_by(4) {
        let color = color_at(pixels, offset);
        colors.insert(color);
        if color != background {
            different += 1;
        }
    }
    (colors.len(), different, background)
}

fn color_at(pixels: &[u8], offset: usize) -> u32 {
    let blue = pixels[offset] as u32;
    let green = pixels[offset + 1] as u32;
    let red = pixels[offset + 2] as u32;
    (red << 16) | (green << 8) | blue
}

fn candidate_output_directory() -> PathBuf {
    if let Some(directory) = std::env::var_os(CAPTURE_DIRECTORY) {
        return PathBuf::from(directory);
    }
    std::env::temp_dir().join("noisetoggle-settings-captures")
}

fn write_png(
    path: &Path,
    bits: *mut c_void,
    width: u32,
    height: u32,
    _background: u32,
) -> Result<(), String> {
    let length = width as usize * height as usize * 4;
    let pixels = unsafe { std::slice::from_raw_parts(bits as *const u8, length) };
    let stride = width as usize * 3;
    let mut raw = Vec::with_capacity((stride + 1) * height as usize);
    for row in 0..height as usize {
        raw.push(0);
        let start = row * width as usize * 4;
        for column in 0..width as usize {
            let offset = start + column * 4;
            raw.push(pixels[offset + 2]);
            raw.push(pixels[offset + 1]);
            raw.push(pixels[offset]);
        }
    }

    let compressed = deflate_stored(&raw);
    let mut file = File::create(path)
        .map_err(|error| format!("unable to create {}: {error}", path.display()))?;
    file.write_all(b"\x89PNG\r\n\x1a\n")
        .map_err(|error| format!("unable to write {}: {error}", path.display()))?;
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    write_png_chunk(&mut file, b"IHDR", &ihdr)?;
    let mut phys = Vec::with_capacity(9);
    // 3779 pixels per metre matches the pinned C# scratch captures and rounds
    // to their 96-DPI embedded resolution.
    phys.extend_from_slice(&3_779i32.to_be_bytes());
    phys.extend_from_slice(&3_779i32.to_be_bytes());
    phys.push(1);
    write_png_chunk(&mut file, b"pHYs", &phys)?;
    write_png_chunk(&mut file, b"IDAT", &compressed)?;
    write_png_chunk(&mut file, b"IEND", &[])?;
    file.flush()
        .map_err(|error| format!("unable to flush {}: {error}", path.display()))?;
    Ok(())
}

fn write_png_chunk(file: &mut File, kind: &[u8; 4], data: &[u8]) -> Result<(), String> {
    file.write_all(&(data.len() as u32).to_be_bytes())
        .map_err(|error| format!("unable to write PNG length: {error}"))?;
    file.write_all(kind)
        .map_err(|error| format!("unable to write PNG chunk type: {error}"))?;
    file.write_all(data)
        .map_err(|error| format!("unable to write PNG chunk data: {error}"))?;
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    file.write_all(&crc32(&crc_input).to_be_bytes())
        .map_err(|error| format!("unable to write PNG CRC: {error}"))?;
    Ok(())
}

fn deflate_stored(data: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(data.len() + data.len() / 65_535 * 5 + 16);
    output.extend_from_slice(&[0x78, 0x01]);
    let mut chunks = data.chunks(65_535).peekable();
    if chunks.peek().is_none() {
        output.extend_from_slice(&[1, 0, 0, 0xff, 0xff]);
    }
    while let Some(chunk) = chunks.next() {
        output.push(if chunks.peek().is_none() { 1 } else { 0 });
        output.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
        output.extend_from_slice(&(!(chunk.len() as u16)).to_le_bytes());
        output.extend_from_slice(chunk);
    }
    output.extend_from_slice(&adler32(data).to_be_bytes());
    output
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = 0u32.wrapping_sub(crc & 1);
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65_521;
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in data {
        a = (a + byte as u32) % MOD_ADLER;
        b = (b + a) % MOD_ADLER;
    }
    (b << 16) | a
}

fn write_report(path: &Path, evidence: &CaptureEvidence) -> Result<(), String> {
    let mut text = String::new();
    text.push_str("{\n");
    text.push_str("  \"succeeded\": true,\n");
    text.push_str("  \"dpi\": 96,\n");
    text.push_str("  \"desktopName\": \"");
    text.push_str(&evidence.desktop_name);
    text.push_str("\",\n");
    text.push_str("  \"desktopIsPrivate\": true,\n");
    text.push_str("  \"dpiContext\": \"");
    text.push_str(&evidence.dpi_context.replace('"', "'"));
    text.push_str("\",\n");
    text.push_str("  \"clientSize\": { \"width\": 980, \"height\": 660 },\n");
    text.push_str("  \"captures\": [\n");
    for (index, record) in evidence.captures.iter().enumerate() {
        text.push_str("    {");
        text.push_str(&format!(
            "\"page\": \"{}\", \"file\": \"{}\", \"width\": {}, \"height\": {}, \"uniqueColorCount\": {}, \"nonBackgroundPixelCount\": {}, \"captureMethod\": \"{}\", \"printWindowReturned\": {}, \"printWindowWin32Error\": {}, \"wmPrintResult\": {}",
            record.page,
            record.file,
            record.width,
            record.height,
            record.unique_colors,
            record.non_background_pixels,
            record.method,
            record.print_window_result,
            record.print_window_error,
            record
                .wm_print_result
                .map(|value| value.to_string())
                .unwrap_or_else(|| "null".to_owned()),
        ));
        text.push('}');
        if index + 1 != evidence.captures.len() {
            text.push(',');
        }
        text.push('\n');
    }
    text.push_str("  ],\n");
    text.push_str("  \"controls\": [\n");
    for (index, control) in evidence.controls.iter().enumerate() {
        text.push_str("    {");
        text.push_str(&format!(
            "\"page\": {}, \"id\": {}, \"class\": {}, \"text\": {}, \"visible\": {}, \"bounds\": {{ \"x\": {}, \"y\": {}, \"width\": {}, \"height\": {} }}, \"uniqueColorCount\": {}, \"dominantPixelCount\": {}, \"cornerColor\": \"#{:06X}\", \"centerColor\": \"#{:06X}\"",
            json_string(control.page),
            control.id,
            json_string(&control.class),
            json_string(&control.text),
            control.visible,
            control.bounds.x,
            control.bounds.y,
            control.bounds.width,
            control.bounds.height,
            control.unique_colors,
            control.dominant_pixels,
            control.corner_color,
            control.center_color,
        ));
        if let Some(direct) = &control.direct_print {
            text.push_str(&format!(
                ", \"directPrint\": {{ \"printWindowReturned\": {}, \"printWindowWin32Error\": {}, \"printWindowUniqueColorCount\": {}, \"printWindowDominantPixelCount\": {}, \"wmPrintResult\": {}, \"wmPrintUniqueColorCount\": {}, \"wmPrintDominantPixelCount\": {} }}",
                direct.print_window_returned,
                direct.print_window_error,
                direct.print_window_unique_colors,
                direct.print_window_dominant_pixels,
                direct
                    .wm_print_result
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "null".to_owned()),
                direct.wm_print_unique_colors,
                direct.wm_print_dominant_pixels,
            ));
        }
        text.push('}');
        if index + 1 != evidence.controls.len() {
            text.push(',');
        }
        text.push('\n');
    }
    text.push_str("  ],\n");
    text.push_str("  \"notes\": [\n");
    text.push_str(
        "    \"settings_dialog::show was called through the real production entry point.\",\n",
    );
    text.push_str(
        "    \"No settings load, save, registry write, or user-data read was performed.\",\n",
    );
    text.push_str("    \"PNG pHYs metadata is 3779 pixels per metre, matching the pinned C# scratch captures.\"\n");
    text.push_str("  ]\n");
    text.push_str("}\n");
    fs::write(path, text).map_err(|error| format!("unable to write {}: {error}", path.display()))
}

fn json_string(value: &str) -> String {
    let mut output = String::with_capacity(value.len() + 2);
    output.push('"');
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            character if character < ' ' => {
                output.push_str(&format!("\\u{:04x}", character as u32));
            }
            character => output.push(character),
        }
    }
    output.push('"');
    output
}

fn send_command(dialog: HWND, id: usize) {
    unsafe {
        SendMessageW(dialog, WM_COMMAND, Some(WPARAM(id)), Some(LPARAM(0)));
    }
}

fn wait_for_visibility(
    dialog: HWND,
    control_id: i32,
    expected: bool,
    deadline: Instant,
) -> Result<(), String> {
    loop {
        let control = find_child(dialog, control_id)
            .ok_or_else(|| format!("settings control {control_id} is missing"))?;
        let visible = unsafe { IsWindowVisible(control) }.as_bool();
        if visible == expected {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "settings control {control_id} visibility stayed {visible}, expected {expected}"
            ));
        }
        thread::sleep(Duration::from_millis(10));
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
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() || find_child(hwnd, ID_HOTKEY).is_none() {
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
            return Err("the settings dialog did not close after its Cancel command".to_owned());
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
