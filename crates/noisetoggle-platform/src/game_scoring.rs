use std::{
    collections::VecDeque,
    fs,
    path::{Path, PathBuf},
};

#[allow(dead_code)]
const COMMON_GAME_FOLDER_NAMES: [&str; 10] = [
    "SteamLibrary\\steamapps\\common",
    "Steam\\steamapps\\common",
    "Epic Games",
    "XboxGames",
    "Games",
    "games",
    "GOG Games",
    "Riot Games",
    "Ubisoft Game Launcher\\games",
    "EA Games",
];

const INTERESTING_PATH_PARTS: [&str; 12] = [
    "\\steam\\",
    "\\steamapps\\",
    "\\epic games\\",
    "\\games\\",
    "\\gog games\\",
    "\\ea games\\",
    "\\ubisoft\\",
    "\\gog galaxy\\",
    "\\xboxgames\\",
    "\\riot games\\",
    "\\battlenet\\",
    "\\battle.net\\",
];

const EXCLUDED_EXE_NAME_PARTS: [&str; 31] = [
    "steam",
    "epicgameslauncher",
    "epicwebhelper",
    "eadesktop",
    "ealauncher",
    "origin",
    "ubisoftconnect",
    "upc",
    "gog galaxy",
    "galaxyclient",
    "bsglauncher",
    "battle.net",
    "blizzard",
    "launcher",
    "installer",
    "setup",
    "unins",
    "uninstall",
    "crash",
    "report",
    "redist",
    "vcredist",
    "dotnet",
    "unitycrashhandler",
    "easyanticheat",
    "eac",
    "battleye",
    "beservice",
    "anticheat",
    "helper",
    "bootstrapper",
];

const EXCLUDED_DISPLAY_NAME_PARTS: [&str; 22] = [
    "launcher",
    "redistributable",
    "prerequisite",
    "online services",
    "sdk",
    "driver",
    "runtime",
    "framework",
    "update",
    "updater",
    "service",
    "tool",
    "editor",
    "server",
    "benchmark",
    "microsoft visual c++",
    "microsoft .net",
    "nvidia",
    "steamworks",
    "epic online services",
    "easy anti-cheat",
    "battleye",
];

fn normalize_comparable_name(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .trim()
        .to_string()
}

fn score_name(value: &str, normalized_display: &str) -> i32 {
    let normalized = normalize_comparable_name(value);
    if normalized.is_empty() || normalized_display.is_empty() {
        return 0;
    }
    if normalized.eq_ignore_ascii_case(normalized_display) {
        return 60;
    }
    if normalized.contains(normalized_display) || normalized_display.contains(&normalized) {
        return 35;
    }
    normalized
        .split(' ')
        .filter(|part| !part.is_empty())
        .filter(|part| normalized_display.contains(part))
        .count() as i32
        * 8
}

fn try_get_file_length(path: &Path) -> u64 {
    fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn matches_pattern(name: &str, pattern: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if let Some(ext) = pattern.strip_prefix("*.") {
        return Path::new(name)
            .extension()
            .map(|e| e.to_string_lossy().eq_ignore_ascii_case(ext))
            .unwrap_or(false);
    }
    name.eq_ignore_ascii_case(pattern)
}

pub fn safe_enumerate_files(root: &Path, pattern: &str, max_depth: usize) -> Vec<PathBuf> {
    let mut results = Vec::new();
    let mut queue = VecDeque::new();
    queue.push_back((root.to_path_buf(), 0usize));

    while let Some((path, depth)) = queue.pop_front() {
        let entries = match fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        let mut directories = Vec::new();
        for entry in entries.flatten() {
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(_) => continue,
            };
            if meta.is_file() {
                if matches_pattern(&entry.file_name().to_string_lossy(), pattern) {
                    results.push(entry.path());
                }
            } else if meta.is_dir() {
                directories.push(entry.path());
            }
        }
        if depth >= max_depth {
            continue;
        }
        for directory in directories {
            queue.push_back((directory, depth + 1));
        }
    }
    results
}

pub fn is_excluded_executable(process_name: &str) -> bool {
    let file_name = process_name
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(process_name);
    let name = Path::new(file_name)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    EXCLUDED_EXE_NAME_PARTS
        .iter()
        .any(|part| name.contains(part))
}

pub fn is_excluded_display_name(display_name: &str) -> bool {
    let name = display_name.to_lowercase();
    EXCLUDED_DISPLAY_NAME_PARTS
        .iter()
        .any(|part| name.contains(part))
}

pub fn is_interesting_game_path(path: &str) -> bool {
    if path.trim().is_empty() {
        return false;
    }
    let lower = path.to_lowercase();
    INTERESTING_PATH_PARTS
        .iter()
        .any(|part| lower.contains(part))
}

pub fn likely_game_exe(root: &Path, display_name: Option<&str>) -> Option<PathBuf> {
    if root.as_os_str().is_empty() || !root.is_dir() {
        return None;
    }
    let root_text = root.to_string_lossy();
    let fallback = if root_text.ends_with('\\') || root_text.ends_with('/') {
        String::new()
    } else {
        root.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let normalized_display = normalize_comparable_name(display_name.unwrap_or(&fallback));

    let mut candidates: Vec<(PathBuf, i32)> = safe_enumerate_files(root, "*.exe", 4)
        .into_iter()
        .filter_map(|path| {
            let file_name = path.file_name()?.to_string_lossy().into_owned();
            if is_excluded_executable(&file_name) {
                return None;
            }
            let name = Path::new(&file_name)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let directory_name = path
                .parent()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let length = try_get_file_length(&path);
            if length <= 128 * 1024 {
                return None;
            }
            let lower_path = path.to_string_lossy().to_lowercase();
            let mut score = score_name(&name, &normalized_display)
                + score_name(&directory_name, &normalized_display) / 2;
            if lower_path.contains("\\binaries\\win64\\") {
                score += 12;
            }
            if lower_path.contains("\\win64\\") {
                score += 6;
            }
            if length > 5 * 1024 * 1024 {
                score += 8;
            }
            if lower_path.contains("\\engine\\") {
                score -= 20;
            }
            Some((path, score))
        })
        .collect();

    candidates.sort_by_key(|(_, score)| std::cmp::Reverse(*score));
    candidates.into_iter().next().map(|(path, _)| path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_selection_rules() {
        assert_eq!(score_name("Portal 2", "portal 2"), 60);
        assert_eq!(score_name("Portal 2 Launcher", "portal 2"), 35);
        assert_eq!(score_name("Portal Two", "portal 3"), 8);
        assert!(is_excluded_executable("steam.exe"));
        assert!(is_excluded_executable(
            "C:\\Games\\EasyAntiCheat\\EasyAntiCheat.exe"
        ));
        assert!(!is_excluded_executable("game.exe"));
        assert!(is_excluded_display_name("Epic Online Services"));
        assert!(!is_excluded_display_name("Portal 2"));
        assert!(is_interesting_game_path(
            r"D:\SteamLibrary\steamapps\common\X"
        ));
        assert!(!is_interesting_game_path("C:\\Program Files\\App"));
    }
}
