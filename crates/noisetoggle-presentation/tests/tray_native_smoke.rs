#![cfg(windows)]

//! Private-desktop smoke test for the integrated custom tray popup.
//!
//! The worker thread creates a disposable desktop, an owner window, and the
//! actual `tray_surface::TrayPopup`. A driver thread attaches to the same
//! desktop and sends targeted window messages only. It never switches desktops
//! and never injects global keyboard or mouse input.
//!
//! Sessions cover keyboard traversal, refusal of a disabled row, opening the
//! Integrations submenu by keyboard and activating one of its actions, and
//! Escape layering (submenu first, then the popup). Two PNG captures (root menu
//! and open submenu) are written to a temporary directory through the real
//! `WM_PRINTCLIENT` paint path. The hover-delay that opens a submenu is
//! covered by a unit test: `TrackMouseEvent` follows the real cursor, which a
//! synthetic private-desktop message stream cannot move safely.

use std::collections::BTreeSet;
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use noisetoggle_presentation::tray_items::{Action, MenuEntry, TraySnapshot, menu};
use noisetoggle_presentation::tray_surface::{TrayPopup, TrayPopupView};
use windows::Win32::Foundation::{
    ERROR_SUCCESS, ERROR_TIMEOUT, GetLastError, HWND, LPARAM, POINT, RECT, SetLastError, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GdiFlush, GetDC, HGDIOBJ, ReleaseDC, SelectObject,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_UNAWARE, SetProcessDpiAwarenessContext, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, EnumThreadWindows, GetClassNameW, GetClientRect,
    GetWindowThreadProcessId, IsWindow, IsWindowVisible, PostThreadMessageW, SMTO_ABORTIFHUNG,
    SMTO_BLOCK, SendMessageTimeoutW, SendMessageW, WINDOW_EX_STYLE, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_PRINTCLIENT, WM_QUIT, WS_POPUP,
};
use windows::core::{BOOL, w};

const DESKTOP_CREATEWINDOW: u32 = 0x0002;
const DESKTOP_ENUMERATE: u32 = 0x0040;
const DESKTOP_READOBJECTS: u32 = 0x0001;
const DESKTOP_WRITEOBJECTS: u32 = 0x0080;
const POPUP_CLASS_PREFIX: &str = "NoiseToggle.TraySurface.";
const POPUP_DPI: u32 = 96;
const WORKER_DEADLINE: Duration = Duration::from_secs(40);
const SESSION_COUNT: usize = 4;
const FAILED_SESSION: usize = usize::MAX;
const CAPTURE_ENV: &str = "NOISETOGGLE_TRAY_CAPTURE_DIR";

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

#[derive(Clone)]
struct CaptureRecord {
    name: &'static str,
    path: PathBuf,
    width: i32,
    height: i32,
    unique_colors: usize,
    non_background_pixels: usize,
}

struct Ready {
    thread_id: u32,
    desktop_name: String,
}

struct Outcome {
    actions: Vec<Option<Action>>,
    destroyed: bool,
    driver: Result<Vec<CaptureRecord>, String>,
}

struct WorkerGuard {
    thread_id: u32,
    worker: Option<JoinHandle<()>>,
    deadline: Instant,
    cancel: Arc<AtomicBool>,
}

impl WorkerGuard {
    fn new(thread_id: u32, worker: JoinHandle<()>, cancel: Arc<AtomicBool>) -> Self {
        Self {
            thread_id,
            worker: Some(worker),
            deadline: Instant::now() + WORKER_DEADLINE,
            cancel,
        }
    }

