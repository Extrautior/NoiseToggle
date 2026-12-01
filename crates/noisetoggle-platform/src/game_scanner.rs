use std::fs;
use std::path::{Path, PathBuf};

use crate::game_launchers::{GameCandidate, find_epic, find_steam};
use crate::game_registry;
use crate::game_scoring::{
    is_excluded_display_name, is_excluded_executable, is_interesting_game_path, likely_game_exe,
    safe_enumerate_files,
};
use crate::known_folders::{KnownFolder, locate};
use crate::shell_links::read_target;
use noisetoggle_config::{normalize_process_name, ordinal_ignore_case_cmp, ordinal_ignore_case_eq};

pub const COMMON_GAME_FOLDER_NAMES: &[&str] = &[
    r"SteamLibrary\steamapps\common",
    r"Steam\steamapps\common",
    "Epic Games",
    "XboxGames",
    "Games",
    "games",
    "GOG Games",
    "Riot Games",
    r"Ubisoft Game Launcher\games",
    "EA Games",
];

pub fn scan_installed_shortcuts() -> Vec<GameCandidate> {
    let drives = ready_drives();
    let mut all: Vec<GameCandidate> = Vec::new();
    all.extend(scan_shortcuts(&shortcut_roots()));
    all.extend(game_registry::scan_registry_installs());
    all.extend(find_steam(&steam_apps_folders(&drives)));
    if let Ok(program_data) = locate(KnownFolder::ProgramData) {
        all.extend(find_epic(
            &program_data.join(r"Epic\EpicGamesLauncher\Data\Manifests"),
        ));
    }
    all.extend(scan_common_game_folders(&drives));
    merge_candidates(all)
}

pub fn merge_candidates(candidates: Vec<GameCandidate>) -> Vec<GameCandidate> {
    let mut best = Vec::<GameCandidate>::new();
    for candidate in candidates
        .into_iter()
        .filter(|c| !is_excluded_executable(&c.process_name))
    {
        match best
            .iter_mut()
            .find(|current| ordinal_ignore_case_eq(&current.process_name, &candidate.process_name))
        {
            Some(current) if is_better(&candidate, current) => *current = candidate,
            Some(_) => {}
            None => best.push(candidate),
        }
    }
    best.sort_by(|a, b| ordinal_ignore_case_cmp(&a.display_name, &b.display_name));
    best
}

fn is_better(candidate: &GameCandidate, current: &GameCandidate) -> bool {
    candidate.score > current.score
        || (candidate.score == current.score && candidate.display_name < current.display_name)
}

pub fn shortcut_roots() -> Vec<PathBuf> {
    let folders = [
        KnownFolder::StartMenu,
        KnownFolder::CommonStartMenu,
        KnownFolder::Desktop,
        KnownFolder::PublicDesktop,
    ];
    folders
        .into_iter()
        .filter_map(|folder| locate(folder).ok())
        .filter(|path| path.is_dir())
        .collect()
}

pub fn scan_shortcuts(roots: &[PathBuf]) -> Vec<GameCandidate> {
    let mut candidates = Vec::new();
    for root in roots.iter().filter(|root| root.is_dir()) {
        for shortcut in safe_enumerate_files(root, "*.lnk", usize::MAX) {
            let Ok(Some(target)) = read_target(&shortcut) else {
                continue;
            };
            if !has_exe_extension(&target) || !target.is_file() {
                continue;
            }
            if !is_interesting_game_path(&target.to_string_lossy()) {
                continue;
            }
            let display_name = shortcut
                .file_stem()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            candidates.push(GameCandidate {
                display_name,
                process_name: normalize_process_name(&target.to_string_lossy()),
                path: target,
                score: 70,
            });
        }
    }
    candidates
}

