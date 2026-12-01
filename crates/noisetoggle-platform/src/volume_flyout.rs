//! Native Rust port of the original `NoiseToggle.WindowsVolumeFlyout` helper.
//!
//! The observable behaviour is preserved exactly:
//!
//! * Nothing is done on platforms older than Windows 11 (build 22000).
//! * Suppressing locates Explorer's XAML host island window that carries the
//!   volume flyout, tags it with a private window property, then makes it
//!   fully transparent by adding `WS_EX_LAYERED` and setting a zero alpha.
//! * Restoring removes the private property first and only then drops the
//!   layered style, mirroring the original ordering and its early-out logic.
//! * Every Win32 failure is treated as "skip" or "roll back"; no error is
//!   surfaced to the caller, exactly like the managed original.
//!
//! The type owns a lifetime guard: dropping it restores any window it may
//! still have suppressed.

use windows::Wdk::System::SystemServices::RtlGetVersion;
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, RECT};
use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GWL_EXSTYLE, GetPropW, GetShellWindow, GetWindowLongW, GetWindowRect,
    GetWindowThreadProcessId, IsWindow, LWA_ALPHA, RemovePropW, SetLayeredWindowAttributes,
    SetPropW, SetWindowLongW, WS_EX_LAYERED,
};
use windows::core::w;

/// Windows 11 volume flyout suppressor with a lifetime guard.
///
/// Create one instance and call [`WindowsVolumeFlyout::set_suppressed`] to
/// toggle suppression. Dropping the value restores whatever it was hiding.
pub struct WindowsVolumeFlyout {
    hidden_window: HWND,
}

impl Default for WindowsVolumeFlyout {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsVolumeFlyout {
    /// Creates a fresh suppressor that is not currently hiding anything.
    pub fn new() -> Self {
        Self {
            hidden_window: HWND::default(),
        }
    }

    /// Enables or disables suppression of the Windows 11 volume flyout.
    ///
    /// This is a no-op on platforms older than Windows 11 (build 22000), just
    /// like the original `SetSuppressed` guard.
    pub fn set_suppressed(&mut self, suppress: bool) {
        if !is_supported_os() {
            return;
        }

        if !suppress {
            self.restore();
            return;
        }

        if !self.hidden_window.is_invalid()
            && unsafe { IsWindow(Some(self.hidden_window)) }.as_bool()
        {
            return;
        }

        // Forget any stale handle before searching again.
        self.hidden_window = HWND::default();
        let window = find_flyout();
        if window.is_invalid() {
            return;
        }

        // Already tagged by this (or a previous) suppressor: adopt it without
        // mutating its style again.
        if !unsafe { GetPropW(window, w!("NoiseToggle.Hs80MaxFlyout")) }.is_invalid() {
            self.hidden_window = window;
            return;
        }

        let style = unsafe { GetWindowLongW(window, GWL_EXSTYLE) };
        let layered_bit = WS_EX_LAYERED.0 as i32;

        // Already layered, or tagging failed: leave the window untouched.
        if (style & layered_bit) != 0
            || unsafe {
                SetPropW(
                    window,
                    w!("NoiseToggle.Hs80MaxFlyout"),
                    Some(HANDLE(core::ptr::without_provenance_mut(1))),
                )
            }
            .is_err()
        {
            return;
        }

        unsafe {
            SetWindowLongW(window, GWL_EXSTYLE, style | layered_bit);
        }

        if unsafe { SetLayeredWindowAttributes(window, COLORREF(0), 0, LWA_ALPHA) }.is_ok() {
            self.hidden_window = window;
        } else {
            // Roll back the style and the ownership tag on failure.
            unsafe {
                SetWindowLongW(window, GWL_EXSTYLE, style);
                let _ = RemovePropW(window, w!("NoiseToggle.Hs80MaxFlyout"));
            }
        }
    }

    /// Restores the previously hidden window, if any.
    fn restore(&mut self) {
        if !self.hidden_window.is_invalid() {
            let removed =
                unsafe { RemovePropW(self.hidden_window, w!("NoiseToggle.Hs80MaxFlyout")) };
            if removed.is_ok() {
                let layered_bit = WS_EX_LAYERED.0 as i32;
                let style = unsafe { GetWindowLongW(self.hidden_window, GWL_EXSTYLE) };
                unsafe {
                    SetWindowLongW(self.hidden_window, GWL_EXSTYLE, style & !layered_bit);
                }
            }
        }
        self.hidden_window = HWND::default();
    }
}

impl Drop for WindowsVolumeFlyout {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Locates Explorer's volume flyout host window.
///
/// Returns a null `HWND` when no unambiguous match exists, matching the
/// original `FindFlyout` contract.
fn find_flyout() -> HWND {
    let mut shell_process: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(GetShellWindow(), Some(&mut shell_process));
    }
    if shell_process == 0 {
        return HWND::default();
    }

    let mut matched = HWND::default();
    let mut window = HWND::default();

    loop {
        window = unsafe {
            FindWindowExW(
                None,
                Some(window),
                w!("XamlExplorerHostIslandWindow"),
                w!(""),
            )
        }
        .unwrap_or_default();

        if window.is_invalid() {
            break;
        }

        let mut process: u32 = 0;
        unsafe {
            GetWindowThreadProcessId(window, Some(&mut process));
        }
        if process != shell_process {
            continue;
        }

        let mut rect = RECT::default();
        if unsafe { GetWindowRect(window, &mut rect) }.is_err() {
            continue;
        }

        // Explorer also reuses this host class for fullscreen surfaces. Only
        // match a small horizontal flyout with the expected XAML content
        // window.
        let dpi = unsafe { GetDpiForWindow(window) };
        let scale = dpi.max(96) as f64 / 96.0;
        let width = (rect.right - rect.left) as f64 / scale;
        let height = (rect.bottom - rect.top) as f64 / scale;

        if !(120.0..=360.0).contains(&width)
            || !(32.0..=100.0).contains(&height)
            || width < height * 2.0
        {
            continue;
        }

        let content = unsafe {
            FindWindowExW(
                Some(window),
                None,
                w!("Windows.UI.Composition.DesktopWindowContentBridge"),
                w!("DesktopWindowXamlSource"),
            )
        }
        .unwrap_or_default();
        if content.is_invalid() {
            continue;
        }

        // A second candidate means the result is ambiguous: refuse to act.
        if !matched.is_invalid() {
            return HWND::default();
        }
        matched = window;
    }

    matched
}

/// Mirrors `OperatingSystem.IsWindowsVersionAtLeast(10, 0, 22000)`.
fn is_supported_os() -> bool {
    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: core::mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };

    let status = unsafe { RtlGetVersion(&mut info) };
    if status.0 != 0 {
        return false;
    }

    (info.dwMajorVersion, info.dwMinorVersion, info.dwBuildNumber) >= (10, 0, 22000)
}
