use std::error::Error;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::asar_archive::{AsarArchive, file_contains_any};
use crate::asar_integrity::assert_integrity;
use crate::broadcast_backup::{
    CleanBackupRequest, assert_package_version, preserve_clean_backup, versioned_backup_path,
};
use crate::broadcast_patch_text::{
    ALL_MARKERS, BEGIN_MARKER, BRIDGE_PAYLOAD, END_MARKER, contains_any_bridge_marker,
    count_occurrences, patch_main,
};

const MAIN: &str = "build/electron/main.js";
const LEGACY_BACKUP: &str = "app.asar.noisetoggle-backup";

pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Debug)]
pub struct PendingArchive {
    path: PathBuf,
    target: PathBuf,
    backup: PathBuf,
}

impl PendingArchive {
    pub fn backup(&self) -> &Path {
        &self.backup
    }

    #[cfg(windows)]
    pub fn commit(self) -> io::Result<()> {
        noisetoggle_platform::replace_file::replace_file(&self.path, &self.target)
    }
}

impl Drop for PendingArchive {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct StagedFile {
    path: PathBuf,
    keep: bool,
}

impl StagedFile {
    fn create(dir: &Path, prefix: &str) -> Result<(Self, File)> {
        let path = dir.join(format!("{prefix}{}", unique_suffix()));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        Ok((Self { path, keep: false }, file))
    }

