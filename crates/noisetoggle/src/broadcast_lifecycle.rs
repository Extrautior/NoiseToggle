//! Windows `BroadcastLifecycle`: native process stop/restart plus the UIA
//! noise-removal fallback of the pinned `BroadcastController`.
//!
//! The executable path mirrors `Environment.SpecialFolder.ProgramFiles` +
//! "NVIDIA Corporation\NVIDIA Broadcast\NVIDIA Broadcast.exe". Every COM/UIA
//! object is created, used and dropped inside a single `spawn_blocking` call,
//! so no COM object ever crosses an await point.

use std::future::Future;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use noisetoggle_platform::broadcast_start::start_hidden_if_missing as spawn_hidden;
use noisetoggle_platform::broadcast_uia_find::{
    ensure_audio_page, find_broadcast_window, find_noise_toggle,
};
use noisetoggle_platform::broadcast_uia_toggle::{
    BroadcastCancellation, hide_window, toggle_element_to_state_with_cancellation,
};
use noisetoggle_platform::process_window_close::request_close;
use noisetoggle_platform::processes::list_processes;
use noisetoggle_platform::{
    com::ComApartment,
    known_folders::{KnownFolder, locate},
    process_wait::terminate_process_tree,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation, IUIAutomationElement};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{SW_SHOWNORMAL, SetForegroundWindow};
use windows::core::{PCWSTR, w};

use noisetoggle_config::AppLog;
use noisetoggle_integrations::broadcast_recovery::BroadcastLifecycle;

const POLL_INTERVAL: Duration = Duration::from_millis(500);
const FOREGROUND_SETTLE: Duration = Duration::from_millis(500);
const CANCELLATION_POLL_INTERVAL: Duration = Duration::from_millis(50);
const WINDOW_START_ATTEMPTS: usize = 10;
const RESTART_ATTEMPTS: usize = 20;

const WINDOW_UNOPENED: &str = "NVIDIA Broadcast window could not be opened. The desired config value was saved, but the live Broadcast effect could not be verified.";
const TOGGLE_NOT_FOUND: &str = "Could not find the NVIDIA Broadcast microphone noise-removal control. The desired config value was saved, but the live Broadcast effect could not be verified.";
const UI_CANCELLED: &str = "NVIDIA Broadcast UI automation was cancelled.";

/// `Path.Combine(ProgramFiles, "NVIDIA Corporation", "NVIDIA Broadcast",
/// "NVIDIA Broadcast.exe")`; `None` when `ProgramFiles` is unavailable.
pub fn broadcast_executable() -> Option<PathBuf> {
    let program_files = locate(KnownFolder::ProgramFiles).ok()?;
    Some(
        program_files
            .join("NVIDIA Corporation")
            .join("NVIDIA Broadcast")
            .join("NVIDIA Broadcast.exe"),
    )
}

fn is_broadcast_process(name: &str) -> bool {
    name.eq_ignore_ascii_case("NVIDIA Broadcast")
        || name.eq_ignore_ascii_case("NVIDIA Broadcast.exe")
}

#[derive(Clone)]
pub struct WindowsBroadcast {
    log: AppLog,
}

impl WindowsBroadcast {
    pub fn new(log: AppLog) -> Self {
        Self { log }
    }

    /// Upstream `SetNoiseRemovalWithUiAsync`. The caller persists the desired
    /// value first, exactly as upstream does before touching the live effect.
    pub async fn set_noise_removal_ui(&self, enabled: bool) -> Result<(), String> {
        let log = self.log.clone();
        let (cancellation, _guard) = BroadcastCancellation::new();
        let blocking_cancellation = cancellation.clone();
        tokio::task::spawn_blocking(move || {
            set_noise_removal_ui_blocking(&log, enabled, &blocking_cancellation)
        })
        .await
        .map_err(|error| format!("NVIDIA Broadcast UI automation task failed: {error}"))?
    }
}

impl BroadcastLifecycle for WindowsBroadcast {
    fn start_hidden_if_missing(&self) {
        if let Some(executable) = broadcast_executable()
            && let Err(error) = spawn_hidden(&executable)
        {
            self.log.info(&format!(
                "NVIDIA Broadcast could not be started hidden: {error}."
            ));
        }
    }

