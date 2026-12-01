//! Windows startup registration for NoiseToggle.
//!
//! This module mirrors `NoiseToggle/StartupManager.cs` from NoiseToggle
//! v0.1.19. It reads and writes the per-user Run value named `NoiseToggle`
//! under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
//!
//! The upstream methods do not catch registry failures. These functions
//! return the underlying `io::Error` so the application composition layer can
//! decide how a startup-registration failure is presented.

#![cfg(windows)]

use std::env;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::PCWSTR;

const RUN_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "NoiseToggle";

/// Reads whether the per-user Run value exists and is a string.
///
/// A missing Run key or a missing `NoiseToggle` value returns `Ok(false)`.
/// Registry values of type `REG_SZ` and `REG_EXPAND_SZ` count as strings,
/// matching the upstream `key?.GetValue(ValueName) is string` check. An empty
/// string still counts as enabled. Other registry value types return
/// `Ok(false)`. All other registry failures are returned to the caller.
pub fn is_enabled() -> io::Result<bool> {
    if crate::known_folders::profile_root().is_some() {
        return Ok(false);
    }
    is_enabled_in(&mut Win32RunKey)
}

/// Enables or disables the per-user startup entry.
///
/// Enabling opens the Run key for writing, creating it when absent, and writes
/// the current executable path surrounded by double quotes as a `REG_SZ`
/// value. Disabling opens or creates the Run key and deletes the value while
/// ignoring a missing value. This matches the upstream create/open behavior,
/// including creating an empty Run key when disabling on a machine where the
/// key is absent.
pub fn set_enabled(enabled: bool) -> io::Result<()> {
    // An isolated test profile (`NOISETOGGLE_PROFILE_DIR`) must never touch the
    // user's real HKCU Run entry, whichever code path asks for it.
    if crate::known_folders::profile_root().is_some() {
        return Ok(());
    }
    set_enabled_in(&mut Win32RunKey, enabled, || {
        env::current_exe().map(|path| path.into_os_string())
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RegistryStringKind {
    String,
    ExpandString,
    Other,
}

impl RegistryStringKind {
    fn from_registry_type(value_type: u32) -> Self {
        if value_type == REG_SZ.0 {
            Self::String
        } else if value_type == REG_EXPAND_SZ.0 {
            Self::ExpandString
        } else {
            Self::Other
        }
    }

    fn is_string(self) -> bool {
        matches!(self, Self::String | Self::ExpandString)
    }
}

/// Registry operations used by the startup-registration flow.
///
/// The Windows implementation uses HKCU. Tests use an in-memory fixture that
/// implements the same contract, so open/create/delete sequencing is covered
/// without reading or writing the live registry.
trait RunKeyStore {
    type Key;

    /// Opens the Run key. `Ok(None)` means the key does not exist.
    fn open_run_key(&mut self, writable: bool) -> io::Result<Option<Self::Key>>;

    fn create_run_key(&mut self) -> io::Result<Self::Key>;

    /// Returns `None` when the value does not exist.
    fn run_value_kind(&mut self, key: &Self::Key) -> io::Result<Option<RegistryStringKind>>;

    /// Writes the value as a `REG_SZ` string exactly as supplied.
    fn set_run_string(&mut self, key: &Self::Key, value: &OsStr) -> io::Result<()>;

    /// Deletes the value, ignoring only a missing value.
    fn delete_run_value(&mut self, key: &Self::Key) -> io::Result<()>;
}

fn is_enabled_in<S: RunKeyStore>(store: &mut S) -> io::Result<bool> {
    let Some(key) = store.open_run_key(false)? else {
        return Ok(false);
    };

    Ok(store
        .run_value_kind(&key)?
        .is_some_and(RegistryStringKind::is_string))
}

fn set_enabled_in<S, F>(store: &mut S, enabled: bool, executable_path: F) -> io::Result<()>
where
    S: RunKeyStore,
    F: FnOnce() -> io::Result<OsString>,
{
    let key = match store.open_run_key(true)? {
        Some(key) => key,
        None => store.create_run_key()?,
    };

    if !enabled {
        return store.delete_run_value(&key);
    }

    let executable = executable_path()?;
    let command = quoted_command(&executable);
    store.set_run_string(&key, &command)
}

/// Builds the exact string written by upstream: a quote, the executable path,
/// and a closing quote. Inner quotes and trailing backslashes are not escaped.
fn quoted_command(executable: &OsStr) -> OsString {
    let mut units = Vec::new();
    units.push(u16::from(b'"'));
    units.extend(executable.encode_wide());
    units.push(u16::from(b'"'));
    OsString::from_wide(&units)
}

/// Encodes a registry string as UTF-16LE with the terminating NUL required by
/// `RegSetValueExW` for a `REG_SZ` value.
fn registry_string_bytes(value: &OsStr) -> Vec<u8> {
    let mut bytes = Vec::new();
    for unit in value.encode_wide() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes
}

fn wide_null(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn win32_error(status: WIN32_ERROR) -> io::Error {
    io::Error::from_raw_os_error(status.0 as i32)
}

fn delete_status_is_success(status: WIN32_ERROR) -> bool {
    status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND
}

struct OwnedKey(HKEY);

impl Drop for OwnedKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

struct Win32RunKey;

impl RunKeyStore for Win32RunKey {
    type Key = OwnedKey;

    fn open_run_key(&mut self, writable: bool) -> io::Result<Option<Self::Key>> {
        let path = wide_null(RUN_KEY_PATH);
        let access = if writable {
            KEY_READ | KEY_WRITE
        } else {
            KEY_READ
        };
        let mut key = HKEY::default();
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(path.as_ptr()),
                None,
                access,
                &mut key,
            )
        };

        if status == ERROR_SUCCESS {
            Ok(Some(OwnedKey(key)))
        } else if status == ERROR_FILE_NOT_FOUND {
            Ok(None)
        } else {
            Err(win32_error(status))
        }
    }

    fn create_run_key(&mut self) -> io::Result<Self::Key> {
        let path = wide_null(RUN_KEY_PATH);
        let mut key = HKEY::default();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(path.as_ptr()),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE,
                None,
                &mut key,
                None,
            )
        };

        if status == ERROR_SUCCESS {
            Ok(OwnedKey(key))
        } else {
            Err(win32_error(status))
        }
    }

    fn run_value_kind(&mut self, key: &Self::Key) -> io::Result<Option<RegistryStringKind>> {
        let name = wide_null(VALUE_NAME);
        let mut value_type = windows::Win32::System::Registry::REG_VALUE_TYPE::default();
        let mut data_size = 0u32;
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut value_type),
                None,
                Some(&mut data_size),
            )
        };

        if status == ERROR_SUCCESS {
            Ok(Some(RegistryStringKind::from_registry_type(value_type.0)))
        } else if status == ERROR_FILE_NOT_FOUND {
            Ok(None)
        } else {
            Err(win32_error(status))
        }
    }

    fn set_run_string(&mut self, key: &Self::Key, value: &OsStr) -> io::Result<()> {
        let name = wide_null(VALUE_NAME);
        let data = registry_string_bytes(value);
        let status =
            unsafe { RegSetValueExW(key.0, PCWSTR(name.as_ptr()), None, REG_SZ, Some(&data)) };

        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(win32_error(status))
        }
    }

    fn delete_run_value(&mut self, key: &Self::Key) -> io::Result<()> {
        let name = wide_null(VALUE_NAME);
        let status = unsafe { RegDeleteValueW(key.0, PCWSTR(name.as_ptr())) };

        if delete_status_is_success(status) {
            Ok(())
        } else {
            Err(win32_error(status))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use windows::Win32::Foundation::ERROR_ACCESS_DENIED;
    use windows::Win32::System::Registry::{REG_DWORD, REG_MULTI_SZ, REG_NONE};

    use super::*;

    #[derive(Default)]
    struct FakeRegistry {
        key_exists: bool,
        value: Option<(RegistryStringKind, OsString)>,
        open_calls: Vec<bool>,
        create_calls: usize,
        fail_open: Option<i32>,
        fail_kind: Option<i32>,
        fail_delete: Option<i32>,
    }

    impl RunKeyStore for FakeRegistry {
        type Key = ();

        fn open_run_key(&mut self, writable: bool) -> io::Result<Option<Self::Key>> {
            self.open_calls.push(writable);
            if let Some(code) = self.fail_open {
                return Err(io::Error::from_raw_os_error(code));
            }
            Ok(self.key_exists.then_some(()))
        }

        fn create_run_key(&mut self) -> io::Result<Self::Key> {
            self.create_calls += 1;
            self.key_exists = true;
            Ok(())
        }

        fn run_value_kind(&mut self, _key: &Self::Key) -> io::Result<Option<RegistryStringKind>> {
            if let Some(code) = self.fail_kind {
                return Err(io::Error::from_raw_os_error(code));
            }
            Ok(self.value.as_ref().map(|(kind, _)| *kind))
        }

        fn set_run_string(&mut self, _key: &Self::Key, value: &OsStr) -> io::Result<()> {
            self.value = Some((RegistryStringKind::String, value.to_os_string()));
            Ok(())
        }

        fn delete_run_value(&mut self, _key: &Self::Key) -> io::Result<()> {
            if let Some(code) = self.fail_delete {
                return Err(io::Error::from_raw_os_error(code));
            }
            self.value = None;
            Ok(())
        }
    }

    fn registry_with_value(kind: RegistryStringKind) -> FakeRegistry {
        FakeRegistry {
            key_exists: true,
            value: Some((kind, OsString::from(r#""C:\Apps\NoiseToggle.exe""#))),
            ..FakeRegistry::default()
        }
    }

    #[test]
    fn key_and_value_names_match_the_upstream_constants() {
        assert_eq!(
            RUN_KEY_PATH,
            r"Software\Microsoft\Windows\CurrentVersion\Run"
        );
        assert_eq!(VALUE_NAME, "NoiseToggle");
    }

    #[test]
    fn quoted_command_adds_only_the_outer_quotes() {
        assert_eq!(
            quoted_command(OsStr::new(r"C:\Apps\Noise Toggle.exe")),
            OsString::from(r#""C:\Apps\Noise Toggle.exe""#)
        );
        assert_eq!(
            quoted_command(OsStr::new("C:\\Apps\\quote\"inside.exe")),
            OsString::from("\"C:\\Apps\\quote\"inside.exe\"")
        );
        assert_eq!(
            quoted_command(OsStr::new("C:\\Apps\\")),
            OsString::from("\"C:\\Apps\\\"")
        );
        assert_eq!(quoted_command(OsStr::new("")), OsString::from("\"\""));
    }

    #[test]
    fn registry_strings_are_utf16le_with_a_terminating_nul() {
        let bytes = registry_string_bytes(OsStr::new("A\u{1F600}"));
        assert_eq!(bytes, vec![0x41, 0x00, 0x3D, 0xD8, 0x00, 0xDE, 0x00, 0x00]);
    }

    #[test]
    fn only_reg_sz_and_reg_expand_sz_count_as_strings() {
        assert!(RegistryStringKind::from_registry_type(REG_SZ.0).is_string());
        assert!(RegistryStringKind::from_registry_type(REG_EXPAND_SZ.0).is_string());
        assert!(!RegistryStringKind::from_registry_type(REG_MULTI_SZ.0).is_string());
        assert!(!RegistryStringKind::from_registry_type(REG_DWORD.0).is_string());
        assert!(!RegistryStringKind::from_registry_type(REG_NONE.0).is_string());
    }

    #[test]
    fn delete_ignores_only_a_missing_value() {
        assert!(delete_status_is_success(ERROR_SUCCESS));
        assert!(delete_status_is_success(ERROR_FILE_NOT_FOUND));
        assert!(!delete_status_is_success(ERROR_ACCESS_DENIED));
    }

    #[test]
    fn is_enabled_is_false_when_the_run_key_is_missing() {
        let mut registry = FakeRegistry::default();

        assert!(!is_enabled_in(&mut registry).unwrap());
        assert_eq!(registry.open_calls, vec![false]);
        assert_eq!(registry.create_calls, 0);
    }

    #[test]
    fn is_enabled_is_false_when_the_value_is_missing() {
        let mut registry = FakeRegistry {
            key_exists: true,
            ..FakeRegistry::default()
        };

        assert!(!is_enabled_in(&mut registry).unwrap());
        assert_eq!(registry.open_calls, vec![false]);
    }

    #[test]
    fn is_enabled_accepts_string_and_expand_string_values() {
        for kind in [RegistryStringKind::String, RegistryStringKind::ExpandString] {
            let mut registry = registry_with_value(kind);
            assert!(is_enabled_in(&mut registry).unwrap());
            assert_eq!(registry.open_calls, vec![false]);
        }
    }

    #[test]
    fn is_enabled_rejects_non_string_values() {
        let mut registry = registry_with_value(RegistryStringKind::Other);
        assert!(!is_enabled_in(&mut registry).unwrap());
    }

    #[test]
    fn is_enabled_accepts_an_empty_string_value() {
        let mut registry = FakeRegistry {
            key_exists: true,
            value: Some((RegistryStringKind::String, OsString::new())),
            ..FakeRegistry::default()
        };

        assert!(is_enabled_in(&mut registry).unwrap());
    }

    #[test]
    fn enable_creates_a_missing_key_and_writes_a_quoted_path() {
        let mut registry = FakeRegistry::default();

        set_enabled_in(&mut registry, true, || {
            Ok(OsString::from(
                r"C:\Program Files\NoiseToggle\NoiseToggle.exe",
            ))
        })
        .unwrap();

        assert_eq!(registry.open_calls, vec![true]);
        assert_eq!(registry.create_calls, 1);
        assert_eq!(
            registry.value,
            Some((
                RegistryStringKind::String,
                OsString::from(r#""C:\Program Files\NoiseToggle\NoiseToggle.exe""#),
            ))
        );
    }

    #[test]
    fn enable_reuses_an_existing_key_without_creating_it() {
        let mut registry = FakeRegistry {
            key_exists: true,
            ..FakeRegistry::default()
        };

        set_enabled_in(&mut registry, true, || {
            Ok(OsString::from(r"C:\Apps\NoiseToggle.exe"))
        })
        .unwrap();

        assert_eq!(registry.open_calls, vec![true]);
        assert_eq!(registry.create_calls, 0);
        assert_eq!(
            registry.value,
            Some((
                RegistryStringKind::String,
                OsString::from(r#""C:\Apps\NoiseToggle.exe""#),
            ))
        );
    }

    #[test]
    fn disable_removes_an_existing_value_without_creating_the_key() {
        let mut registry = registry_with_value(RegistryStringKind::String);

        set_enabled_in(&mut registry, false, || {
            panic!("the executable path is not read when disabling")
        })
        .unwrap();

        assert_eq!(registry.open_calls, vec![true]);
        assert_eq!(registry.create_calls, 0);
        assert!(registry.value.is_none());
    }

    #[test]
    fn disable_creates_a_missing_key_and_leaves_it_empty() {
        let mut registry = FakeRegistry::default();

        set_enabled_in(&mut registry, false, || {
            panic!("the executable path is not read when disabling")
        })
        .unwrap();

        assert_eq!(registry.open_calls, vec![true]);
        assert_eq!(registry.create_calls, 1);
        assert!(registry.key_exists);
        assert!(registry.value.is_none());
    }

    #[test]
    fn open_errors_are_returned_without_creating_the_key() {
        let mut registry = FakeRegistry {
            fail_open: Some(5),
            ..FakeRegistry::default()
        };

        let error = set_enabled_in(&mut registry, true, || {
            Ok(OsString::from(r"C:\Apps\NoiseToggle.exe"))
        })
        .unwrap_err();

        assert_eq!(error.raw_os_error(), Some(5));
        assert_eq!(registry.create_calls, 0);
    }

    #[test]
    fn executable_path_errors_happen_after_the_key_is_acquired() {
        let mut registry = FakeRegistry::default();

        let error = set_enabled_in(&mut registry, true, || Err(io::Error::from_raw_os_error(3)))
            .unwrap_err();

        assert_eq!(error.raw_os_error(), Some(3));
        assert_eq!(registry.create_calls, 1);
        assert!(registry.value.is_none());
    }

    #[test]
    fn value_query_errors_are_returned() {
        let mut registry = FakeRegistry {
            key_exists: true,
            fail_kind: Some(1011),
            ..FakeRegistry::default()
        };

        let error = is_enabled_in(&mut registry).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(1011));
    }

    #[test]
    fn delete_errors_other_than_a_missing_value_are_returned() {
        let mut registry = FakeRegistry {
            key_exists: true,
            value: Some((
                RegistryStringKind::String,
                OsString::from(r#""C:\Apps\NoiseToggle.exe""#),
            )),
            fail_delete: Some(5),
            ..FakeRegistry::default()
        };

        let error = set_enabled_in(&mut registry, false, || {
            panic!("the executable path is not read when disabling")
        })
        .unwrap_err();

        assert_eq!(error.raw_os_error(), Some(5));
    }
}
