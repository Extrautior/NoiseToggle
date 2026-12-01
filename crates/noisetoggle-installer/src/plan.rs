//! Pure planning for install decisions, Clip Studio discovery, component
//! defaults and legacy-layout migration. Keeping these functions free of Win32
//! calls makes every branch unit-testable.

use std::path::{Path, PathBuf};

use crate::bundle::{CLIP_STUDIO_EXE, Version};

pub const CLIP_STUDIO_DISPLAY_NAME: &str = "NoiseToggle Clip Studio";
pub const CLIP_STUDIO_SHORTCUT: &str = "NoiseToggle Clip Studio.lnk";
pub const FFMPEG_SHA256: &str = "ad8f211bc894755e0061c55ab280ae00e8d3d4f15a8cc4372b24cfa247b5942e";
pub const FFPROBE_SHA256: &str = "9df3b0b5275e830961df6d94e1f7a71121a7abd5ff708e9fec8a0b6084a55015";
pub const MPV_SHA256: &str = "3ea89fe7a4284b25dff3c72e1bde83e27324c90cfc4a074fe679293d19ee7c85";
pub const MEDIA_RUNTIME: [(&str, &str); 3] = [
    ("ffmpeg.exe", FFMPEG_SHA256),
    ("ffprobe.exe", FFPROBE_SHA256),
    ("mpv.exe", MPV_SHA256),
];
pub const MEDIA_AUXILIARY: [&str; 3] = [
    "THIRD_PARTY_NOTICES.md",
    "media-manifest.json",
    "PACKAGE-MANIFEST.txt",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    Proceed,
    NoOp,
    Downgrade,
}