    fn restart_hidden(&self) -> impl Future<Output = ()> + Send {
        let log = self.log.clone();
        let on_error = self.log.clone();
        async move {
            let (cancellation, _guard) = BroadcastCancellation::new();
            let blocking_cancellation = cancellation.clone();
            if tokio::task::spawn_blocking(move || {
                restart_hidden_blocking(&log, &blocking_cancellation)
            })
            .await
            .is_err()
            {
                on_error.info("NVIDIA Broadcast hidden restart task failed.");
            }
        }
    }
}

fn broadcast_processes() -> impl Iterator<Item = noisetoggle_platform::processes::ProcessInfo> {
    list_processes()
        .unwrap_or_default()
        .into_iter()
        .filter(|process| is_broadcast_process(&process.name))
}

fn wait_unless_cancelled(cancellation: &BroadcastCancellation, duration: Duration) -> bool {
    let deadline = Instant::now() + duration;
    loop {
        if cancellation.is_cancelled() {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        std::thread::sleep((deadline - now).min(CANCELLATION_POLL_INTERVAL));
    }
}

fn restart_hidden_blocking(log: &AppLog, cancellation: &BroadcastCancellation) {
    if cancellation.is_cancelled() {
        return;
    }
    for process in broadcast_processes() {
        if cancellation.is_cancelled() {
            return;
        }
        let _ = request_close(process.pid);
    }
    if !wait_unless_cancelled(cancellation, Duration::from_millis(1200)) {
        return;
    }
    for process in broadcast_processes() {
        if cancellation.is_cancelled() {
            return;
        }
        if let Err(error) = terminate_process_tree(process.pid) {
            log.error(
                "Could not stop a stuck NVIDIA Broadcast process during bridge recovery.",
                Some(&error),
            );
        }
    }
    for _ in 0..RESTART_ATTEMPTS {
        if cancellation.is_cancelled() {
            return;
        }
        if broadcast_processes().next().is_none() {
            break;
        }
        if !wait_unless_cancelled(cancellation, POLL_INTERVAL) {
            return;
        }
    }
    if cancellation.is_cancelled() {
        return;
    }
    if let Some(executable) = broadcast_executable() {
        if cancellation.is_cancelled() {
            return;
        }
        match spawn_hidden(&executable) {
            Ok(true) => return,
            Ok(false) => {}
            Err(error) => log.error(
                "Could not start NVIDIA Broadcast hidden for private bridge.",
                Some(&error),
            ),
        }
    }
    if cancellation.is_cancelled() {
        return;
    }
    log.info("NVIDIA Broadcast was not restarted because a Broadcast process is still present or the executable was not found.");
}

fn set_noise_removal_ui_blocking(
    log: &AppLog,
    enabled: bool,
    cancellation: &BroadcastCancellation,
) -> Result<(), String> {
    if cancellation.is_cancelled() {
        return Err(UI_CANCELLED.to_string());
    }
    let _com = ComApartment::initialize(COINIT_MULTITHREADED)
        .map_err(|error| format!("COM could not be initialized: {error}"))?;
    if cancellation.is_cancelled() {
        return Err(UI_CANCELLED.to_string());
    }
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
            .map_err(|error| format!("UI Automation could not be created: {error}"))?;

    if cancellation.is_cancelled() {
        return Err(UI_CANCELLED.to_string());
    }
    let WindowLookup::Found {
        window,
        opened_by_noise_toggle,
    } = open_or_find_window(&automation, cancellation)?
    else {
        return Err(UI_CANCELLED.to_string());
    };
    let handle = unsafe { window.CurrentNativeWindowHandle() }.unwrap_or_default();
    let _cleanup = opened_by_noise_toggle.then(|| OpenedWindowCleanup { handle, log });
    if cancellation.is_cancelled() {
        return Err(UI_CANCELLED.to_string());
    }
    toggle_noise_removal(&automation, &window, handle, enabled, log, cancellation)
}

enum WindowLookup {
    Found {
        window: IUIAutomationElement,
        opened_by_noise_toggle: bool,
    },
    Cancelled,
}

struct OpenedWindowCleanup<'a> {
    handle: HWND,
    log: &'a AppLog,
}