    fn deadline(&self) -> Instant {
        self.deadline
    }
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[test]
fn private_desktop_tray_menu_navigation_submenu_capture_smoke() {
    // Lay the popup out at 96 DPI so the expected row centres and the captures
    // are deterministic regardless of the desktop's display scaling.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE) };

    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = Arc::clone(&cancel);
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let (start_tx, start_rx) = mpsc::channel::<Instant>();
    let (result_tx, result_rx) = mpsc::channel::<Outcome>();

    let worker = thread::Builder::new()
        .name("tray-private-desktop-smoke".to_owned())
        .spawn(move || run_worker(worker_cancel, ready_tx, start_rx, result_tx))
        .expect("failed to start the tray smoke worker thread");

    let ready = match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(ready)) => ready,
        Ok(Err(error)) => {
            cancel.store(true, Ordering::SeqCst);
            let _ = worker.join();
            panic!("tray smoke worker setup failed: {error}");
        }
        Err(error) => {
            cancel.store(true, Ordering::SeqCst);
            panic!("tray smoke worker did not become ready: {error}");
        }
    };
    let guard = WorkerGuard::new(ready.thread_id, worker, Arc::clone(&cancel));
    start_tx
        .send(guard.deadline())
        .expect("tray smoke worker stopped before the popup was requested");

    let remaining = guard.deadline().saturating_duration_since(Instant::now());
    let outcome = match result_rx.recv_timeout(remaining) {
        Ok(outcome) => outcome,
        Err(error) => panic!("tray smoke worker did not finish before the deadline: {error}"),
    };

    let captures = outcome
        .driver
        .unwrap_or_else(|error| panic!("tray popup interaction failed: {error}"));
    assert_eq!(
        outcome.actions,
        vec![
            Some(Action::ToggleStartup),
            None,
            Some(Action::InstallDiscordBridge),
            None,
        ],
        "keyboard nav, disabled refusal/Escape, submenu activation and hover open/Escape must \
         return the expected actions"
    );
    assert!(
        outcome.destroyed,
        "dropping TrayPopup must destroy the popup window it owns"
    );
    assert_eq!(captures.len(), 2, "root and open-submenu captures");
    for capture in &captures {
        assert!(
            capture.unique_colors >= 32,
            "{} capture has only {} unique colors",
            capture.name,
            capture.unique_colors
        );
        assert!(
            capture.non_background_pixels >= 20_000,
            "{} capture looks blank ({} non-background pixels)",
            capture.name,
            capture.non_background_pixels
        );
        eprintln!(
            "tray capture {} {}x{} unique_colors={} non_background={} path={}",
            capture.name,
            capture.width,
            capture.height,
            capture.unique_colors,
            capture.non_background_pixels,
            capture.path.display()
        );
    }
    let open = &captures[1];
    assert!(
        open.width > captures[0].width,
        "the open-submenu capture must be wider than the root popup ({open_width} vs {root_width})",
        open_width = open.width,
        root_width = captures[0].width
    );

    eprintln!(
        "tray smoke passed on private desktop {desktop:?}; Down skipped disabled rows, Enter returned ToggleStartup, disabled iCUE click/Enter was refused, the Integrations submenu opened by keyboard and activated InstallDiscordBridge, Escape layered back, captures written",
        desktop = ready.desktop_name,
    );
}

