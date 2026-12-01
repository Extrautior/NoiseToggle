//! Thin FFI adapter for Windows atomic file replacement.
//!
//! Mirrors .NET `File.Replace(pending, target, null, ignoreMetadataErrors: true)`,
//! i.e. `ReplaceFileW(target, pending, NULL, REPLACEFILE_IGNORE_MERGE_ERRORS, NULL, NULL)`.
//! Callers validate that the paths are authorized; this layer does not.

use std::io;
use std::path::Path;

#[cfg(windows)]
mod imp {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::{REPLACEFILE_IGNORE_MERGE_ERRORS, ReplaceFileW};
    use windows::core::PCWSTR;

    /// Widen a native path, rejecting interior NULs which would truncate silently.
    fn to_wide(path: &Path) -> io::Result<Vec<u16>> {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "path contains an interior NUL",
            ));
        }
        wide.push(0);
        Ok(wide)
    }

    pub fn replace_file(staged: &Path, target: &Path) -> io::Result<()> {
        let staged_wide = to_wide(staged)?;
        let target_wide = to_wide(target)?;
        // ReplaceFileW(lpReplacedFileName, lpReplacementFileName, lpBackupFileName,
        //              dwReplaceFlags, lpExclude, lpReserved)
        let result = unsafe {
            ReplaceFileW(
                PCWSTR(target_wide.as_ptr()),
                PCWSTR(staged_wide.as_ptr()),
                PCWSTR::null(),
                REPLACEFILE_IGNORE_MERGE_ERRORS,
                None,
                None,
            )
        };
        result.map_err(|err| io::Error::from_raw_os_error(err.code().0 & 0xFFFF))
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn replace_file(_staged: &Path, _target: &Path) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "ReplaceFileW is only available on Windows",
        ))
    }
}

/// Atomically replace `target` with `staged`, tolerating metadata merge errors.
pub use imp::replace_file;

#[cfg(test)]
mod tests {
    // Zero-length staging payloads and metadata (ACL/attribute) merge semantics are
    // owned by ReplaceFileW itself; asserting them would require executing a real
    // replacement, which this adapter's tests deliberately do not do. Only the pure
    // pre-flight validation and failure propagation are covered here.

    #[cfg(windows)]
    #[test]
    fn interior_nul_is_rejected_without_touching_the_filesystem() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        use std::path::PathBuf;
        let bad = PathBuf::from(OsString::from_wide(&[b'a' as u16, 0, b'b' as u16]));
        let err = super::replace_file(&bad, std::path::Path::new("unused")).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[cfg(windows)]
    #[test]
    fn missing_staged_file_propagates_os_error_and_leaves_target_absent() {
        let base = std::env::temp_dir().join(format!(
            "noisetoggle-replace-file-test-{}",
            std::process::id()
        ));
        let staged = base.join("staged-missing");
        let target = base.join("target-never-created");
        let err = super::replace_file(&staged, &target).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        assert!(!target.exists());
    }
}
