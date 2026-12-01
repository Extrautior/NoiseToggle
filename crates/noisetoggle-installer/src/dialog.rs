//! Native component-selection dialog.
//!
//! The combined installer uses `TaskDialogIndirect` (comctl32 v6 is activated
//! by the embedded application manifest) so the Clip Studio option is a real
//! verification checkbox. The function is resolved dynamically so test and
//! non-packaged binaries, which do not carry the visual-styles manifest, can
//! still load; when comctl32 v6 is unavailable the caller falls back to a
//! MessageBox confirmation.

use std::mem::size_of;
use std::path::Path;

use windows::Win32::Foundation::FreeLibrary;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Controls::{
    TASKDIALOG_FLAGS, TASKDIALOGCONFIG, TDCBF_CANCEL_BUTTON, TDCBF_OK_BUTTON,
    TDF_ALLOW_DIALOG_CANCELLATION, TDF_VERIFICATION_FLAG_CHECKED,
};
use windows::Win32::UI::WindowsAndMessaging::{
    IDOK, MB_ICONINFORMATION, MB_OKCANCEL, MESSAGEBOX_RESULT, MESSAGEBOX_STYLE, MessageBoxW,
};
use windows::core::{BOOL, PCWSTR, s, w};

use crate::bundle::Version;
use crate::plan::ComponentOffer;

pub const INSTALL_DIRECTORY_HINT: &str = "NoiseToggle is required. Clip Studio is optional.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComponentChoice {
    NotBundled,
    Install { checked: bool },
    AlreadyInstalled { version: Version },
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn msg(text: &str, caption: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    let text = wide(text);
    let caption = wide(caption);
    unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), PCWSTR(caption.as_ptr()), style) }
}

type TaskDialogIndirectFn = unsafe extern "system" fn(
    *const TASKDIALOGCONFIG,
    *mut i32,
    *mut i32,
    *mut BOOL,
) -> windows::core::HRESULT;

fn task_dialog(config: &TASKDIALOGCONFIG, checked: &mut BOOL) -> Option<i32> {
    unsafe {
        let module = LoadLibraryW(w!("comctl32.dll")).ok()?;
        let Some(procedure) = GetProcAddress(module, s!("TaskDialogIndirect")) else {
            let _ = FreeLibrary(module);
            return None;
        };
        let function: TaskDialogIndirectFn = std::mem::transmute(procedure);
        let mut button = 0_i32;
        let _ = function(
            config,
            &mut button,
            std::ptr::null_mut(),
            checked as *mut BOOL,
        );
        let _ = FreeLibrary(module);
        Some(button)
    }
}

/// Returns `None` when the user cancels setup.
pub fn prompt_components(install_dir: &Path, offer: ComponentOffer) -> Option<ComponentChoice> {
    let title = wide("NoiseToggle Setup");
    let instruction = wide("Install NoiseToggle");

    match offer {
        ComponentOffer::NotBundled => {
            let text = format!("Install NoiseToggle to:\r\n{}", install_dir.display());
            (msg(&text, "NoiseToggle Setup", MB_OKCANCEL | MB_ICONINFORMATION) == IDOK)
                .then_some(ComponentChoice::NotBundled)
        }
        ComponentOffer::AlreadyInstalled { version } => {
            let content = wide(&format!(
                "NoiseToggle will be installed to:\r\n{}\r\n\r\nNoiseToggle Clip Studio {version} is already installed and will not be changed.",
                install_dir.display()
            ));
            let config = TASKDIALOGCONFIG {
                cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
                dwFlags: TDF_ALLOW_DIALOG_CANCELLATION,
                dwCommonButtons: TDCBF_OK_BUTTON | TDCBF_CANCEL_BUTTON,
                pszWindowTitle: PCWSTR(title.as_ptr()),
                pszMainInstruction: PCWSTR(instruction.as_ptr()),
                pszContent: PCWSTR(content.as_ptr()),
                ..Default::default()
            };
            let mut checked = BOOL(0);
            let button = task_dialog(&config, &mut checked)?;
            (button == IDOK.0).then_some(ComponentChoice::AlreadyInstalled { version })
        }
        ComponentOffer::Install { default_checked } => {
            let content = wide(&format!(
                "NoiseToggle will be installed to:\r\n{}\r\n\r\n{}",
                install_dir.display(),
                INSTALL_DIRECTORY_HINT
            ));
            let verification = wide("Also install NoiseToggle Clip Studio (video editor)");
            let mut flags: TASKDIALOG_FLAGS = TDF_ALLOW_DIALOG_CANCELLATION;
            if default_checked {
                flags |= TDF_VERIFICATION_FLAG_CHECKED;
            }
            let config = TASKDIALOGCONFIG {
                cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
                dwFlags: flags,
                dwCommonButtons: TDCBF_OK_BUTTON | TDCBF_CANCEL_BUTTON,
                pszWindowTitle: PCWSTR(title.as_ptr()),
                pszMainInstruction: PCWSTR(instruction.as_ptr()),
                pszContent: PCWSTR(content.as_ptr()),
                pszVerificationText: PCWSTR(verification.as_ptr()),
                ..Default::default()
            };
            let mut checked = BOOL(default_checked as i32);
            let button = match task_dialog(&config, &mut checked) {
                Some(button) => button,
                None => {
                    // No comctl32 v6 (only reachable for unpackaged builds):
                    // ask with the previous MessageBox semantics.
                    let text = format!(
                        "Install NoiseToggle to:\r\n{}\r\n\r\nThe bundled NoiseToggle Clip Studio video editor will also be installed.",
                        install_dir.display()
                    );
                    if msg(&text, "NoiseToggle Setup", MB_OKCANCEL | MB_ICONINFORMATION) != IDOK {
                        return None;
                    }
                    return Some(ComponentChoice::Install {
                        checked: default_checked,
                    });
                }
            };
            (button == IDOK.0).then_some(ComponentChoice::Install {
                checked: checked.as_bool(),
            })
        }
    }
}