pub fn scan_common_game_folders(drives: &[PathBuf]) -> Vec<GameCandidate> {
    let mut candidates = Vec::new();
    for drive in drives {
        for folder_name in COMMON_GAME_FOLDER_NAMES {
            let root = drive.join(folder_name);
            if !root.is_dir() {
                continue;
            }
            for game_dir in enumerate_directories(&root) {
                let display_name = game_dir
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if is_excluded_display_name(&display_name) {
                    continue;
                }
                if let Some(exe_path) = likely_game_exe(&game_dir, Some(&display_name)) {
                    candidates.push(GameCandidate {
                        display_name,
                        process_name: normalize_process_name(&exe_path.to_string_lossy()),
                        path: exe_path,
                        score: 60,
                    });
                }
            }
        }
    }
    candidates
}

pub fn steam_apps_folders(drives: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for drive in drives {
        add_if_directory(&mut roots, drive.join("Steam").join("steamapps"));
        add_if_directory(&mut roots, drive.join("SteamLibrary").join("steamapps"));
    }
    let parents: Vec<PathBuf> = roots
        .iter()
        .filter_map(|root| root.parent().map(Path::to_path_buf))
        .collect();
    for steam_root in parents {
        let library_folders = steam_root.join("steamapps").join("libraryfolders.vdf");
        if !library_folders.is_file() {
            continue;
        }
        let Ok(contents) = fs::read_to_string(&library_folders) else {
            continue;
        };
        for line in contents.lines() {
            let parts: Vec<&str> = line
                .split('"')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .collect();
            if parts.len() < 2 || !parts.contains(&"path") {
                continue;
            }
            let Some(value) = parts.last() else {
                continue;
            };
            let path_value = value.replace("\\\\", "\\");
            add_if_directory(&mut roots, PathBuf::from(path_value).join("steamapps"));
        }
    }
    roots
}

pub fn ready_drives() -> Vec<PathBuf> {
    (b'A'..=b'Z')
        .map(|letter| PathBuf::from(format!("{}:\\", letter as char)))
        .filter(|root| root.is_dir())
        .collect()
}

fn add_if_directory(roots: &mut Vec<PathBuf>, path: PathBuf) {
    if path.is_dir()
        && !roots
            .iter()
            .any(|existing| paths_eq_ignore_case(existing, &path))
    {
        roots.push(path);
    }
}

fn paths_eq_ignore_case(left: &Path, right: &Path) -> bool {
    left.to_string_lossy()
        .eq_ignore_ascii_case(&right.to_string_lossy())
}

fn has_exe_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

fn enumerate_directories(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .map(|entry| entry.path())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(display: &str, process: &str, score: i32) -> GameCandidate {
        GameCandidate {
            display_name: display.to_owned(),
            process_name: process.to_owned(),
            path: PathBuf::from(format!(r"C:\Games\{display}\{process}")),
            score,
        }
    }

    #[test]
    fn merge_dedups_sources_for_the_same_exe_and_keeps_the_highest_score() {
        // All sources now emit `NormalizeProcessName` output (casing preserved,
        // `.exe` present), which is what lets `merge_candidates` collapse a game
        // discovered by both a shortcut (70) and Steam (95) like upstream.
        let merged = merge_candidates(vec![
            candidate("Portal 2", "Portal2.exe", 70),
            candidate("Portal 2", "Portal2.exe", 95),
            candidate("Portal 2", "portal2.EXE", 60),
            candidate("Other", "OtherGame.exe", 90),
        ]);

        let names: Vec<&str> = merged
            .iter()
            .map(|candidate| candidate.process_name.as_str())
            .collect();
        assert_eq!(names, ["OtherGame.exe", "Portal2.exe"]);
        let portal = merged
            .iter()
            .find(|candidate| candidate.process_name == "Portal2.exe")
            .expect("pooled candidate");
        assert_eq!(portal.score, 95);
    }

    #[test]
    fn merge_drops_excluded_executables() {
        let merged = merge_candidates(vec![
            candidate("Steam", "steam.exe", 95),
            candidate("Game", "Game.exe", 60),
        ]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].process_name, "Game.exe");
    }
}
