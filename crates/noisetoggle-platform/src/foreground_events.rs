//! Event-driven notice that another application became the foreground app.
//!
//! One out-of-context WinEvent hook (`EVENT_SYSTEM_FOREGROUND`) on the
//! installing (UI) thread. When the foreground *process* changes to another
//! application, a message is posted to the owner window; nothing polls. The
//! media wheel uses it to move its keyboard hook back to the front of the
//! chain after a game or overlay may have installed its own hook.

use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_SYSTEM_FOREGROUND, GetWindowThreadProcessId, PostMessageW, WINEVENT_OUTOFCONTEXT,
};

static TARGET: AtomicIsize = AtomicIsize::new(0);
static MESSAGE: AtomicU32 = AtomicU32::new(0);
static LAST_PID: AtomicU32 = AtomicU32::new(0);

/// Notify only when focus moves to a *different* other application.
/// NoiseToggle's own windows (tray menu, Settings, HUD) and "no window" are
/// ignored, so returning to the same app after them does not count.
pub fn should_notify(previous: u32, next: u32, own: u32) -> bool {
    next != 0 && next != own && next != previous
}

unsafe extern "system" fn on_foreground(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    // OBJID_WINDOW == 0: ignore child-object notifications.
    if id_object != 0 || hwnd.0.is_null() {
        return;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    let own = unsafe { GetCurrentProcessId() };
    if !should_notify(LAST_PID.load(Ordering::Relaxed), pid, own) {
        return;
    }
    LAST_PID.store(pid, Ordering::Relaxed);
    let target = TARGET.load(Ordering::Relaxed);
    let message = MESSAGE.load(Ordering::Relaxed);
    if target != 0 && message != 0 {
        let _ = unsafe {
            PostMessageW(
                Some(HWND(target as *mut _)),
                message,
                WPARAM(pid as usize),
                LPARAM(0),
            )
        };
    }
}

/// Posts `message` (wparam = new foreground pid) to `owner` on each change of
/// foreground application. Unhooks on drop. One instance per process; the
/// installing thread must pump messages.
pub struct ForegroundEvents {
    hook: HWINEVENTHOOK,
}

impl ForegroundEvents {
    pub fn start(owner: HWND, message: u32) -> Option<Self> {
        TARGET.store(owner.0 as isize, Ordering::Relaxed);
        MESSAGE.store(message, Ordering::Relaxed);
        LAST_PID.store(0, Ordering::Relaxed);
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(on_foreground),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if hook.0.is_null() {
            TARGET.store(0, Ordering::Relaxed);
            MESSAGE.store(0, Ordering::Relaxed);
            return None;
        }
        Some(Self { hook })
    }
}

impl Drop for ForegroundEvents {
    fn drop(&mut self) {
        let _ = unsafe { UnhookWinEvent(self.hook) };
        TARGET.store(0, Ordering::Relaxed);
        MESSAGE.store(0, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::should_notify;

    const OWN: u32 = 100;

    #[test]
    fn a_new_application_triggers_a_notice() {
        assert!(should_notify(0, 488, OWN));
        assert!(should_notify(488, 28196, OWN));
    }

    #[test]
    fn same_app_own_windows_and_no_window_are_ignored() {
        assert!(!should_notify(488, 488, OWN), "same application again");
        assert!(
            !should_notify(488, OWN, OWN),
            "NoiseToggle's own tray/HUD/Settings"
        );
        assert!(!should_notify(488, 0, OWN), "no foreground window");
    }
}
