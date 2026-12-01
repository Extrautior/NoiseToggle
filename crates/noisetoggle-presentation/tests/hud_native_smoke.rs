#![cfg(windows)]

use std::ffi::c_void;
use std::ptr::null;
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use noisetoggle_config::WaveLinkSettings;
use noisetoggle_presentation::hud_native::HudWindow;
use noisetoggle_presentation::hud_window::{
    HUD_HEIGHT, HUD_WIDTH, HudGeometry, HudModel, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT, enumerate_monitors,
};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GWL_EXSTYLE, GetForegroundWindow, GetLayeredWindowAttributes, GetMessageW,
    GetWindowLongPtrW, GetWindowRect, IsWindowVisible, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA,
    MSG, PostThreadMessageW, TranslateMessage, WM_QUIT, WS_EX_LAYERED,
};
use windows::core::BOOL;

const HUD_OPACITY: f64 = 0.8;
const HUD_VISIBLE_ALPHA: u8 = 204;
const DESKTOP_CREATEWINDOW: u32 = 0x0002;
const DESKTOP_ENUMERATE: u32 = 0x0040;
const DESKTOP_READOBJECTS: u32 = 0x0001;
const DESKTOP_WRITEOBJECTS: u32 = 0x0080;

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

#[derive(Debug)]
struct WindowState {
    rect: RECT,
    visible: bool,
    foreground: isize,
    ex_style: u32,
    alpha: u8,
    alpha_flags: LAYERED_WINDOW_ATTRIBUTES_FLAGS,
}

#[derive(Debug)]
struct Ready {
    hwnd: isize,
    thread_id: u32,
    desktop_name: String,
    expected: HudGeometry,
    initial: WindowState,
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

struct WorkerGuard {
    thread_id: u32,
    worker: Option<JoinHandle<()>>,
}

impl WorkerGuard {
    fn new(thread_id: u32, worker: JoinHandle<()>) -> Self {
        Self {
            thread_id,
            worker: Some(worker),
        }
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
fn private_desktop_hud_create_show_no_activate_layered_animation_smoke() {
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let worker = thread::Builder::new()
        .name("hud-private-desktop-smoke".to_owned())
        .spawn(move || run_hud_worker(ready_tx))
        .expect("failed to start the HUD smoke worker thread");

    let ready = match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(ready)) => ready,
        Ok(Err(error)) => {
            let _ = worker.join();
            panic!("HUD smoke worker setup failed: {error}");
        }
        Err(error) => {
            let _ = worker.join();
            panic!("HUD smoke worker did not become ready: {error}");
        }
    };
    let _worker_guard = WorkerGuard::new(ready.thread_id, worker);
    let hwnd = HWND(ready.hwnd as *mut c_void);

    let required_styles = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    assert_eq!(
        ready.initial.ex_style & required_styles,
        required_styles,
        "HUD must be layered, click-through, a tool window, and non-activating"
    );
    assert!(
        ready.initial.alpha_flags.contains(LWA_ALPHA),
        "HUD layered window must use alpha blending"
    );
    assert_eq!(ready.initial.alpha, 0, "HUD must start fully transparent");
    assert!(ready.initial.visible, "Show must make the HUD visible");
    assert_ne!(
        ready.initial.foreground, hwnd.0 as isize,
        "showing the HUD must not make it the foreground window"
    );
    assert_rect(
        ready.initial.rect,
        ready.expected.entry,
        "HUD must begin at the entry offset",
    );

