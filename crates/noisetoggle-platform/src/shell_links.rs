//! Windows Shell link (.lnk) helpers shared by the scanner and the installer.
//!
//! The caller owns COM: call `CoInitializeEx` on this thread before use and
//! `CoUninitialize` after. No apartment is initialized here.

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::core::{Interface, PCWSTR, Result};

/// Path length used for resolving targets: long paths are kept intact and
/// never truncated to MAX_PATH.
const TARGET_CAPACITY: usize = 32768;

fn wide(value: &std::ffi::OsStr) -> Vec<u16> {
    value.encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
fn from_wide(buffer: &[u16]) -> PathBuf {
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    PathBuf::from(String::from_utf16_lossy(&buffer[..end]))
}

unsafe fn create_link() -> Result<IShellLinkW> {
    unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
}

fn resolve(path: &Path) -> Result<Option<PathBuf>> {
    let link = unsafe { create_link()? };
    let persist: IPersistFile = link.cast()?;
    let file = wide(path.as_os_str());
    unsafe {
        persist.Load(PCWSTR(file.as_ptr()), STGM_READ)?;
        let mut buffer = vec![0u16; TARGET_CAPACITY];
        // Flags 0: expand environment strings, matching WScript.Shell TargetPath.
        link.GetPath(&mut buffer, std::ptr::null_mut(), 0)?;
        let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        Ok(if end == 0 {
            None
        } else {
            Some(PathBuf::from(String::from_utf16_lossy(&buffer[..end])))
        })
    }
}

/// Resolve a shortcut's target like `GameScanner.TryResolveShortcut`.
///
/// The pinned scanner swallows every failure and treats it as "no target", so
/// this entry point does the same: any COM/IO failure yields `Ok(None)`.
/// Empty or non-file targets also yield `Ok(None)`.
pub fn read_target(path: &Path) -> Result<Option<PathBuf>> {
    Ok(resolve(path).unwrap_or(None))
}

/// Create or overwrite `link_path` with the target, working directory and
/// icon (`<target>,0`) used by the pinned start-menu shortcut.
pub fn write_shortcut(link_path: &Path, target: &Path, working: &Path) -> Result<()> {
    let target_w = wide(target.as_os_str());
    let working_w = wide(working.as_os_str());

    let link = unsafe { create_link()? };
    let persist: IPersistFile = link.cast()?;
    let link_w = wide(link_path.as_os_str());

    unsafe {
        link.SetPath(PCWSTR(target_w.as_ptr()))?;
        link.SetWorkingDirectory(PCWSTR(working_w.as_ptr()))?;
        // WScript's "<target>,0" supplies the native path and index separately.
        link.SetIconLocation(PCWSTR(target_w.as_ptr()), 0)?;
        // fRemember = TRUE, as WScript.Shell Shortcut.Save does.
        persist.Save(PCWSTR(link_w.as_ptr()), true)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;

    use super::*;
    use crate::com::ComApartment;

    #[test]
    fn installer_shortcut_stores_target_and_icon_index_separately() {
        let _com = ComApartment::initialize(COINIT_APARTMENTTHREADED).unwrap();
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!("NoiseToggle shortcut {nonce}"));
        fs::create_dir(&directory).unwrap();
        let target = directory.join("NoiseToggle, fixture.exe");
        let shortcut = directory.join("NoiseToggle.lnk");
        fs::write(&target, b"shortcut target fixture").unwrap();
        write_shortcut(&shortcut, &target, &directory).unwrap();

        let link = unsafe { create_link().unwrap() };
        let persist: IPersistFile = link.cast().unwrap();
        let path = wide(shortcut.as_os_str());
        let mut icon = [0; 1024];
        let mut working = [0; 1024];
        let mut index = -1;
        unsafe {
            persist.Load(PCWSTR(path.as_ptr()), STGM_READ).unwrap();
            link.GetIconLocation(&mut icon, &mut index).unwrap();
            link.GetWorkingDirectory(&mut working).unwrap();
        }
        let resolved_target = read_target(&shortcut).unwrap();
        drop(persist);
        drop(link);
        fs::remove_file(shortcut).unwrap();
        fs::remove_file(&target).unwrap();
        fs::remove_dir(&directory).unwrap();

        assert_eq!(resolved_target, Some(target.clone()));
        assert_eq!(from_wide(&working), directory);
        assert_eq!(from_wide(&icon), target);
        assert_eq!(index, 0);
    }
}
