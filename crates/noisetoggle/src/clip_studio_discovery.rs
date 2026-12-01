//! NoiseToggle Clip Studio discovery.
//!
//! The tray action, the launcher hotkeys and (indirectly) the combined
//! installer all have to find the same standalone Clip Studio installation.
//! The contract order is:
//!
//! 1. `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\NoiseToggleClipStudio`
//!    `InstallLocation` and `NoiseToggleClipStudio.exe` inside it (version from
//!    `DisplayVersion`).
//! 2. `HKCU\Software\Microsoft\Windows\CurrentVersion\App Paths\NoiseToggleClipStudio.exe`
//!    default value.
//! 3. The legacy combined-installer layout: `NoiseToggleClipStudio.exe` beside
//!    `NoiseToggle.exe` (version unknown; treat as legacy).
//!
//! Discovery is read-only and never installs or downloads anything. The
//! registry root is injectable so tests can exercise the order without reading
//! the live registry hive.

#![cfg(windows)]

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
    RegOpenKeyExW, RegQueryValueExW,
};
use windows::core::PCWSTR;

/// Uninstall key written by the standalone Clip Studio installer.
pub const UNINSTALL_SUBKEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\NoiseToggleClipStudio";
/// App Paths key registered by the standalone Clip Studio installer.
pub const APP_PATH_SUBKEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\App Paths\NoiseToggleClipStudio.exe";
/// Executable name shared by the standalone and legacy layouts.
pub const EXECUTABLE_NAME: &str = "NoiseToggleClipStudio.exe";
/// Stable public release page used when Clip Studio is not installed.
pub const RELEASES_URL: &str = "https://github.com/Extrautior/ClipStudio/releases/latest";

/// A discovered Clip Studio executable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipStudioInstall {
    pub executable: PathBuf,
    /// `DisplayVersion` from the uninstall key; `None` for the legacy bundled layout.
    pub version: Option<String>,
}

impl ClipStudioInstall {
    /// The legacy combined-installer layout has no registered version.
    pub fn is_legacy(&self) -> bool {
        self.version.is_none()
    }
}

/// Read-only registry surface used by discovery.
///
/// Implemented by [`WindowsClipStudioRegistry`] for the real HKCU hive and by
/// test fixtures; the trait keeps the discovery order testable.
pub trait ClipStudioRegistry {
    fn install_location(&self) -> Option<PathBuf>;
    fn display_version(&self) -> Option<String>;
    fn app_path(&self) -> Option<PathBuf>;
}

/// Real registry reader. `root` defaults to `HKEY_CURRENT_USER`; tests may pass
/// another root when one is available, but normally inject a fixture instead.
pub struct WindowsClipStudioRegistry {
    root: HKEY,
}

impl Default for WindowsClipStudioRegistry {
    fn default() -> Self {
        Self {
            root: HKEY_CURRENT_USER,
        }
    }
}

impl WindowsClipStudioRegistry {
    pub fn current_user() -> Self {
        Self::default()
    }

    /// Injection point for an alternate root handle (tests / future hives).
    pub fn with_root(root: HKEY) -> Self {
        Self { root }
    }
}

impl ClipStudioRegistry for WindowsClipStudioRegistry {
    fn install_location(&self) -> Option<PathBuf> {
        read_registry_string(self.root, UNINSTALL_SUBKEY, Some("InstallLocation"))
            .map(PathBuf::from)
    }

    fn display_version(&self) -> Option<String> {
        read_registry_string(self.root, UNINSTALL_SUBKEY, Some("DisplayVersion"))
    }

    fn app_path(&self) -> Option<PathBuf> {
        read_registry_string(self.root, APP_PATH_SUBKEY, None).map(PathBuf::from)
    }
}

struct OwnedKey(HKEY);

impl Drop for OwnedKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn open_subkey(root: HKEY, path: &str) -> Option<OwnedKey> {
    let path = wide(path);
    let mut key = HKEY::default();
    let status = unsafe { RegOpenKeyExW(root, PCWSTR(path.as_ptr()), None, KEY_READ, &mut key) };
    (status == ERROR_SUCCESS).then_some(OwnedKey(key))
}

/// Reads one string value (`None` name = the key's default value).
fn read_registry_string(root: HKEY, subkey: &str, name: Option<&str>) -> Option<String> {
    let key = open_subkey(root, subkey)?;
    let name = name.map(wide);
    let name_pointer = match &name {
        Some(value) => PCWSTR(value.as_ptr()),
        None => PCWSTR::null(),
    };

    let mut value_type = REG_VALUE_TYPE::default();
    let mut byte_length = 0u32;
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            name_pointer,
            None,
            Some(&mut value_type),
            None,
            Some(&mut byte_length),
        )
    };
    if status != ERROR_SUCCESS
        || (value_type != REG_SZ && value_type != REG_EXPAND_SZ)
        || byte_length == 0
    {
        return None;
    }

    let mut raw = vec![0u8; byte_length as usize];
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            name_pointer,
            None,
            Some(&mut value_type),
            Some(raw.as_mut_ptr()),
            Some(&mut byte_length),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }

    let units: Vec<u16> = raw[..byte_length as usize]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
        .collect();
    let end = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    let value = String::from_utf16_lossy(&units[..end]);
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// Applies the contract discovery order.
///
/// `current_exe` is the running NoiseToggle executable; it is only used for the
/// legacy side-by-side layout.
pub fn discover(
    registry: &dyn ClipStudioRegistry,
    current_exe: Option<&Path>,
) -> Option<ClipStudioInstall> {
    // 1. Uninstall key InstallLocation + executable exists.
    if let Some(location) = registry.install_location() {
        let executable = location.join(EXECUTABLE_NAME);
        if executable.is_file() {
            return Some(ClipStudioInstall {
                executable,
                version: registry.display_version(),
            });
        }
    }

    // 2. App Paths default value exists.
    if let Some(executable) = registry.app_path() {
        return Some(ClipStudioInstall {
            executable,
            version: registry.display_version(),
        });
    }

    // 3. Legacy bundled layout beside NoiseToggle.exe.
    if let Some(current) = current_exe {
        let executable = current.with_file_name(EXECUTABLE_NAME);
        if executable.is_file() {
            return Some(ClipStudioInstall {
                executable,
                version: None,
            });
        }
    }

    None
}