    let final_state = wait_for_animation(hwnd, ready.expected);
    assert!(
        final_state.visible,
        "HUD must remain visible during the smoke"
    );
    assert!(final_state.alpha_flags.contains(LWA_ALPHA));
    assert_eq!(
        final_state.alpha, HUD_VISIBLE_ALPHA,
        "HUD animation must finish at the configured opacity"
    );
    assert_eq!(
        final_state.ex_style & required_styles,
        required_styles,
        "HUD presentation styles must survive the animation"
    );
    assert_rect(
        final_state.rect,
        ready.expected.resting,
        "HUD animation must finish at the bottom-right resting position",
    );
    assert_ne!(
        unsafe { GetForegroundWindow() },
        hwnd,
        "the showing and animating HUD must remain non-activating"
    );
    eprintln!(
        "HUD smoke passed on private desktop {desktop:?}; initial=({initial_x}, {initial_y}) × ({width}, {height}) alpha={initial_alpha}; final=({final_x}, {final_y}) × ({final_width}, {final_height}) alpha={final_alpha}; ex_style={ex_style:#010x}; initial_foreground={initial_foreground:#x}; final_foreground={final_foreground:#x}",
        desktop = ready.desktop_name,
        initial_x = ready.initial.rect.left,
        initial_y = ready.initial.rect.top,
        width = ready.initial.rect.right - ready.initial.rect.left,
        height = ready.initial.rect.bottom - ready.initial.rect.top,
        initial_alpha = ready.initial.alpha,
        final_x = final_state.rect.left,
        final_y = final_state.rect.top,
        final_width = final_state.rect.right - final_state.rect.left,
        final_height = final_state.rect.bottom - final_state.rect.top,
        final_alpha = final_state.alpha,
        ex_style = final_state.ex_style,
        initial_foreground = ready.initial.foreground,
        final_foreground = final_state.foreground,
    );
}

fn run_hud_worker(ready_tx: SyncSender<Result<Ready, String>>) {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let desktop_name = format!("NoiseToggle.HudSmoke.{}.{}", std::process::id(), nonce);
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

    let settings = WaveLinkSettings {
        show_hud: true,
        hud_monitor: 1,
        hud_auto_hide_milliseconds: 5_000,
        hud_opacity: HUD_OPACITY,
        ..Default::default()
    };
    let expected = match HudGeometry::for_monitor(settings.hud_monitor, &enumerate_monitors()) {
        Some(geometry) => geometry,
        None => {
            let _ = ready_tx.send(Err("no monitor was available for HUD placement".to_owned()));
            return;
        }
    };

    let mut window = match HudWindow::new(&settings) {
        Ok(window) => window,
        Err(error) => {
            let _ = ready_tx.send(Err(format!("HudWindow::new failed: {error}")));
            return;
        }
    };
    window.update(HudModel {
        channel: "Mic".to_owned(),
        mix: "Personal Mix".to_owned(),
        volume: rust_decimal::Decimal::new(64, 2),
        peak: 0.75,
        adjusting: true,
        selected_index: 1,
        channel_count: 3,
        active_count: 2,
        status: String::new(),
    });
    window.show(Some(5_000));

    let hwnd = window_hwnd(&window);
    let initial = match window_state(hwnd) {
        Ok(state) => state,
        Err(error) => {
            let _ = ready_tx.send(Err(error));
            return;
        }
    };
    let ready = Ready {
        hwnd: hwnd.0 as isize,
        thread_id: unsafe { GetCurrentThreadId() },
        desktop_name,
        expected,
        initial,
    };
    if ready_tx.send(Ok(ready)).is_err() {
        return;
    }

    let mut message = MSG::default();
    loop {
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 <= 0 {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    drop(window);
}

fn window_hwnd(_window: &HudWindow) -> HWND {
    // HudWindow intentionally keeps its HWND private. Locate the sole top-level
    // window created on this worker thread and verify that this process owns it.
    use windows::Win32::UI::WindowsAndMessaging::{EnumThreadWindows, GetWindowThreadProcessId};

    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let found = unsafe { &mut *(lparam.0 as *mut Option<HWND>) };
        if found.is_none() {
            *found = Some(hwnd);
        }
        BOOL(1)
    }

    let mut found = None;
    unsafe {
        let _ = EnumThreadWindows(
            GetCurrentThreadId(),
            Some(collect),
            LPARAM((&mut found as *mut Option<HWND>) as isize),
        );
    }
    let hwnd = found.expect("HudWindow::new did not create a window on the worker thread");
    let mut process_id = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut process_id));
    }
    assert_eq!(
        process_id,
        std::process::id(),
        "unexpected HUD window owner"
    );
    hwnd
}

fn window_state(hwnd: HWND) -> Result<WindowState, String> {
    let mut rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rect) }
        .map_err(|error| format!("GetWindowRect failed: {error}"))?;

    let mut alpha = 0;
    let mut alpha_flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS::default();
    let mut color = COLORREF::default();
    unsafe {
        GetLayeredWindowAttributes(
            hwnd,
            Some(&mut color),
            Some(&mut alpha),
            Some(&mut alpha_flags),
        )
    }
    .map_err(|error| format!("GetLayeredWindowAttributes failed: {error}"))?;

    Ok(WindowState {
        rect,
        visible: unsafe { IsWindowVisible(hwnd) }.as_bool(),
        foreground: unsafe { GetForegroundWindow() }.0 as isize,
        ex_style: unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32,
        alpha,
        alpha_flags,
    })
}

fn wait_for_animation(hwnd: HWND, expected: HudGeometry) -> WindowState {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let state = window_state(hwnd).expect("could not inspect the animating HUD");
        if state.alpha == HUD_VISIBLE_ALPHA && (state.rect.left, state.rect.top) == expected.resting
        {
            return state;
        }
        assert!(
            Instant::now() < deadline,
            "HUD animation did not settle; last state was {state:?}"
        );
        thread::sleep(Duration::from_millis(15));
    }
}

fn assert_rect(rect: RECT, expected_origin: (i32, i32), context: &str) {
    assert_eq!((rect.left, rect.top), expected_origin, "{context}");
    assert_eq!(rect.right - rect.left, HUD_WIDTH, "{context}: width");
    assert_eq!(rect.bottom - rect.top, HUD_HEIGHT, "{context}: height");
}
