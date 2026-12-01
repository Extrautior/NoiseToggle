//! Windows uninstall-registry game discovery.
//!
//! Port of `GameScanner.ScanRegistryInstalls` (NoiseToggle v0.1.19): both uninstall
//! roots under HKCU and HKLM, default registry view, read-only keys closed by RAII.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
    RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW,
};
use windows::core::{PCWSTR, PWSTR};

use crate::game_launchers::GameCandidate;
use crate::game_scoring::{
    is_excluded_display_name, is_excluded_executable, is_interesting_game_path, likely_game_exe,
};

/// Registry sub-key roots, in upstream order; both hives are scanned for each.
const UNINSTALL_PATHS: [&str; 2] = [
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
    r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
];

/// Upstream assigns every registry-derived candidate this score (line 206).
const REGISTRY_SCORE: i32 = 90;

/// Owned read-only key handle, closed on drop.
struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn open_subkey(parent: HKEY, path: &str) -> Option<RegKey> {
    let path = wide(path);
    let mut key = HKEY::default();
    // No KEY_WOW64_* flag: preserve upstream's default process view.
    let status = unsafe { RegOpenKeyExW(parent, PCWSTR(path.as_ptr()), None, KEY_READ, &mut key) };
    (status == ERROR_SUCCESS).then_some(RegKey(key))
}

fn subkey_names(key: HKEY) -> Vec<String> {
    let mut names = Vec::new();
    let mut index = 0u32;
    loop {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        let status = unsafe {
            RegEnumKeyExW(
                key,
                index,
                Some(PWSTR(buf.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if status == ERROR_NO_MORE_ITEMS || status != ERROR_SUCCESS {
            break;
        }
        names.push(String::from_utf16_lossy(&buf[..len as usize]));
        index += 1;
    }
    names
}

fn get_string(key: HKEY, name: &str) -> Option<String> {
    let name = wide(name);
    let (mut ty, mut len) = (REG_VALUE_TYPE(0), 0u32);
    let mut status = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut ty),
            None,
            Some(&mut len),
        )
    };
    if status != ERROR_SUCCESS || ty != REG_SZ || len == 0 {
        return None;
    }
    let mut raw = vec![0u8; len as usize];
    status = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut ty),
            Some(raw.as_mut_ptr()),
            Some(&mut len),
        )
    };
    if status != ERROR_SUCCESS || ty != REG_SZ {
        return None;
    }
    let units: Vec<u16> = raw[..len as usize]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    Some(String::from_utf16_lossy(&units[..end]))
}

/// `CleanIconPath` (lines 458-473): trim, unquote, drop a trailing `,index` suffix.
fn clean_icon_path(value: Option<&str>) -> Option<String> {
    let value = value?;
    if value.trim().is_empty() {
        return None;
    }
    let mut cleaned = value.trim().trim_matches('"').to_string();
    if let Some(comma) = cleaned.rfind(',')
        && comma > 2
    {
        cleaned = cleaned[..comma].trim().trim_matches('"').to_string();
    }
    Some(cleaned)
}

fn ends_with_exe(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".exe")
}

/// Mirrors `AppSettings.NormalizeProcessName` for a resolved executable path.
fn candidate_for(display_name: &str, exe: PathBuf) -> GameCandidate {
    let process_name = noisetoggle_config::normalize_process_name(exe.to_string_lossy().as_ref());
    GameCandidate {
        display_name: display_name.to_string(),
        process_name,
        path: exe,
        score: REGISTRY_SCORE,
    }
}

/// Value-level gates and exe selection for one uninstall sub-key (lines 182-206).
fn candidate_from_values(
    display_name: Option<&str>,
    install_location: Option<&str>,
    display_icon: Option<&str>,
) -> Option<GameCandidate> {
    let display_name = display_name?;
    if display_name.trim().is_empty() || is_excluded_display_name(display_name) {
        return None;
    }
    let install_location = install_location.filter(|v| !v.trim().is_empty());
    let display_icon = clean_icon_path(display_icon);
    if !(install_location.is_some_and(is_interesting_game_path)
        || display_icon
            .as_deref()
            .is_some_and(is_interesting_game_path))
    {
        return None;
    }
    let exe = match display_icon.as_deref() {
        Some(icon)
            if ends_with_exe(icon)
                && !is_excluded_executable(icon)
                && Path::new(icon).is_file() =>
        {
            PathBuf::from(icon)
        }
        _ => likely_game_exe(Path::new(install_location?), Some(display_name))?,
    };
    if !exe.is_file() {
        return None;
    }
    Some(candidate_for(display_name, exe))
}

/// Read-only scan of both hives' uninstall roots for game candidates.
pub fn scan_registry_installs() -> Vec<GameCandidate> {
    let mut found = Vec::new();
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for path in UNINSTALL_PATHS {
            let Some(root) = open_subkey(hive, path) else {
                continue;
            };
            for name in subkey_names(root.0) {
                let Some(sub) = open_subkey(root.0, &name) else {
                    continue;
                };
                if let Some(candidate) = candidate_from_values(
                    get_string(sub.0, "DisplayName").as_deref(),
                    get_string(sub.0, "InstallLocation").as_deref(),
                    get_string(sub.0, "DisplayIcon").as_deref(),
                ) {
                    found.push(candidate);
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_icon_path_matches_upstream_parsing() {
        assert_eq!(clean_icon_path(None), None);
        assert_eq!(clean_icon_path(Some("   ")), None);
        assert_eq!(
            clean_icon_path(Some(r#""C:\Games\A\a.exe",0"#)).as_deref(),
            Some(r"C:\Games\A\a.exe")
        );
        assert_eq!(
            clean_icon_path(Some(r#""C:\Games\A\a.exe""#)).as_deref(),
            Some(r"C:\Games\A\a.exe")
        );
        assert_eq!(
            clean_icon_path(Some("C:/G/a.exe")),
            Some("C:/G/a.exe".to_string())
        );
    }

    /// Pure fixture over raw registry values; no installed registry is read.
    #[test]
    fn registry_value_scoring_fixture() {
        assert!(candidate_from_values(None, Some(r"C:\Games\A"), None).is_none());
        assert!(candidate_from_values(Some("   "), Some(r"C:\Games\A"), None).is_none());
        let candidate = candidate_for(
            "Fixture Game",
            PathBuf::from(r"C:\Games\Fx\FixtureGame.EXE"),
        );
        assert_eq!(candidate.display_name, "Fixture Game");
        assert_eq!(candidate.process_name, "FixtureGame.EXE");
        assert_eq!(candidate.score, 90);
    }
}
