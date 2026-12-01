//! Elevated self-relaunch for broadcast-bridge maintenance (BroadcastBridgeInstaller.cs).
//! argv dispatch uses `noisetoggle_core::maintenance_action`; this module takes the
//! resolved action plus its fixed native argument. The caller shows the original
//! tray notification when this returns an error (including UAC cancel).

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use noisetoggle_core::maintenance_action::{
    BroadcastBridgeMaintenanceAction as MaintenanceAction, INSTALL_ARGUMENT, RESTORE_ARGUMENT,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::PCWSTR;

#[derive(Debug)]
pub enum ElevatedLaunchError {
    /// Process path missing or not an existing file.
    ExecutableUnavailable,
    LaunchFailed(windows::core::Error),
}

impl std::fmt::Display for ElevatedLaunchError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ExecutableUnavailable => formatter.write_str("NoiseToggle could not locate its own executable for the elevated bridge installer."),
            Self::LaunchFailed(error) => formatter.write_str(&error.message()),
        }
    }
}

/// Map the parsed action to the fixed native argument. Never interpolates user text.
pub fn native_argument(action: MaintenanceAction) -> &'static str {
    match action {
        MaintenanceAction::Install => INSTALL_ARGUMENT,
        MaintenanceAction::Restore => RESTORE_ARGUMENT,
    }
}

fn wide_null(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(std::iter::once(0)).collect()
}

/// Handle to a launched elevated maintenance child. Owned so the process
/// handle is always closed, including when the launch is not watched.
pub struct ElevatedChild {
    handle: HANDLE,
}

// SAFETY: a process HANDLE is a kernel object that is not thread-affine; it may
// be waited on and closed from any thread. `ElevatedChild` owns it exclusively.
unsafe impl Send for ElevatedChild {}

impl ElevatedChild {
    /// The shell did not return a process handle, so completion cannot be
    /// observed (the child still runs).
    pub fn is_trackable(&self) -> bool {
        !self.handle.is_invalid()
    }

    /// Blocks until the elevated child exits. Consumes the handle.
    pub fn wait(self) {
        if self.handle.is_invalid() {
            return;
        }
        unsafe {
            // INFINITE: the child is the owner-modal maintenance dialog.
            let _ = WaitForSingleObject(self.handle, u32::MAX);
        }
    }
}

impl Drop for ElevatedChild {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

/// Relaunch this executable elevated with Verb="runas" and the native argument,
/// working directory = executable directory (AppContext.BaseDirectory).
///
/// `SEE_MASK_NOCLOSEPROCESS` hands back the child handle so the caller can tell
/// when the elevated maintenance dialog finishes (for example to keep a second
/// install from starting). `SEE_MASK_NOASYNC` keeps the call scoped to the
/// usual ShellExecuteEx contract.
pub fn start_elevated(action: MaintenanceAction) -> Result<ElevatedChild, ElevatedLaunchError> {
    let executable = std::env::current_exe()
        .ok()
        .filter(|path| path.is_file())
        .ok_or(ElevatedLaunchError::ExecutableUnavailable)?;
    let directory: PathBuf = executable
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let argument = native_argument(action);

    let verb = wide_null(OsStr::new("runas"));
    let file = wide_null(executable.as_os_str());
    let params = wide_null(OsStr::new(argument));
    let cwd = wide_null(directory.as_os_str());

    let mut operation = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        lpDirectory: PCWSTR(cwd.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut operation) }.map_err(ElevatedLaunchError::LaunchFailed)?;
    Ok(ElevatedChild {
        handle: operation.hProcess,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Pure argument test only: no UAC prompt, no ShellExecuteW, no production path.
    #[test]
    fn native_arguments_are_fixed_and_exact() {
        assert_eq!(
            native_argument(MaintenanceAction::Install),
            "--install-broadcast-bridge"
        );
        assert_eq!(
            native_argument(MaintenanceAction::Restore),
            "--restore-broadcast-bridge"
        );
        assert_eq!(INSTALL_ARGUMENT.len(), 26);
        assert_eq!(wide_null(OsStr::new(RESTORE_ARGUMENT)).last(), Some(&0));
    }

    #[test]
    fn an_untrackable_child_is_inert_and_waits_immediately() {
        // No process is launched: the handle is the null HANDLE value.
        let child = ElevatedChild {
            handle: HANDLE::default(),
        };
        assert!(!child.is_trackable());
        child.wait();
    }
}