fn run_worker(
    cancel: Arc<AtomicBool>,
    ready_tx: SyncSender<Result<Ready, String>>,
    start_rx: Receiver<Instant>,
    result_tx: Sender<Outcome>,
) {
    let _ = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE) };
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let desktop_name = format!("NoiseToggle.TraySmoke.{}.{}", std::process::id(), nonce);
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

    let snapshot = TraySnapshot {
        mode: "Noise Removal".to_owned(),
        hotkey: "Ctrl+Alt+N".to_owned(),
        wave_link_status: "Wave Link wheel: ready".to_owned(),
        busy: true,
        ..TraySnapshot::default()
    };
    let entries = menu(&snapshot);
    let menu_items = || {
        entries.iter().filter_map(|entry| match entry {
            MenuEntry::Item(item) => Some(item),
            MenuEntry::Separator | MenuEntry::Submenu(_) => None,
        })
    };
    match menu_items().find(|item| item.action == Some(Action::ToggleUseIcue)) {
        Some(item) if !item.enabled => {}
        other => {
            unsafe {
                let _ = DestroyWindow(owner);
            }
            let _ = ready_tx.send(Err(format!(
                "expected the busy snapshot to expose a disabled iCUE row, got {other:?}"
            )));
            return;
        }
    };

    let selectable = |entry: &MenuEntry| match entry {
        MenuEntry::Item(item) => item.enabled && item.action.is_some(),
        MenuEntry::Submenu(sub) => !sub.items.is_empty(),
        MenuEntry::Separator => false,
    };
    let mut startup_steps = None;
    let mut submenu_steps = None;
    let mut selectable_seen = 0usize;
    for entry in &entries {
        if submenu_steps.is_none() && matches!(entry, MenuEntry::Submenu(_)) {
            submenu_steps = Some(selectable_seen + 1);
        }
        if selectable(entry) {
            selectable_seen += 1;
        }
        if startup_steps.is_none()
            && matches!(entry, MenuEntry::Item(item) if item.action == Some(Action::ToggleStartup))
        {
            startup_steps = Some(selectable_seen);
        }
    }
    let startup_steps = startup_steps.expect("the menu exposes Start with Windows");
    let submenu_steps = submenu_steps.expect("the menu exposes an Integrations submenu");

    let view = TrayPopupView::new(&entries, POPUP_DPI);
    let disabled_icue_center = view
        .action_center(Action::ToggleUseIcue)
        .expect("disabled iCUE row centre");
    let mut popup = match TrayPopup::create(owner, view) {
        Ok(popup) => popup,
        Err(error) => {
            unsafe {
                let _ = DestroyWindow(owner);
            }
            let _ = ready_tx.send(Err(format!("TrayPopup::create failed: {error}")));
            return;
        }
    };
    let thread_id = unsafe { GetCurrentThreadId() };
    let popup_hwnd = match find_popup_window(thread_id) {
        Some(hwnd) => hwnd,
        None => {
            drop(popup);
            unsafe {
                let _ = DestroyWindow(owner);
            }
            let _ = ready_tx.send(Err(
                "TrayPopup::create did not leave a popup-class window on the worker thread"
                    .to_owned(),
            ));
            return;
        }
    };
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

    let (session_tx, session_rx) = mpsc::channel::<usize>();
    let driver = {
        let driver_deadline = deadline - Duration::from_secs(5);
        let desktop = desktop.0 as isize;
        let popup_hwnd = popup_hwnd.0 as isize;
        let cancel = Arc::clone(&cancel);
        thread::Builder::new()
            .name("tray-private-desktop-driver".to_owned())
            .spawn(move || {
                drive(
                    desktop,
                    popup_hwnd,
                    disabled_icue_center,
                    startup_steps,
                    submenu_steps,
                    driver_deadline,
                    cancel,
                    session_tx,
                )
            })
            .expect("failed to start the tray driver thread")
    };

    let mut actions = Vec::new();
    while actions.len() < SESSION_COUNT {
        if cancel.load(Ordering::SeqCst) || Instant::now() >= deadline {
            break;
        }
        let poll = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(25));
        match session_rx.recv_timeout(poll) {
            Ok(FAILED_SESSION) => break,
            Ok(expected) if expected == actions.len() => {
                actions.push(popup.show_at(POINT::default()));
            }
            Ok(unexpected) => {
                let expected = actions.len();
                drop(popup);
                unsafe {
                    let _ = DestroyWindow(owner);
                }
                let _ = driver.join();
                let _ = result_tx.send(Outcome {
                    actions,
                    destroyed: !unsafe { IsWindow(Some(popup_hwnd)) }.as_bool(),
                    driver: Err(format!(
                        "tray driver requested session {unexpected}, expected {expected}"
                    )),
                });
                return;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    let driver = driver
        .join()
        .unwrap_or_else(|_| Err("the tray driver thread panicked".to_owned()));
    drop(popup);
    let destroyed = !unsafe { IsWindow(Some(popup_hwnd)) }.as_bool();
    unsafe {
        let _ = DestroyWindow(owner);
    }
    let _ = result_tx.send(Outcome {
        actions,
        destroyed,
        driver,
    });
}

fn create_owner_window() -> Result<HWND, String> {
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("NoiseToggle tray smoke owner"),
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
        .map_err(|error| format!("unable to create the private tray owner window: {error}"))
    }
}

