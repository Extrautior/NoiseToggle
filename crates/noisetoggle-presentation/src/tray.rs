//! Shell_NotifyIconW tray resource wrapper, parity with NoiseToggle TrayAppContext.
//! The caller owns the HWND/HICON and the WM_APP message id; the app message loop
//! (WM_CONTEXTMENU / NIN_BALLOON* dispatch) is intentionally not implemented here.

use core::mem::size_of;
use noisetoggle_core::audio::Severity;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_ERROR, NIIF_INFO, NIIF_WARNING, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::HICON;

/// `_trayIcon.Text` is capped at 63 chars, no ellipsis (ToolStripItem text: 55).
pub const TRAY_TIP_MAX: usize = 63;
/// `message[..250] + "..."`.
pub const BALLOON_TEXT_MAX: usize = 250;
/// `szInfoTitle` holds at most 63 UTF-16 units plus the terminator.
pub const BALLOON_TITLE_MAX: usize = 63;
/// Balloon lifetime; Vista+ ignores `uTimeout` and uses the system accessibility value.
pub const BALLOON_TIMEOUT_MS: u32 = 3000;

type WinResult<T> = windows::core::Result<T>;

fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn fit(src: &[u16], max: usize) -> Vec<u16> {
    src[..src.len().min(max)].to_vec()
}

/// Tooltip units: truncate at 63 UTF-16 code units, no ellipsis (C# `text[..63]`).
pub fn tray_tip(text: &str) -> Vec<u16> {
    fit(&utf16(text), TRAY_TIP_MAX)
}

/// Balloon body units: truncate at 250 UTF-16 code units, then append "...".
pub fn balloon_text(message: &str) -> Vec<u16> {
    let units = utf16(message);
    if units.len() > BALLOON_TEXT_MAX {
        let mut out = fit(&units, BALLOON_TEXT_MAX);
        out.extend(utf16("..."));
        out
    } else {
        units
    }
}

/// Balloon title units: Windows keeps 63 units; longer titles are cut, not extended.
pub fn balloon_title(title: &str) -> Vec<u16> {
    fit(&utf16(title), BALLOON_TITLE_MAX)
}

fn write_str(dst: &mut [u16], units: &[u16]) {
    let n = units.len().min(dst.len().saturating_sub(1));
    dst[..n].copy_from_slice(&units[..n]);
}

fn check(ok: windows::core::BOOL) -> WinResult<()> {
    if ok.as_bool() {
        Ok(())
    } else {
        Err(windows::core::Error::from_win32())
    }
}

pub struct TrayIcon {
    hwnd: HWND,
    id: u32,
    present: bool,
}

impl TrayIcon {
    pub fn new(hwnd: HWND, hicon: HICON, id: u32, callback_message: u32) -> WinResult<Self> {
        let mut nid = Self::base(hwnd, id);
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = callback_message;
        nid.hIcon = hicon;
        write_str(&mut nid.szTip, &tray_tip("NoiseToggle"));
        check(unsafe { Shell_NotifyIconW(NIM_ADD, &nid) })?;
        Ok(Self {
            hwnd,
            id,
            present: true,
        })
    }

    pub fn update_status(&mut self, text: &str) -> WinResult<()> {
        if !self.present {
            return Ok(());
        }
        let mut nid = Self::base(self.hwnd, self.id);
        nid.uFlags = NIF_TIP;
        write_str(&mut nid.szTip, &tray_tip(text));
        check(unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) })
    }

    pub fn show_balloon(
        &mut self,
        title: &str,
        message: &str,
        severity: Severity,
    ) -> WinResult<()> {
        if !self.present {
            return Ok(());
        }
        let mut nid = Self::base(self.hwnd, self.id);
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = match severity {
            Severity::Info => NIIF_INFO,
            Severity::Warning => NIIF_WARNING,
            Severity::Error => NIIF_ERROR,
        };
        nid.Anonymous.uTimeout = BALLOON_TIMEOUT_MS;
        write_str(&mut nid.szInfoTitle, &balloon_title(title));
        write_str(&mut nid.szInfo, &balloon_text(message));
        check(unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) })
    }

    fn base(hwnd: HWND, id: u32) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: id,
            ..Default::default()
        }
    }
}

impl TrayIcon {
    pub fn remove(&mut self) {
        if !self.present {
            return;
        }
        self.present = false;
        let nid = Self::base(self.hwnd, self.id);
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.remove();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_tip_caps_at_63_without_ellipsis() {
        assert_eq!(tray_tip(&"a".repeat(80)).len(), 63);
        assert_eq!(tray_tip("short"), utf16("short"));
    }

    #[test]
    fn balloon_text_caps_at_250_plus_ellipsis() {
        let exact = balloon_text(&"c".repeat(250));
        assert_eq!(exact.len(), 250);
        let over = balloon_text(&"b".repeat(251));
        assert_eq!(over.len(), 253);
        assert_eq!(&over[250..], &['.' as u16, '.' as u16, '.' as u16]);
    }

    #[test]
    fn truncation_counts_utf16_code_units() {
        let emoji: String = std::iter::repeat_n('\u{1F600}', 40).collect();
        assert_eq!(tray_tip(&emoji).len(), 63);
        let big: String = std::iter::repeat_n('\u{1F600}', 200).collect();
        assert_eq!(balloon_text(&big).len(), 253);
    }

    #[test]
    fn balloon_title_caps_at_63() {
        assert_eq!(balloon_title(&"t".repeat(100)).len(), 63);
    }

    #[test]
    fn write_str_keeps_null_terminator() {
        let mut buf = [0u16; 64];
        write_str(&mut buf, &tray_tip(&"z".repeat(80)));
        assert_eq!(buf[62], 'z' as u16);
        assert_eq!(buf[63], 0);
    }
}
