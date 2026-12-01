//! Owner-window adapter for the HS80 MAX wheel (NoiseToggle `Hs80MaxWheel` port).
//!
//! Endpoint COM is created and released only on the owner STA (the thread that
//! owns `hwnd`). WASAPI callbacks never touch guard state: they drop
//! `(context, volume)` into a thread-safe mailbox and post `WM_VOLUME_NOTIFY`
//! back to the owning window, so the relay is pointer-free. Restoration timing
//! is delegated to `hs80_volume::Hs80MaxState` (100 ms lead, 350 ms burst,
//! 45 ms restore timer, 5 s endpoint refresh), unchanged from the original.

use std::io;
use std::sync::mpsc::{Receiver, channel};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::WindowsAndMessaging::{
    KillTimer, PostMessageW, SetTimer, WM_APP, WM_INPUT, WM_TIMER,
};
use windows::core::GUID;

use noisetoggle_config::AppLog;
use noisetoggle_platform::{
    endpoint_volume::Hs80EndpointVolume,
    hs80_raw::RawWheel,
    hs80_volume::{Direction, Hs80MaxState, RESTORE_DELAY_MS, RestoreTag},
    media_key_hook::MediaWheelAction,
    volume_flyout::WindowsVolumeFlyout,
};

/// `WM_APP + 1` == the original `WmRestoreVolume` (0x8001).
const WM_RESTORE_VOLUME: u32 = WM_APP + 1;
const WM_VOLUME_NOTIFY: u32 = WM_APP + 2;
const TIMER_RESTORE: usize = 0xA801;
const TIMER_REFRESH: usize = 0xA802;
const REFRESH_MS: u32 = 5_000;

/// Latest WASAPI notification, delivered to the owner STA by message.
type VolumeNotification = (u64, RestoreTag, f32);

pub struct HeadsetGuard {
    hwnd: HWND,
    _log: AppLog,
    _raw: RawWheel,
    state: Hs80MaxState,
    endpoint: Option<Hs80EndpointVolume>,
    flyout: WindowsVolumeFlyout,
    mailbox: Option<Receiver<VolumeNotification>>,
    capture: bool,
}

impl HeadsetGuard {
    pub fn new(hwnd: HWND, log: AppLog) -> io::Result<Self> {
        let raw = RawWheel::register(hwnd).map_err(io::Error::other)?;
        let mut guard = Self {
            hwnd,
            _log: log,
            _raw: raw,
            state: Hs80MaxState::initialize(),
            endpoint: None,
            flyout: WindowsVolumeFlyout::new(),
            mailbox: None,
            capture: false,
        };
        guard.refresh_endpoint();
        guard.update_flyout();
        if unsafe { SetTimer(Some(hwnd), TIMER_REFRESH, REFRESH_MS, None) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(guard)
    }

    /// Mirrors the original `_capture` callback supplied by the host.
    pub fn set_capture(&mut self, capture: bool) {
        self.capture = capture;
        self.update_flyout();
    }

    /// Message pump entry; returns decoded wheel turns only.
    pub fn on_message(&mut self, msg: u32, w: WPARAM, l: LPARAM) -> Option<Vec<MediaWheelAction>> {
        match msg {
            WM_INPUT => self.turns(l),
            WM_VOLUME_NOTIFY => {
                self.drain_notification();
                None
            }
            WM_RESTORE_VOLUME => {
                // Consume the single-shot gate, then restore (original order).
                self.state.restore_post_failed();
                self.restore_volume();
                None
            }
            WM_TIMER if w.0 == TIMER_RESTORE => {
                let _ = unsafe { KillTimer(Some(self.hwnd), TIMER_RESTORE) };
                self.restore_volume();
                None
            }
            WM_TIMER if w.0 == TIMER_REFRESH => {
                self.refresh_endpoint();
                self.update_flyout();
                None
            }
            _ => None,
        }
    }

    fn turns(&mut self, l: LPARAM) -> Option<Vec<MediaWheelAction>> {
        let actions = RawWheel::turns(l);
        if actions.is_empty() {
            return None;
        }
        if self.capture {
            self.update_flyout();
            let now = now_ms();
            for action in &actions {
                let direction = match action {
                    MediaWheelAction::Clockwise => Direction::Up,
                    _ => Direction::Down,
                };
                let outcome = self.state.raw_hid_turn(now, direction);
                if outcome.post_restore {
                    self.post_restore();
                }
                if outcome.start_restore_timer {
                    let delay = RESTORE_DELAY_MS as u32;
                    unsafe { SetTimer(Some(self.hwnd), TIMER_RESTORE, delay, None) };
                }
            }
        }
        Some(actions)
    }

    fn drain_notification(&mut self) {
        let mut post_restore = false;
        if let Some(mailbox) = &self.mailbox {
            for (at, context, volume) in mailbox.try_iter() {
                let outcome = self.state.endpoint_notification(at, context, volume);
                post_restore |= outcome.post_restore;
            }
        }
        if self.capture && post_restore {
            self.post_restore();
        }
    }

    fn post_restore(&mut self) {
        if !self.state.try_begin_restore() {
            return;
        }
        let posted =
            unsafe { PostMessageW(Some(self.hwnd), WM_RESTORE_VOLUME, WPARAM(0), LPARAM(0)) };
        if posted.is_err() {
            self.state.restore_post_failed();
        }
    }

    fn restore_volume(&mut self) {
        if !self.capture {
            return;
        }
        let Some(target) = self.state.restore_target() else {
            return;
        };
        let Some(endpoint) = &self.endpoint else {
            return;
        };
        let Ok(current) = endpoint.master_volume() else {
            return;
        };
        if Hs80MaxState::should_apply(target, current) {
            // Headset may have disconnected; COM failure is ignored as before.
            let _ = endpoint.set_master_volume(target);
        }
    }

    fn refresh_endpoint(&mut self) {
        if let Some(endpoint) = &self.endpoint
            && endpoint.is_active().unwrap_or(false)
        {
            return;
        }
        self.endpoint = None;
        self.mailbox = None;

        let (send, receive) = channel();
        let owner = self.hwnd.0 as isize;
        let deliver = move |context: GUID, volume: f32| {
            if send
                .send((now_ms(), RestoreTag(guid_key(context)), volume))
                .is_ok()
            {
                let hwnd = HWND(owner as *mut _);
                let _ = unsafe { PostMessageW(Some(hwnd), WM_VOLUME_NOTIFY, WPARAM(0), LPARAM(0)) };
            }
        };

        match Hs80EndpointVolume::open(deliver) {
            Ok(endpoint) => {
                self.state.connect_endpoint(
                    RestoreTag(guid_key(endpoint.restore_context)),
                    endpoint.baseline_volume,
                );
                self.endpoint = Some(endpoint);
                self.mailbox = Some(receive);
            }
            Err(_) => self.state.reset_endpoint(),
        }
    }

    fn update_flyout(&mut self) {
        self.flyout
            .set_suppressed(self.endpoint.is_some() && self.capture);
    }
}

impl Drop for HeadsetGuard {
    fn drop(&mut self) {
        let _ = unsafe { KillTimer(Some(self.hwnd), TIMER_RESTORE) };
        let _ = unsafe { KillTimer(Some(self.hwnd), TIMER_REFRESH) };
    }
}

fn now_ms() -> u64 {
    unsafe { GetTickCount64() }
}

fn guid_key(g: GUID) -> u128 {
    (u128::from(g.data1) << 96)
        | (u128::from(g.data2) << 80)
        | (u128::from(g.data3) << 64)
        | u128::from(u64::from_be_bytes(g.data4))
}