#[allow(clippy::too_many_arguments)]
fn drive(
    desktop: isize,
    popup: isize,
    disabled_icue_center: (i32, i32),
    startup_steps: usize,
    submenu_steps: usize,
    deadline: Instant,
    cancel: Arc<AtomicBool>,
    sessions: Sender<usize>,
) -> Result<Vec<CaptureRecord>, String> {
    let popup = HWND(popup as *mut c_void);
    let mut captures = Vec::new();
    let result = (|| {
        attach_desktop(desktop)?;

        // Session 0: keyboard navigation skips disabled rows.
        sessions
            .send(0)
            .map_err(|_| "the tray worker stopped before the first popup session".to_owned())?;
        wait_for_visibility(popup, true, deadline, &cancel)
            .map_err(|error| format!("first session after show: {error}"))?;
        for _ in 0..startup_steps {
            send_key(popup, VK_DOWN, deadline, &cancel)?;
        }
        send_key(popup, VK_RETURN, deadline, &cancel)?;
        wait_for_visibility(popup, false, deadline, &cancel)
            .map_err(|error| format!("first session after Enter: {error}"))?;

        // Session 1: a deliberate click and Enter on the disabled iCUE row do
        // nothing; Escape closes the popup.
        sessions
            .send(1)
            .map_err(|_| "the tray worker stopped before the second popup session".to_owned())?;
        wait_for_visibility(popup, true, deadline, &cancel)
            .map_err(|error| format!("second session after show: {error}"))?;
        let click = point_lparam(disabled_icue_center.0, disabled_icue_center.1);
        send_window_message(popup, WM_LBUTTONDOWN, WPARAM(0), click, deadline, &cancel)?;
        send_window_message(popup, WM_LBUTTONUP, WPARAM(0), click, deadline, &cancel)?;
        send_key(popup, VK_RETURN, deadline, &cancel)?;
        if !unsafe { IsWindowVisible(popup) }.as_bool() {
            return Err(
                "Enter on the disabled iCUE row closed the popup instead of refusing its action"
                    .to_owned(),
            );
        }
        send_key(popup, VK_ESCAPE, deadline, &cancel)?;
        wait_for_visibility(popup, false, deadline, &cancel)
            .map_err(|error| format!("second session after Escape: {error}"))?;

        // Session 2: capture the root menu, open the Integrations submenu by
        // keyboard, capture it, then activate its first action.
        sessions
            .send(2)
            .map_err(|_| "the tray worker stopped before the third popup session".to_owned())?;
        wait_for_visibility(popup, true, deadline, &cancel)
            .map_err(|error| format!("third session after show: {error}"))?;
        captures.push(capture_popup(popup, "01-root-menu")?);
        for _ in 0..submenu_steps {
            send_key(popup, VK_DOWN, deadline, &cancel)?;
        }
        send_key(popup, VK_RETURN, deadline, &cancel)?;
        captures.push(capture_popup(popup, "02-integrations-submenu")?);
        send_key(popup, VK_RETURN, deadline, &cancel)?;
        wait_for_visibility(popup, false, deadline, &cancel)
            .map_err(|error| format!("third session after submenu Enter: {error}"))?;

        // Session 3: opening by keyboard and Escape layering: the first Escape
        // closes only the submenu, the second closes the popup. (Hover-timer
        // arming is covered by a unit test: synthetic desktop messages conflict
        // with TrackMouseEvent, which follows the real cursor.)
        sessions
            .send(3)
            .map_err(|_| "the tray worker stopped before the fourth popup session".to_owned())?;
        wait_for_visibility(popup, true, deadline, &cancel)
            .map_err(|error| format!("fourth session after show: {error}"))?;
        for _ in 0..submenu_steps {
            send_key(popup, VK_DOWN, deadline, &cancel)?;
        }
        send_key(popup, VK_RETURN, deadline, &cancel)?;
        send_key(popup, VK_ESCAPE, deadline, &cancel)?;
        if !unsafe { IsWindowVisible(popup) }.as_bool() {
            return Err(
                "the first Escape closed the popup instead of only the open submenu".to_owned(),
            );
        }
        send_key(popup, VK_ESCAPE, deadline, &cancel)?;
        wait_for_visibility(popup, false, deadline, &cancel)
            .map_err(|error| format!("fourth session after Escape: {error}"))?;
        Ok(())
    })();

    match result {
        Ok(()) => Ok(captures),
        Err(error) => {
            let _ = sessions.send(FAILED_SESSION);
            if unsafe { IsWindow(Some(popup)) }.as_bool() {
                let _ = send_window_message(
                    popup,
                    windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                    Instant::now() + Duration::from_secs(1),
                    &cancel,
                );
            }
            Err(error)
        }
    }
}

