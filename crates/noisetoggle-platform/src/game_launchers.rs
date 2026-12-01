use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::game_scoring::likely_game_exe;

const INSTALLED_SCORE: i32 = 95;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameCandidate {
    pub display_name: String,
    pub process_name: String,
    pub path: PathBuf,
    pub score: i32,
}

impl std::fmt::Display for GameCandidate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.display_name, self.process_name)
    }
}

/// Mirrors `AppSettings.NormalizeProcessName(exePath)` exactly: the file name
/// keeps its original casing and gains a `.exe` suffix when one is absent.
/// (The earlier lowercase, extension-less stem did not match the upstream
/// `GameScanner`, which made Steam/Epic candidates fail to merge with the
/// shortcut and common-folder candidates for the same executable.)
fn normalize_process_name(path: &Path) -> String {
    noisetoggle_config::normalize_process_name(path.to_string_lossy().as_ref())
}

fn find_ci(hay: &str, needle: &str) -> Option<usize> {
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    (0..=h.len() - n.len()).find(|&i| {
        h[i..i + n.len()]
            .iter()
            .zip(n)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
    })
}

fn extract_json_string(json: &str, property_name: &str) -> Option<String> {
    let needle = format!("\"{}\"", property_name);
    let index = find_ci(json, &needle)?;
    let colon = index + json[index..].find(':')?;
    let first = colon + 1 + json[colon + 1..].find('"')?;
    let second = first + 1 + json[first + 1..].find('"')?;
    Some(json[first + 1..second].replace("\\\\", "\\"))
}

fn steamapps_of(root: &Path) -> PathBuf {
    match root.file_name() {
        Some(name) if name.eq_ignore_ascii_case("steamapps") => root.to_path_buf(),
        _ => root.join("steamapps"),
    }
}

fn library_path_from_line(line: &str) -> Option<PathBuf> {
    let parts: Vec<&str> = line
        .split('"')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() < 2 || !parts.contains(&"path") {
        return None;
    }
    Some(PathBuf::from(parts[parts.len() - 1].replace("\\\\", "\\")))
}

fn add_dir(seen: &mut HashSet<String>, dirs: &mut Vec<PathBuf>, dir: &Path) {
    if !dir.is_dir() {
        return;
    }
    if seen.insert(dir.to_string_lossy().to_lowercase()) {
        dirs.push(dir.to_path_buf());
    }
}

pub fn find_steam(steam_roots: &[PathBuf]) -> Vec<GameCandidate> {
    let mut seen = HashSet::new();
    let mut steamapps_dirs: Vec<PathBuf> = Vec::new();
    for root in steam_roots {
        let steamapps = steamapps_of(root);
        add_dir(&mut seen, &mut steamapps_dirs, &steamapps);
        if let Ok(text) = fs::read_to_string(steamapps.join("libraryfolders.vdf")) {
            for line in text.lines() {
                if let Some(path) = library_path_from_line(line) {
                    add_dir(&mut seen, &mut steamapps_dirs, &path.join("steamapps"));
                }
            }
        }
    }

    let mut found = Vec::new();
    for steamapps in &steamapps_dirs {
        let entries = match fs::read_dir(steamapps.join("common")) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let game_dir = entry.path();
            if !game_dir.is_dir() {
                continue;
            }
            let display_name = match game_dir.file_name() {
                Some(name) => name.to_string_lossy().into_owned(),
                None => continue,
            };
            if let Some(exe) = likely_game_exe(&game_dir, Some(&display_name)) {
                if exe.as_os_str().is_empty() {
                    continue;
                }
                found.push(GameCandidate {
                    process_name: normalize_process_name(&exe),
                    display_name,
                    path: exe,
                    score: INSTALLED_SCORE,
                });
            }
        }
    }
    found
}

pub fn find_epic(epic_manifest_dir: &Path) -> Vec<GameCandidate> {
    let entries = match fs::read_dir(epic_manifest_dir) {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let manifest = entry.path();
        let is_item = manifest
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("item"))
            .unwrap_or(false);
        if !manifest.is_file() || !is_item {
            continue;
        }
        let text = match fs::read_to_string(&manifest) {
            Ok(text) => text,
            Err(_) => continue,
        };
        let display_name = match extract_json_string(&text, "DisplayName")
            .or_else(|| extract_json_string(&text, "AppName"))
        {
            Some(name) if !name.trim().is_empty() => name,
            _ => continue,
        };
        let install_location = match extract_json_string(&text, "InstallLocation") {
            Some(location) => location,
            None => continue,
        };
        if let Some(exe) = likely_game_exe(Path::new(&install_location), Some(&display_name)) {
            if exe.as_os_str().is_empty() {
                continue;
            }
            found.push(GameCandidate {
                process_name: normalize_process_name(&exe),
                display_name,
                path: exe,
                score: INSTALLED_SCORE,
            });
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_case_insensitively_and_unescapes() {
        let json = r#"{"displayname":"C:\\Games\\Foo","AppName":"fallback"}"#;
        assert_eq!(
            extract_json_string(json, "DisplayName").as_deref(),
            Some(r"C:\Games\Foo")
        );
        assert_eq!(
            extract_json_string(json, "AppName").as_deref(),
            Some("fallback")
        );
        assert_eq!(extract_json_string(json, "InstallLocation"), None);
    }

    #[test]
    fn parses_library_folder_path_lines() {
        let line = "\"path\"\t\t\"D:\\\\SteamLibrary\"";
        assert_eq!(
            library_path_from_line(line),
            Some(PathBuf::from(r"D:\SteamLibrary"))
        );
        assert_eq!(library_path_from_line("\"1\""), None);
        assert_eq!(library_path_from_line("\"time\"\t\t\"1710000000\""), None);
    }

    #[test]
    fn candidate_process_names_match_upstream_normalization() {
        // `GameScanner` uses `AppSettings.NormalizeProcessName(exePath)` for every
        // source, so Steam/Epic candidates must keep their casing and carry `.exe`.
        assert_eq!(
            normalize_process_name(Path::new(
                r"D:\SteamLibrary\steamapps\common\Portal 2\portal2.exe"
            )),
            "portal2.exe"
        );
        assert_eq!(
            normalize_process_name(Path::new(r"E:\Games\Fixture\FixtureGame.EXE")),
            "FixtureGame.EXE"
        );
        assert_eq!(
            normalize_process_name(Path::new(r"E:\Games\NoExtension\NoExtension")),
            "NoExtension.exe"
        );
    }
}
