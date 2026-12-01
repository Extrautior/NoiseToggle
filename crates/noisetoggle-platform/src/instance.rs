//! Native per-session single-instance guard mirroring `NoiseToggle.Program`.

use std::path::Path;

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::{PCWSTR, Result};

use crate::known_folders::profile_root;

const BASE_MUTEX_NAME: &str = "NoiseToggle.TrayApp";

/// Owned handle to the single-instance mutex; released on drop.
pub struct SingleInstance {
    handle: HANDLE,
}

impl SingleInstance {
    /// Acquires initial ownership of the named mutex.
    ///
    /// `Ok(None)` means the kernel object already existed. When
    /// `NOISETOGGLE_PROFILE_DIR` is set, the mutex name carries a stable suffix
    /// derived from that directory so an isolated run does not collide with the
    /// user's normal instance (and vice versa).
    pub fn acquire() -> Result<Option<Self>> {
        let name = mutex_name_for(profile_root().as_deref());
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let handle = unsafe { CreateMutexW(None, true, PCWSTR(wide.as_ptr()))? };
        // Read immediately: any intervening Win32 call would clobber this value.
        let already_existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if already_existed {
            // SAFETY: `handle` is a live handle returned by `CreateMutexW`.
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Ok(None);
        }
        Ok(Some(Self { handle }))
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: `self.handle` is owned by this guard and closed exactly once.
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

/// The mutex name used for a given profile override. `None` (no override)
/// returns the unchanged legacy name.
fn mutex_name_for(profile: Option<&Path>) -> String {
    match profile {
        None => BASE_MUTEX_NAME.to_owned(),
        Some(root) => format!("{BASE_MUTEX_NAME}.profile-{:016x}", profile_hash(root)),
    }
}

/// Stable FNV-1a hash of the profile directory. Windows paths are
/// case-insensitive, so the hash is computed over the lowercased path with
/// trailing separators removed.
fn profile_hash(path: &Path) -> u64 {
    let text = path.to_string_lossy().to_lowercase();
    let text = text.trim_end_matches(['\\', '/']);
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{BASE_MUTEX_NAME, mutex_name_for};

    #[test]
    fn without_an_override_the_mutex_name_is_unchanged() {
        assert_eq!(mutex_name_for(None), BASE_MUTEX_NAME);
        assert_eq!(mutex_name_for(None), "NoiseToggle.TrayApp");
    }

    #[test]
    fn an_override_gets_a_stable_case_insensitive_suffix() {
        let a = mutex_name_for(Some(Path::new(r"C:\Temp\NoiseToggle-Profile")));
        let b = mutex_name_for(Some(Path::new(r"c:\temp\noisetoggle-profile")));
        let c = mutex_name_for(Some(Path::new(r"C:\Temp\NoiseToggle-Profile\")));
        let other = mutex_name_for(Some(Path::new(r"C:\Temp\other")));

        assert_eq!(a, b, "Windows paths compare case-insensitively");
        assert_eq!(a, c, "a trailing separator does not change the instance");
        assert_ne!(a, other);
        assert!(a.starts_with("NoiseToggle.TrayApp.profile-"));
        assert_ne!(a, BASE_MUTEX_NAME);
    }
}