fn attach_desktop(desktop: isize) -> Result<(), String> {
    if unsafe { SetThreadDesktop(desktop as *mut c_void) }.as_bool() {
        Ok(())
    } else {
        Err(format!(
            "the tray driver could not attach to its private desktop: {}",
            std::io::Error::last_os_error()
        ))
    }
}

fn send_key(
    popup: HWND,
    key: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Result<(), String> {
    send_window_message(
        popup,
        WM_KEYDOWN,
        WPARAM(key.0 as usize),
        LPARAM(0),
        deadline,
        cancel,
    )
}

fn send_window_message(
    popup: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Result<(), String> {
    if cancel.load(Ordering::SeqCst) {
        return Err("the tray smoke was cancelled before a popup message".to_owned());
    }
    if !unsafe { IsWindow(Some(popup)) }.as_bool() {
        return Err(format!(
            "popup {:#x} disappeared before targeted message {message:#x}",
            popup.0 as usize
        ));
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(format!(
            "tray popup did not accept targeted message {message:#x} before the deadline"
        ));
    }
    let timeout_ms = remaining.as_millis().min(u128::from(u32::MAX)) as u32;
    unsafe {
        SetLastError(ERROR_SUCCESS);
    }
    let _ = unsafe {
        SendMessageTimeoutW(
            popup,
            message,
            wparam,
            lparam,
            SMTO_BLOCK | SMTO_ABORTIFHUNG,
            timeout_ms,
            None,
        )
    };
    let error = unsafe { GetLastError() };
    if error == ERROR_TIMEOUT {
        return Err(format!(
            "tray popup timed out handling targeted message {message:#x}"
        ));
    }
    if error != ERROR_SUCCESS {
        return Err(format!(
            "tray popup rejected targeted message {message:#x} with Windows error {}",
            error.0
        ));
    }
    Ok(())
}

fn wait_for_visibility(
    popup: HWND,
    expected: bool,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Result<(), String> {
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("the tray smoke was cancelled while waiting for the popup".to_owned());
        }
        if !unsafe { IsWindow(Some(popup)) }.as_bool() {
            return Err("the tray popup window disappeared during interaction".to_owned());
        }
        if unsafe { IsWindowVisible(popup) }.as_bool() == expected {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "tray popup did not become {} before the worker deadline",
                if expected { "visible" } else { "hidden" }
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn point_lparam(x: i32, y: i32) -> LPARAM {
    let packed = ((y as u32 & 0xFFFF) << 16) | (x as u32 & 0xFFFF);
    LPARAM(packed as i32 as isize)
}

// ---- Capture --------------------------------------------------------------

fn capture_popup(popup: HWND, name: &'static str) -> Result<CaptureRecord, String> {
    let mut rect = RECT::default();
    unsafe { GetClientRect(popup, &mut rect) }
        .map_err(|error| format!("GetClientRect failed for {name}: {error}"))?;
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 {
        return Err(format!("popup client area for {name} is {width}x{height}"));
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
    let bitmap = match unsafe {
        CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0)
    } {
        Ok(bitmap) => bitmap,
        Err(error) => {
            unsafe {
                let _ = DeleteDC(memory);
                let _ = ReleaseDC(None, screen);
            }
            return Err(format!("CreateDIBSection failed for {name}: {error}"));
        }
    };
    if bits.is_null() {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(memory);
            let _ = ReleaseDC(None, screen);
        }
        return Err("CreateDIBSection returned a null pixel buffer".to_owned());
    }

    let old = unsafe { SelectObject(memory, HGDIOBJ(bitmap.0)) };
    // Ask the real paint path to render into our DIB.
    let _ = unsafe {
        SendMessageW(
            popup,
            WM_PRINTCLIENT,
            Some(WPARAM(memory.0 as usize)),
            Some(LPARAM(0)),
        )
    };
    unsafe {
        let _ = GdiFlush();
    }

    let length = (width * height * 4) as usize;
    let pixels = unsafe { std::slice::from_raw_parts(bits as *const u8, length) };
    let background = color_at(pixels, 0);
    let mut colors = BTreeSet::new();
    let mut different = 0usize;
    for offset in (0..length).step_by(4) {
        let color = color_at(pixels, offset);
        colors.insert(color);
        if color != background {
            different += 1;
        }
    }

    let directory = capture_directory();
    fs::create_dir_all(&directory).map_err(|error| {
        format!(
            "unable to create tray capture directory {}: {error}",
            directory.display()
        )
    })?;
    let path = directory.join(format!("{name}.png"));
    let save = write_png(&path, bits, width as u32, height as u32);

    unsafe {
        if !old.0.is_null() {
            let _ = SelectObject(memory, old);
        }
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(memory);
        let _ = ReleaseDC(None, screen);
    }
    save?;

    Ok(CaptureRecord {
        name,
        path,
        width,
        height,
        unique_colors: colors.len(),
        non_background_pixels: different,
    })
}

fn capture_directory() -> PathBuf {
    if let Some(directory) = std::env::var_os(CAPTURE_ENV) {
        return PathBuf::from(directory);
    }
    std::env::temp_dir().join("noisetoggle-tray-captures")
}

fn color_at(pixels: &[u8], offset: usize) -> u32 {
    let blue = pixels[offset] as u32;
    let green = pixels[offset + 1] as u32;
    let red = pixels[offset + 2] as u32;
    (red << 16) | (green << 8) | blue
}

fn write_png(path: &Path, bits: *mut c_void, width: u32, height: u32) -> Result<(), String> {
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

// ---- Window lookup --------------------------------------------------------

struct PopupSearch {
    found: Option<HWND>,
}

unsafe extern "system" fn find_popup_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let search = unsafe { &mut *(lparam.0 as *mut PopupSearch) };
    let mut process_id = 0;
    let thread_id = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process_id)) };
    if process_id != std::process::id() || thread_id != unsafe { GetCurrentThreadId() } {
        return BOOL(1);
    }
    if !window_class(hwnd).starts_with(POPUP_CLASS_PREFIX) {
        return BOOL(1);
    }
    search.found = Some(hwnd);
    BOOL(0)
}

fn find_popup_window(thread_id: u32) -> Option<HWND> {
    let mut search = PopupSearch { found: None };
    unsafe {
        let _ = EnumThreadWindows(
            thread_id,
            Some(find_popup_proc),
            LPARAM((&mut search as *mut PopupSearch) as isize),
        );
    }
    search.found
}

fn window_class(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) }.max(0) as usize;
    String::from_utf16_lossy(&buffer[..length])
}