impl Drop for OpenedWindowCleanup<'_> {
    fn drop(&mut self) {
        if self.handle.0.is_null() {
            return;
        }
        hide_window(self.handle);
        self.log.info("Hid NVIDIA Broadcast window after toggle.");
    }
}

fn open_or_find_window(
    automation: &IUIAutomation,
    cancellation: &BroadcastCancellation,
) -> Result<WindowLookup, String> {
    if cancellation.is_cancelled() {
        return Ok(WindowLookup::Cancelled);
    }
    if let Some(window) = find_broadcast_window(automation).ok().flatten() {
        return Ok(WindowLookup::Found {
            window,
            opened_by_noise_toggle: false,
        });
    }
    if cancellation.is_cancelled() {
        return Ok(WindowLookup::Cancelled);
    }

    let executable = broadcast_executable()
        .filter(|path| path.is_file())
        .ok_or_else(|| WINDOW_UNOPENED.to_string())?;
    let executable: Vec<u16> = executable.as_os_str().encode_wide().chain([0]).collect();
    if cancellation.is_cancelled() {
        return Ok(WindowLookup::Cancelled);
    }
    let launched = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(executable.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if launched.0 as isize <= 32 {
        return Err(format!(
            "NVIDIA Broadcast could not be started: {}",
            std::io::Error::last_os_error()
        ));
    }

    for _ in 0..WINDOW_START_ATTEMPTS {
        if !wait_unless_cancelled(cancellation, POLL_INTERVAL) {
            return Ok(match find_broadcast_window(automation).ok().flatten() {
                Some(window) => WindowLookup::Found {
                    window,
                    opened_by_noise_toggle: true,
                },
                None => WindowLookup::Cancelled,
            });
        }
        if let Some(window) = find_broadcast_window(automation).ok().flatten() {
            return Ok(WindowLookup::Found {
                window,
                opened_by_noise_toggle: true,
            });
        }
    }
    Err(WINDOW_UNOPENED.to_string())
}

fn toggle_noise_removal(
    automation: &IUIAutomation,
    window: &IUIAutomationElement,
    handle: HWND,
    enabled: bool,
    log: &AppLog,
    cancellation: &BroadcastCancellation,
) -> Result<(), String> {
    if cancellation.is_cancelled() {
        return Err(UI_CANCELLED.to_string());
    }
    unsafe {
        let _ = SetForegroundWindow(handle);
    }
    if !wait_unless_cancelled(cancellation, FOREGROUND_SETTLE) {
        return Err(UI_CANCELLED.to_string());
    }
    if cancellation.is_cancelled() {
        return Err(UI_CANCELLED.to_string());
    }
    ensure_audio_page(automation, window);
    if cancellation.is_cancelled() {
        return Err(UI_CANCELLED.to_string());
    }

    let toggle = find_noise_toggle(automation, window)
        .ok()
        .flatten()
        .ok_or_else(|| TOGGLE_NOT_FOUND.to_string())?;
    if cancellation.is_cancelled() {
        return Err(UI_CANCELLED.to_string());
    }
    toggle_element_to_state_with_cancellation(&toggle, enabled, cancellation)
        .map_err(|error| error.to_string())?;
    if cancellation.is_cancelled() {
        return Err(UI_CANCELLED.to_string());
    }

    log.info(&format!(
        "NVIDIA Broadcast microphone noise removal set to {}.",
        if enabled { "on" } else { "off" }
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellable_wait_stops_when_the_guard_is_dropped() {
        let (cancellation, guard) = BroadcastCancellation::new();
        let blocking_cancellation = cancellation.clone();
        let waiter = std::thread::spawn(move || {
            wait_unless_cancelled(&blocking_cancellation, Duration::from_secs(2))
        });

        std::thread::sleep(Duration::from_millis(30));
        drop(guard);

        assert!(!waiter.join().expect("cancellable wait"));
        assert!(cancellation.is_cancelled());
    }
}