/// Discovery against the real HKCU hive and the running executable.
pub fn discover_installed() -> Option<ClipStudioInstall> {
    let current = std::env::current_exe().ok();
    discover(
        &WindowsClipStudioRegistry::current_user(),
        current.as_deref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQUENCE: AtomicU64 = AtomicU64::new(0);

    struct Fixture {
        dir: PathBuf,
    }

    impl Fixture {
        fn new(label: &str) -> Self {
            let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "noisetoggle-w4a-discovery-{}-{sequence}-{label}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("create discovery fixture");
            Self { dir }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.join(name)
        }

        fn executable(&self, name: &str) -> PathBuf {
            let path = self.path(name);
            std::fs::write(&path, b"fixture").expect("write fixture executable");
            path
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[derive(Default)]
    struct FakeRegistry {
        install_location: Option<PathBuf>,
        version: Option<String>,
        app_path: Option<PathBuf>,
    }

    impl ClipStudioRegistry for FakeRegistry {
        fn install_location(&self) -> Option<PathBuf> {
            self.install_location.clone()
        }

        fn display_version(&self) -> Option<String> {
            self.version.clone()
        }

        fn app_path(&self) -> Option<PathBuf> {
            self.app_path.clone()
        }
    }

    #[test]
    fn subkey_names_match_the_installer_contract() {
        assert_eq!(
            UNINSTALL_SUBKEY,
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\NoiseToggleClipStudio"
        );
        assert_eq!(
            APP_PATH_SUBKEY,
            r"Software\Microsoft\Windows\CurrentVersion\App Paths\NoiseToggleClipStudio.exe"
        );
        assert_eq!(EXECUTABLE_NAME, "NoiseToggleClipStudio.exe");
        assert_eq!(
            RELEASES_URL,
            "https://github.com/Extrautior/ClipStudio/releases/latest"
        );
    }

    #[test]
    fn install_location_wins_when_the_executable_exists() {
        let fixture = Fixture::new("install");
        let install_dir = fixture.dir.join("NoiseToggle Clip Studio");
        std::fs::create_dir_all(&install_dir).unwrap();
        let executable = install_dir.join(EXECUTABLE_NAME);
        std::fs::write(&executable, b"fixture").unwrap();
        let app_path = fixture.executable("AppPaths.exe");
        let legacy_dir = Fixture::new("legacy-beside");
        let legacy = legacy_dir.executable(EXECUTABLE_NAME);

        let registry = FakeRegistry {
            install_location: Some(install_dir),
            version: Some("1.2.3".to_owned()),
            app_path: Some(app_path),
        };
        let found = discover(&registry, Some(&legacy_dir.dir.join("NoiseToggle.exe"))).unwrap();
        assert_eq!(found.executable, executable);
        assert_eq!(found.version.as_deref(), Some("1.2.3"));
        assert!(legacy.is_file());
    }

    #[test]
    fn install_location_without_the_executable_falls_back_to_app_paths() {
        let fixture = Fixture::new("install-missing");
        let app_path = fixture.executable("NoiseToggleClipStudio.exe");
        let registry = FakeRegistry {
            install_location: Some(fixture.path("missing-install")),
            version: Some("9.9.9".to_owned()),
            app_path: Some(app_path.clone()),
        };
        let found = discover(&registry, None).unwrap();
        assert_eq!(found.executable, app_path);
        assert_eq!(found.version.as_deref(), Some("9.9.9"));
    }

    #[test]
    fn app_paths_wins_over_the_legacy_layout() {
        let fixture = Fixture::new("app-path");
        let app_path = fixture.executable("NoiseToggleClipStudio.exe");
        let legacy_dir = Fixture::new("legacy");
        legacy_dir.executable(EXECUTABLE_NAME);
        let registry = FakeRegistry {
            install_location: None,
            version: None,
            app_path: Some(app_path.clone()),
        };
        let found = discover(&registry, Some(&legacy_dir.dir.join("NoiseToggle.exe"))).unwrap();
        assert_eq!(found.executable, app_path);
    }

    #[test]
    fn legacy_layout_is_the_last_resort_and_has_no_version() {
        let fixture = Fixture::new("legacy-only");
        fixture.executable(EXECUTABLE_NAME);
        let registry = FakeRegistry::default();
        let found = discover(&registry, Some(&fixture.dir.join("NoiseToggle.exe"))).unwrap();
        assert_eq!(found.executable, fixture.path(EXECUTABLE_NAME));
        assert_eq!(found.version, None);
        assert!(found.is_legacy());
    }

    #[test]
    fn nothing_installed_returns_none() {
        let fixture = Fixture::new("none");
        let registry = FakeRegistry::default();
        assert_eq!(
            discover(&registry, Some(&fixture.dir.join("NoiseToggle.exe"))),
            None
        );
    }
}