    fn keep(mut self) -> PathBuf {
        self.keep = true;
        self.path.clone()
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub fn prepare_install(
    target_archive: &Path,
    resources: &Path,
    expected_version: &str,
) -> Result<PendingArchive> {
    prepare_install_with_build_notice(target_archive, resources, expected_version, || {})
}

pub fn prepare_install_with_build_notice(
    target_archive: &Path,
    resources: &Path,
    expected_version: &str,
    building_archive: impl FnOnce(),
) -> Result<PendingArchive> {
    assert_installed(target_archive)?;

    let clean_backup = versioned_backup_path(resources, expected_version);
    let metadata = with_json_suffix(&clean_backup);
    let target_has_bridge = has_bridge(target_archive, expected_version)?;

    let clean_source = if target_has_bridge {
        if !clean_backup.is_file() {
            return Err(invalid(format!(
                "NVIDIA Broadcast is already patched, but its clean backup is missing. Repair or reinstall NVIDIA Broadcast {expected_version}, then try again."
            )));
        }
        assert_clean(&clean_backup, expected_version)?;
        clean_backup.clone()
    } else {
        assert_clean(target_archive, expected_version)?;
        preserve_clean_backup(&CleanBackupRequest {
            source: target_archive,
            backup: &clean_backup,
            metadata_path: &metadata,
            version: expected_version,
            now: SystemTime::now(),
        })?;
        clean_backup.clone()
    };

    building_archive();
    let (guard, mut file) = StagedFile::create(
        stage_dir(target_archive, resources),
        "app.asar.noisetoggle-pending-",
    )?;

    let clean_bytes = fs::read(&clean_source)?;
    let clean = AsarArchive::parse(&clean_bytes)?;
    verify_package_version(&clean, expected_version)?;
    let main = clean.read_file(MAIN)?;
    let patched = patch_main(main, BRIDGE_PAYLOAD)?;
    file.write_all(&clean.repack_with_replacement(MAIN, &patched)?)?;
    file.sync_all()?;
    drop(file);

    verify_patched(&guard.path, expected_version)?;
    Ok(PendingArchive {
        path: guard.keep(),
        target: target_archive.to_path_buf(),
        backup: clean_backup,
    })
}

/// Read-only: whether the archive at `path` contains any NoiseToggle bridge
/// marker (current or legacy). Streams only the `main.js` entry, so this stays
/// cheap enough for the Integrations status page. Never modifies the archive
/// and never validates the package version.
pub fn archive_contains_bridge(path: &Path) -> Result<bool> {
    Ok(file_contains_any(path, MAIN, &ALL_MARKERS)?)
}

/// The legacy (unversioned) clean-backup path kept for compatibility.
pub fn legacy_backup_path(resources: &Path) -> PathBuf {
    resources.join(LEGACY_BACKUP)
}

/// Read-only: the clean backup restore would use, preferring the versioned
/// backup and falling back to the legacy one, exactly like [`prepare_restore`].
pub fn existing_restore_backup(resources: &Path, expected_version: &str) -> Option<PathBuf> {
    let versioned = versioned_backup_path(resources, expected_version);
    if versioned.is_file() {
        return Some(versioned);
    }
    let legacy = legacy_backup_path(resources);
    legacy.is_file().then_some(legacy)
}

pub fn prepare_restore(
    target_archive: &Path,
    resources: &Path,
    expected_version: &str,
) -> Result<PendingArchive> {
    assert_installed(target_archive)?;

    let backup = existing_restore_backup(resources, expected_version).ok_or_else(|| {
        invalid(format!(
            "No clean NoiseToggle backup was found for NVIDIA Broadcast {expected_version}."
        ))
    })?;

    assert_clean(&backup, expected_version)?;

    let (guard, mut out) = StagedFile::create(
        stage_dir(target_archive, resources),
        "app.asar.noisetoggle-restore-",
    )?;
    let mut source = File::open(&backup)?;
    io::copy(&mut source, &mut out)?;
    out.sync_all()?;
    drop(out);

    assert_clean(&guard.path, expected_version)?;
    Ok(PendingArchive {
        path: guard.keep(),
        target: target_archive.to_path_buf(),
        backup,
    })
}

fn has_bridge(path: &Path, expected_version: &str) -> Result<bool> {
    let contents = fs::read(path)?;
    let archive = AsarArchive::parse(&contents)?;
    verify_package_version(&archive, expected_version)?;
    let main = archive.read_file(MAIN)?;
    let text = String::from_utf8_lossy(main);
    Ok(contains_any_bridge_marker(&text))
}

fn assert_clean(path: &Path, expected_version: &str) -> Result<()> {
    if has_bridge(path, expected_version)? {
        return Err(invalid(format!(
            "{} contains a NoiseToggle bridge and is not a clean NVIDIA Broadcast archive.",
            path.display()
        )));
    }
    Ok(())
}

fn verify_patched(path: &Path, expected_version: &str) -> Result<()> {
    let contents = fs::read(path)?;
    let archive = AsarArchive::parse(&contents)?;
    verify_package_version(&archive, expected_version)?;
    let data = archive.read_file(MAIN)?;

    let text = String::from_utf8_lossy(data);
    if count_occurrences(&text, BEGIN_MARKER) != 1 || count_occurrences(&text, END_MARKER) != 1 {
        return Err(invalid(
            "The generated NVIDIA Broadcast archive does not contain exactly one complete NoiseToggle bridge.",
        ));
    }
    let entry = archive
        .file_metadata(MAIN)
        .ok_or_else(|| invalid("The generated main.js entry is missing."))?;
    assert_integrity(entry, data)?;
    Ok(())
}

fn verify_package_version(archive: &AsarArchive<'_>, expected_version: &str) -> Result<()> {
    let package: serde_json::Value = serde_json::from_slice(archive.read_file("package.json")?)?;
    assert_package_version(
        package.get("version").and_then(serde_json::Value::as_str),
        expected_version,
    )?;
    Ok(())
}

fn assert_installed(target_archive: &Path) -> Result<()> {
    if !target_archive.is_file() {
        return Err(invalid(format!(
            "NVIDIA Broadcast archive was not found at {}.",
            target_archive.display()
        )));
    }
    Ok(())
}

fn stage_dir<'a>(target_archive: &'a Path, fallback: &'a Path) -> &'a Path {
    target_archive
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(fallback)
}

fn with_json_suffix(path: &Path) -> PathBuf {
    let mut value = path.as_os_str().to_os_string();
    value.push(".json");
    PathBuf::from(value)
}

fn unique_suffix() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn invalid(message: impl Into<String>) -> Box<dyn Error + Send + Sync> {
    Box::new(io::Error::new(io::ErrorKind::InvalidData, message.into()))
}