pub fn decide(installed: Option<Version>, package: Version, update: bool) -> Decision {
    let Some(installed) = installed else {
        return Decision::Proceed;
    };
    if installed > package {
        Decision::Downgrade
    } else if installed == package && update {
        Decision::NoOp
    } else {
        Decision::Proceed
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiscoverySource {
    UninstallKey,
    AppPaths,
    LegacyBundled,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClipStudioInstall {
    pub version: Version,
    pub exe: PathBuf,
    pub source: DiscoverySource,
}

pub struct DiscoveryInputs<'a> {
    pub uninstall_install_location: Option<&'a str>,
    pub uninstall_version: Option<&'a str>,
    pub app_paths_default: Option<&'a str>,
    pub legacy_exe: &'a Path,
    pub exists: &'a dyn Fn(&Path) -> bool,
}

/// Contract discovery order:
/// 1. `Uninstall\NoiseToggleClipStudio` → `InstallLocation` + exe exists;
/// 2. `App Paths\NoiseToggleClipStudio.exe` default value;
/// 3. legacy `NoiseToggleClipStudio.exe` beside `NoiseToggle.exe`.
pub fn discover(inputs: DiscoveryInputs<'_>) -> Option<ClipStudioInstall> {
    let known_version = inputs
        .uninstall_version
        .and_then(Version::parse)
        .unwrap_or(Version::new(0, 0, 0));

    if let Some(location) = inputs.uninstall_install_location {
        let exe = Path::new(location).join(CLIP_STUDIO_EXE);
        if (inputs.exists)(&exe) {
            return Some(ClipStudioInstall {
                version: known_version,
                exe,
                source: DiscoverySource::UninstallKey,
            });
        }
    }
    if let Some(exe) = inputs.app_paths_default {
        let exe = PathBuf::from(exe);
        if (inputs.exists)(&exe) {
            return Some(ClipStudioInstall {
                version: known_version,
                exe,
                source: DiscoverySource::AppPaths,
            });
        }
    }
    if (inputs.exists)(inputs.legacy_exe) {
        return Some(ClipStudioInstall {
            version: Version::new(0, 0, 0),
            exe: inputs.legacy_exe.to_path_buf(),
            source: DiscoverySource::LegacyBundled,
        });
    }
    None
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComponentOffer {
    /// Update package: no embedded Clip Studio at all.
    NotBundled,
    /// Show the checkbox; default from the previous choice (fresh = checked).
    Install { default_checked: bool },
    /// A new-enough Clip Studio is already installed: informational text only.
    AlreadyInstalled { version: Version },
}

pub fn component_offer(
    bundled: Option<Version>,
    installed: Option<Version>,
    previous_declined: Option<bool>,
) -> ComponentOffer {
    let Some(bundled) = bundled else {
        return ComponentOffer::NotBundled;
    };
    if let Some(installed) = installed
        && installed >= bundled
    {
        return ComponentOffer::AlreadyInstalled { version: installed };
    }
    ComponentOffer::Install {
        default_checked: previous_declined != Some(true),
    }
}

/// `ClipStudioDeclined` DWORD → previous choice.
pub fn previous_declined(value: Option<u32>) -> Option<bool> {
    match value {
        Some(0) => Some(false),
        Some(_) => Some(true),
        None => None,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LegacyPlan {
    pub install_dir: PathBuf,
    pub present: bool,
    pub legacy_exe: PathBuf,
    /// Only files whose SHA-256 equals a pinned runtime hash.
    pub runtime_files: Vec<PathBuf>,
    /// `media\THIRD_PARTY_NOTICES.md`, `media\media-manifest.json` and any
    /// `media\licenses\*` files.
    pub auxiliary_files: Vec<PathBuf>,
    pub shortcut: PathBuf,
}

pub fn plan_legacy(install_dir: &Path, programs_dir: &Path) -> LegacyPlan {
    plan_legacy_with(
        install_dir,
        programs_dir,
        &MEDIA_RUNTIME,
        &|path| path.exists(),
        &|path| crate::bundle::file_sha256(path),
        &|directory| list_files(directory),
    )
}

fn list_files(directory: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(directory)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .collect()
        })
        .unwrap_or_default()
}

pub fn plan_legacy_with(
    install_dir: &Path,
    programs_dir: &Path,
    pins: &[(&str, &str)],
    exists: &dyn Fn(&Path) -> bool,
    hash: &dyn Fn(&Path) -> Option<[u8; 32]>,
    list_licenses: &dyn Fn(&Path) -> Vec<PathBuf>,
) -> LegacyPlan {
    let legacy_exe = install_dir.join(CLIP_STUDIO_EXE);
    let media = install_dir.join("media");
    let present = exists(&legacy_exe) || exists(&media);

    let mut runtime_files = Vec::new();
    for (name, hex) in pins {
        let Some(expected) = crate::bundle::parse_hex_sha256(hex) else {
            continue;
        };
        let path = media.join(name);
        if exists(&path) && hash(&path) == Some(expected) {
            runtime_files.push(path);
        }
    }

    let mut auxiliary_files = Vec::new();
    for name in MEDIA_AUXILIARY {
        let path = media.join(name);
        if exists(&path) {
            auxiliary_files.push(path);
        }
    }
    for path in list_licenses(&media.join("licenses")) {
        if exists(&path) {
            auxiliary_files.push(path);
        }
    }

    LegacyPlan {
        install_dir: install_dir.to_path_buf(),
        present,
        legacy_exe,
        runtime_files,
        auxiliary_files,
        shortcut: programs_dir.join(CLIP_STUDIO_SHORTCUT),
    }
}

/// Remove legacy Clip Studio files. `remove_shortcut` is false when the
/// standalone Clip Studio setup just rewrote that shortcut to the new location.
pub fn apply_legacy_cleanup(plan: &LegacyPlan, remove_shortcut: bool) {
    for path in std::iter::once(&plan.legacy_exe)
        .chain(plan.runtime_files.iter())
        .chain(plan.auxiliary_files.iter())
    {
        let _ = std::fs::remove_file(path);
    }
    if remove_shortcut {
        let _ = std::fs::remove_file(&plan.shortcut);
    }
    // Remove now-empty directories only; never recurse into user data.
    let _ = std::fs::remove_dir(plan.install_dir.join("media").join("licenses"));
    let _ = std::fs::remove_dir(plan.install_dir.join("media"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(major: u64, minor: u64, patch: u64) -> Version {
        Version::new(major, minor, patch)
    }

    #[test]
    fn install_decisions() {
        assert_eq!(decide(None, v(1, 0, 0), true), Decision::Proceed);
        assert_eq!(
            decide(Some(v(0, 9, 0)), v(1, 0, 0), false),
            Decision::Proceed
        );
        assert_eq!(decide(Some(v(1, 0, 0)), v(1, 0, 0), true), Decision::NoOp);
        assert_eq!(
            decide(Some(v(1, 0, 0)), v(1, 0, 0), false),
            Decision::Proceed
        );
        assert_eq!(
            decide(Some(v(1, 1, 0)), v(1, 0, 0), true),
            Decision::Downgrade
        );
        // A C# v0.1.19 entry has no DisplayVersion and is treated as 0.0.0.
        assert_eq!(
            decide(Some(v(0, 0, 0)), v(1, 0, 0), true),
            Decision::Proceed
        );
    }

    #[test]
    fn discovery_prefers_uninstall_key_then_app_paths_then_legacy() {
        let legacy = PathBuf::from(r"C:\NT\NoiseToggleClipStudio.exe");
        let existing = |path: &Path| {
            path == Path::new(r"C:\CS\NoiseToggleClipStudio.exe")
                || path == Path::new(r"C:\AppPaths\NoiseToggleClipStudio.exe")
                || path == legacy
        };
        let inputs = DiscoveryInputs {
            uninstall_install_location: Some(r"C:\CS"),
            uninstall_version: Some("2.3.4"),
            app_paths_default: Some(r"C:\AppPaths\NoiseToggleClipStudio.exe"),
            legacy_exe: &legacy,
            exists: &existing,
        };
        let found = discover(inputs).unwrap();
        assert_eq!(found.source, DiscoverySource::UninstallKey);
        assert_eq!(found.version, v(2, 3, 4));

        let inputs = DiscoveryInputs {
            uninstall_install_location: Some(r"C:\Missing"),
            uninstall_version: Some("2.3.4"),
            app_paths_default: Some(r"C:\AppPaths\NoiseToggleClipStudio.exe"),
            legacy_exe: &legacy,
            exists: &existing,
        };
        assert_eq!(discover(inputs).unwrap().source, DiscoverySource::AppPaths);

        let inputs = DiscoveryInputs {
            uninstall_install_location: None,
            uninstall_version: None,
            app_paths_default: Some(r"C:\Missing.exe"),
            legacy_exe: &legacy,
            exists: &existing,
        };
        let legacy_found = discover(inputs).unwrap();
        assert_eq!(legacy_found.source, DiscoverySource::LegacyBundled);
        assert_eq!(legacy_found.version, v(0, 0, 0));
    }

    #[test]
    fn component_defaults_follow_previous_choice_and_never_downgrade() {
        assert_eq!(
            component_offer(None, None, None),
            ComponentOffer::NotBundled
        );
        assert_eq!(
            component_offer(Some(v(1, 0, 0)), None, None),
            ComponentOffer::Install {
                default_checked: true
            }
        );
        assert_eq!(
            component_offer(Some(v(1, 0, 0)), None, Some(true)),
            ComponentOffer::Install {
                default_checked: false
            }
        );
        assert_eq!(
            component_offer(Some(v(1, 0, 0)), None, Some(false)),
            ComponentOffer::Install {
                default_checked: true
            }
        );
        assert_eq!(
            component_offer(Some(v(1, 0, 0)), Some(v(1, 0, 0)), Some(true)),
            ComponentOffer::AlreadyInstalled {
                version: v(1, 0, 0)
            }
        );
        assert_eq!(
            component_offer(Some(v(1, 0, 0)), Some(v(2, 0, 0)), None),
            ComponentOffer::AlreadyInstalled {
                version: v(2, 0, 0)
            }
        );
        assert_eq!(
            component_offer(Some(v(1, 1, 0)), Some(v(1, 0, 0)), None),
            ComponentOffer::Install {
                default_checked: true
            }
        );
    }

    #[test]
    fn previous_declined_maps_dword_values() {
        assert_eq!(previous_declined(None), None);
        assert_eq!(previous_declined(Some(0)), Some(false));
        assert_eq!(previous_declined(Some(1)), Some(true));
        assert_eq!(previous_declined(Some(7)), Some(true));
    }

    #[test]
    fn legacy_plan_lists_only_pinned_runtime_and_known_auxiliary_files() {
        let install = PathBuf::from(r"C:\Programs\NoiseToggle");
        let programs = PathBuf::from(r"C:\Programs\StartMenu");
        let ffmpeg_hex = "aa".repeat(32);
        let ffprobe_hex = "bb".repeat(32);
        let mpv_hex = "cc".repeat(32);
        let good_ffmpeg = install.join(r"media\ffmpeg.exe");
        let bad_ffprobe = install.join(r"media\ffprobe.exe");
        let missing_mpv = install.join(r"media\mpv.exe");
        let notices = install.join(r"media\THIRD_PARTY_NOTICES.md");
        let manifest = install.join(r"media\media-manifest.json");
        let license = install.join(r"media\licenses\GPL-2.0.txt");

        let exists = |path: &Path| {
            [
                &install.join(CLIP_STUDIO_EXE),
                &good_ffmpeg,
                &bad_ffprobe,
                &notices,
                &manifest,
                &license,
            ]
            .iter()
            .any(|candidate| candidate.as_path() == path)
        };
        let hash = |path: &Path| {
            if path == good_ffmpeg {
                crate::bundle::parse_hex_sha256(&ffmpeg_hex)
            } else if path == bad_ffprobe {
                Some([0_u8; 32])
            } else {
                None
            }
        };
        let licenses = |directory: &Path| {
            if directory == install.join(r"media\licenses") {
                vec![license.clone()]
            } else {
                Vec::new()
            }
        };
        let plan = plan_legacy_with(
            &install,
            &programs,
            &[
                ("ffmpeg.exe", ffmpeg_hex.as_str()),
                ("ffprobe.exe", ffprobe_hex.as_str()),
                ("mpv.exe", mpv_hex.as_str()),
            ],
            &exists,
            &hash,
            &licenses,
        );
        assert!(plan.present);
        assert_eq!(plan.legacy_exe, install.join(CLIP_STUDIO_EXE));
        assert_eq!(plan.runtime_files, vec![good_ffmpeg]);
        assert_eq!(plan.auxiliary_files, vec![notices, manifest, license]);
        assert_eq!(plan.shortcut, programs.join("NoiseToggle Clip Studio.lnk"));
        assert!(!plan.runtime_files.contains(&bad_ffprobe));
        assert!(!plan.runtime_files.contains(&missing_mpv));
    }

    #[test]
    fn legacy_cleanup_removes_only_planned_files() {
        let root = std::env::temp_dir().join(format!(
            "noisetoggle-legacy-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let install = root.join("install");
        let programs = root.join("programs");
        std::fs::create_dir_all(install.join("media").join("licenses")).unwrap();
        std::fs::create_dir_all(&programs).unwrap();
        let keep = install.join("NoiseToggle.exe");
        let legacy = install.join(CLIP_STUDIO_EXE);
        let media = install.join("media").join("ffmpeg.exe");
        let notice = install.join("media").join("THIRD_PARTY_NOTICES.md");
        let shortcut = programs.join(CLIP_STUDIO_SHORTCUT);
        for path in [&keep, &legacy, &media, &notice, &shortcut] {
            std::fs::write(path, b"fixture").unwrap();
        }
        let plan = plan_legacy(&install, &programs);
        assert!(plan.present);
        // Fake bytes do not match the pinned runtime hash, so the unpinned
        // media file is deliberately left alone.
        assert!(plan.runtime_files.is_empty());
        apply_legacy_cleanup(&plan, true);

        assert!(keep.exists(), "NoiseToggle files must be preserved");
        assert!(media.exists(), "unpinned media files must be preserved");
        assert!(!legacy.exists());
        assert!(!notice.exists());
        assert!(!shortcut.exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
