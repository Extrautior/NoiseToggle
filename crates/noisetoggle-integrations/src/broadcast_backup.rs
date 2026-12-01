//! Broadcast clean-backup naming, metadata, and version safeguards.
//! Every path is injected; this module never touches a real installation.

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const METADATA_SOURCE: &str = "Unpatched installed app.asar";

#[derive(Debug)]
pub enum BackupError {
    DifferentBackupExists(String),
    VersionMismatch { package: String, expected: String },
    HashMismatch { path: PathBuf },
    Io(io::Error),
}

impl fmt::Display for BackupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DifferentBackupExists(v) => write!(
                f,
                "A different clean backup already exists for NVIDIA Broadcast {v}. It was left untouched."
            ),
            Self::VersionMismatch { package, expected } => write!(
                f,
                "The NVIDIA Broadcast archive contains version {package}, not installed build {expected}."
            ),
            Self::HashMismatch { path } => {
                write!(f, "{} does not match its verified SHA256.", path.display())
            }
            Self::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for BackupError {}

impl From<io::Error> for BackupError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Lowercase hex SHA256 of a file, streamed.
pub fn sha256_file(path: &Path) -> Result<String, BackupError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Keep letters, digits, `.`, `_`, `-`; replace anything else with `_`.
pub fn sanitize_version(version: &str) -> String {
    version
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// `app.asar.noisetoggle-clean-{version}` inside the injected resources dir.
pub fn versioned_backup_path(resources_dir: &Path, sanitized_version: &str) -> PathBuf {
    resources_dir.join(format!("app.asar.noisetoggle-clean-{sanitized_version}"))
}

/// The archive's `package.json` version must be a non-blank prefix of the
/// installed build (ordinal, case-insensitive).
pub fn assert_package_version(
    package_version: Option<&str>,
    expected_sanitized: &str,
) -> Result<(), BackupError> {
    let package = package_version.unwrap_or("").trim();
    if package.is_empty()
        || !expected_sanitized
            .to_lowercase()
            .starts_with(&package.to_lowercase())
    {
        let rendered = if package.is_empty() {
            "unknown".to_string()
        } else {
            package.to_string()
        };
        return Err(BackupError::VersionMismatch {
            package: rendered,
            expected: expected_sanitized.to_string(),
        });
    }
    Ok(())
}

/// Bind an archive path to a hash already verified by external inspection.
pub fn assert_archive_matches_verified_hash(
    archive: &Path,
    verified_sha256: &str,
) -> Result<(), BackupError> {
    if !sha256_file(archive)?.eq_ignore_ascii_case(verified_sha256.trim()) {
        return Err(BackupError::HashMismatch {
            path: archive.to_path_buf(),
        });
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct CleanBackupMetadata {
    #[serde(rename = "BroadcastVersion")]
    pub broadcast_version: String,
    #[serde(rename = "Sha256")]
    pub sha256: String,
    #[serde(rename = "CreatedUtc")]
    pub created_utc: String,
    #[serde(rename = "Source")]
    pub source: String,
}

pub struct CleanBackupRequest<'a> {
    pub source: &'a Path,
    pub backup: &'a Path,
    pub metadata_path: &'a Path,
    pub version: &'a str,
    pub now: SystemTime,
}

/// Create the clean backup once, reuse it when identical, reject drift.
/// Returns `None` when an identical existing backup was reused.
pub fn preserve_clean_backup(
    req: &CleanBackupRequest<'_>,
) -> Result<Option<CleanBackupMetadata>, BackupError> {
    preserve_clean_backup_with(req, io::copy)
}

/// The copy is written through `copy` so a half-written backup can never
/// outlive a failed install: the source is opened first, and a failed copy
/// removes the file this call created before returning the error. A leftover
/// partial backup would otherwise be rejected forever as a "different clean
/// backup" on every later install.
fn preserve_clean_backup_with<F>(
    req: &CleanBackupRequest<'_>,
    copy: F,
) -> Result<Option<CleanBackupMetadata>, BackupError>
where
    F: FnOnce(&mut File, &mut File) -> io::Result<u64>,
{
    let hash = sha256_file(req.source)?;
    if req.backup.exists() {
        if !hash.eq_ignore_ascii_case(&sha256_file(req.backup)?) {
            return Err(BackupError::DifferentBackupExists(req.version.to_string()));
        }
        return Ok(None);
    }
    let mut source = File::open(req.source)?;
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(req.backup)?;
    if let Err(error) = copy(&mut source, &mut out).and_then(|_| out.sync_all()) {
        drop(out);
        let _ = fs::remove_file(req.backup);
        return Err(BackupError::Io(error));
    }
    drop(out);
    let meta = CleanBackupMetadata {
        broadcast_version: req.version.to_string(),
        sha256: hash,
        created_utc: round_trip_utc(req.now),
        source: METADATA_SOURCE.to_string(),
    };
    let json = serde_json::to_string_pretty(&meta).map_err(io::Error::other)?;
    fs::write(req.metadata_path, json)?;
    Ok(Some(meta))
}

/// .NET `"O"` round-trip UTC form, e.g. `2023-11-14T22:13:20.1230000Z`.
fn round_trip_utc(now: SystemTime) -> String {
    let d = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let (secs, nanos) = (d.as_secs(), d.subsec_nanos());
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    let z = days + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:07}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60,
        nanos / 100
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASAR: &[u8] = b"\x04\x00\x00\x00synthetic unpatched app.asar payload";

    fn fixture(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "noisetoggle-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn preserves_reuses_and_guards_clean_backup() {
        let dir = fixture("clean");
        let source = dir.join("app.asar");
        fs::write(&source, ASAR).unwrap();
        let version = sanitize_version("2.1.0.0 (beta)");
        let backup = versioned_backup_path(&dir, &version);
        assert_eq!(
            backup.file_name().unwrap().to_str().unwrap(),
            "app.asar.noisetoggle-clean-2.1.0.0__beta_"
        );
        let meta_path = dir.join("clean.json");
        let req = CleanBackupRequest {
            source: &source,
            backup: &backup,
            metadata_path: &meta_path,
            version: &version,
            now: UNIX_EPOCH + std::time::Duration::from_millis(1_700_000_000_123),
        };

        let created = preserve_clean_backup(&req).unwrap().unwrap();
        assert_eq!(created.created_utc, "2023-11-14T22:13:20.1230000Z");
        assert_eq!(created.sha256, sha256_file(&source).unwrap());
        assert_eq!(fs::read(&backup).unwrap(), ASAR);
        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&meta_path).unwrap()).unwrap();
        assert_eq!(json["BroadcastVersion"], "2.1.0.0__beta_");
        assert_eq!(json["Sha256"], created.sha256);
        assert_eq!(json["Source"], "Unpatched installed app.asar");

        assert!(preserve_clean_backup(&req).unwrap().is_none());
        fs::write(&source, b"tampered with").unwrap();
        assert!(matches!(
            preserve_clean_backup(&req),
            Err(BackupError::DifferentBackupExists(v)) if v == "2.1.0.0__beta_"
        ));
        fs::remove_file(source).unwrap();
        fs::remove_file(backup).unwrap();
        fs::remove_file(meta_path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn a_failed_backup_copy_leaves_no_partial_backup() {
        use std::io::Write;
        let dir = fixture("partial");
        let source = dir.join("app.asar");
        fs::write(&source, ASAR).unwrap();
        let backup = dir.join("app.asar.noisetoggle-clean-1.0.0");
        let metadata = dir.join("app.asar.noisetoggle-clean-1.0.0.json");
        let req = CleanBackupRequest {
            source: &source,
            backup: &backup,
            metadata_path: &metadata,
            version: "1.0.0",
            now: UNIX_EPOCH,
        };

        let result = preserve_clean_backup_with(&req, |_source, destination| {
            destination.write_all(b"partial")?;
            Err(io::Error::other("fixture copy failure"))
        });

        assert!(matches!(result, Err(BackupError::Io(_))));
        // A later install must be able to create the real backup: the partial
        // file and its metadata are both gone.
        assert!(!backup.exists());
        assert!(!metadata.exists());
        assert!(preserve_clean_backup(&req).unwrap().is_some());
        assert!(backup.exists());

        fs::remove_file(source).unwrap();
        fs::remove_file(backup).unwrap();
        fs::remove_file(metadata).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn enforces_version_prefix_and_verified_hash() {
        assert!(assert_package_version(Some("2.1.0"), "2.1.0.0").is_ok());
        assert!(matches!(
            assert_package_version(Some("3.0.0"), "2.1.0.0"),
            Err(BackupError::VersionMismatch { .. })
        ));
        assert!(assert_package_version(None, "2.1.0.0").is_err());
        assert_eq!(sanitize_version("1.2/3 4"), "1.2_3_4");

        let dir = fixture("hash");
        let archive = dir.join("app.asar");
        fs::write(&archive, ASAR).unwrap();
        let verified = sha256_file(&archive).unwrap();
        assert!(assert_archive_matches_verified_hash(&archive, &verified.to_uppercase()).is_ok());
        fs::write(&archive, b"drifted").unwrap();
        assert!(matches!(
            assert_archive_matches_verified_hash(&archive, &verified),
            Err(BackupError::HashMismatch { .. })
        ));
        fs::remove_file(archive).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
