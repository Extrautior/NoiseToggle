//! Clip Studio discovery and execution of the embedded standalone setup.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Foundation::E_FAIL;
use windows::core::{Error, Result};

use crate::bundle::{self, CLIP_STUDIO_EXE, ClipStudioComponent};
use crate::plan::{ClipStudioInstall, DiscoveryInputs};
use crate::registry;

const MAX_TEMP_ATTEMPTS: u32 = 100;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

pub struct ClipStudioContext<'a> {
    pub uninstall_key: &'a str,
    pub app_paths_key: &'a str,
    pub noise_toggle_install_dir: &'a Path,
}

fn is_file(path: &Path) -> bool {
    path.is_file()
}

pub fn discover(context: &ClipStudioContext<'_>) -> Option<ClipStudioInstall> {
    let location = registry::read_string(context.uninstall_key, "InstallLocation")
        .ok()
        .flatten();
    let version = registry::read_string(context.uninstall_key, "DisplayVersion")
        .ok()
        .flatten();
    let app_paths = registry::read_string(context.app_paths_key, "")
        .ok()
        .flatten();
    let legacy_exe = context.noise_toggle_install_dir.join(CLIP_STUDIO_EXE);
    crate::plan::discover(DiscoveryInputs {
        uninstall_install_location: location.as_deref(),
        uninstall_version: version.as_deref(),
        app_paths_default: app_paths.as_deref(),
        legacy_exe: &legacy_exe,
        exists: &is_file,
    })
}

/// Extract the embedded setup to a unique temporary directory, re-verify its
/// SHA-256, run it silently (with `--import-legacy` when migrating), wait for
/// it and require a zero exit code.
pub fn run_embedded_setup(
    component: &ClipStudioComponent<'_>,
    legacy_dir: Option<&Path>,
) -> Result<()> {
    if bundle::sha256(component.data) != component.sha256 {
        return Err(installer_error(
            "Embedded Clip Studio setup failed its integrity check.",
        ));
    }
    let temp = TempDirectory::create()?;
    let setup = temp.path().join(&component.name);
    fs::write(&setup, component.data).map_err(io_error)?;

    let mut command = Command::new(&setup);
    command.arg("--silent");
    if let Some(legacy) = legacy_dir {
        command.arg("--import-legacy").arg(legacy);
    }
    let status = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|error| {
            installer_error(format!(
                "Could not start the embedded Clip Studio setup: {error}"
            ))
        })?;
    if !status.success() {
        return Err(installer_error(format!(
            "The embedded Clip Studio setup exited with code {:?}.",
            status.code()
        )));
    }
    Ok(())
}

struct TempDirectory(PathBuf);

impl TempDirectory {
    fn create() -> Result<Self> {
        let base = std::env::temp_dir();
        for _ in 0..MAX_TEMP_ATTEMPTS {
            let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!(
                "NoiseToggleClipStudio-setup-{}-{id}",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(io_error(error)),
            }
        }
        Err(installer_error(
            "Could not create a temporary directory for the Clip Studio setup.",
        ))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn installer_error(message: impl Into<String>) -> Error {
    Error::new(E_FAIL, message.into())
}

fn io_error(error: io::Error) -> Error {
    Error::new(E_FAIL, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::Version;

    #[test]
    fn tampered_embedded_setup_is_rejected_before_spawning() {
        let component = ClipStudioComponent {
            name: "NoiseToggleClipStudio-1.0.0-x64-Setup.exe".to_owned(),
            version: Version::new(1, 0, 0),
            data: b"tampered",
            sha256: [0_u8; 32],
        };
        assert!(run_embedded_setup(&component, None).is_err());
    }
}
