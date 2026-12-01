//! NoiseToggle setup engine: staging, commit, verification, rollback, registry
//! and shortcut wiring, plus the optional embedded Clip Studio component and
//! legacy-layout migration.
//!
//! Every machine root is injectable through [`Paths`]; tests run this exact
//! code against a temporary install root and `HKCU\Software\NoiseToggleInstallerTests\...`.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[cfg(not(feature = "e2e-sandbox"))]
use noisetoggle_platform::known_folders::{KnownFolder, locate};
use noisetoggle_platform::{com::ComApartment, process_wait, process_window_close, processes};
use windows::Win32::Foundation::{CloseHandle, E_FAIL, HANDLE};
use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MESSAGEBOX_STYLE, MessageBoxW,
};
use windows::core::{Error, PCWSTR, PWSTR, Result};

use crate::bundle::{APP_EXE, ClipStudioComponent, Package, Version};
use crate::cli::Options;
use crate::dialog::{self, ComponentChoice};
use crate::plan::{self, ComponentOffer, Decision, LegacyPlan};
use crate::{clip_studio, registry, uninstall_registration};

pub const APP_NAME: &str = "NoiseToggle";
pub const SHORTCUT_NAME: &str = "NoiseToggle.lnk";
pub const SETUP_MUTEX: &str = "Local\\NoiseToggle.Setup";
pub const VERIFICATION_TIMEOUT: Duration = Duration::from_secs(15);
pub const WAIT_PID_TIMEOUT: Duration = Duration::from_secs(60);

pub const EXIT_SUCCESS: i32 = 0;
pub const EXIT_FAILURE: i32 = 1;
pub const EXIT_INVALID_ARGUMENTS: i32 = 2;
pub const EXIT_ALREADY_RUNNING: i32 = 3;
pub const EXIT_DOWNGRADE: i32 = 4;
pub const EXIT_WAIT_TIMEOUT: i32 = 5;
pub const EXIT_VERIFICATION_FAILED: i32 = 6;

#[derive(Clone, Debug)]
pub struct Paths {
    pub install_dir: PathBuf,
    pub programs_dir: PathBuf,
    pub uninstall_key: String,
    pub run_key: String,
    pub clip_uninstall_key: String,
    pub clip_app_paths_key: String,
    pub mutex_name: String,
}

impl Paths {
    /// With the test-only `e2e-sandbox` feature every path comes from
    /// `NT_E2E_ROOT`; release builds use the real per-user folders.
    #[cfg(feature = "e2e-sandbox")]
    pub fn production() -> io::Result<Self> {
        Ok(crate::e2e::paths())
    }

    #[cfg(not(feature = "e2e-sandbox"))]
    pub fn production() -> io::Result<Self> {
        let local = locate(KnownFolder::LocalAppData)
            .map_err(|error| io::Error::other(error.message().to_string()))?;
        Ok(Self {
            install_dir: local.join("Programs").join(APP_NAME),
            programs_dir: locate(KnownFolder::Programs)
                .map_err(|error| io::Error::other(error.message().to_string()))?,
            uninstall_key: uninstall_registration::UNINSTALL_SUBKEY.to_owned(),
            run_key: uninstall_registration::RUN_SUBKEY.to_owned(),
            clip_uninstall_key: uninstall_registration::CLIP_STUDIO_UNINSTALL_SUBKEY.to_owned(),
            clip_app_paths_key: uninstall_registration::CLIP_STUDIO_APP_PATHS_SUBKEY.to_owned(),
            mutex_name: SETUP_MUTEX.to_owned(),
        })
    }

    pub fn shortcut(&self) -> PathBuf {
        self.programs_dir.join(SHORTCUT_NAME)
    }

    pub fn exe(&self) -> PathBuf {
        self.install_dir.join(APP_EXE)
    }
}

pub fn package_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("workspace version is semver")
}

pub fn run(payload: &[u8], options: &Options, paths: &Paths, version: Version) -> i32 {
    run_with(
        payload,
        options,
        paths,
        version,
        verify_installed_version,
        clip_studio::run_embedded_setup,
    )
}

/// Same as [`run`] with injected verification and Clip Studio execution steps.
/// Tests use this to exercise the full engine without launching real binaries.
pub fn run_with<V, C>(
    payload: &[u8],
    options: &Options,
    paths: &Paths,
    version: Version,
    verify: V,
    run_clip: C,
) -> i32
where
    V: FnOnce(&Path, &Version) -> Result<()>,
    C: FnOnce(&ClipStudioComponent<'_>, Option<&Path>) -> Result<()>,
{
    let _com = match ComApartment::initialize(COINIT_APARTMENTTHREADED) {
        Ok(com) => com,
        Err(error) => return fail(options, &error.to_string()),
    };

    match crate::platform_mutex::SetupMutex::acquire(&paths.mutex_name) {
        Ok(Some(mutex)) => {
            let code = run_guarded(payload, options, paths, version, verify, run_clip);
            drop(mutex);
            code
        }
        Ok(None) => {
            report(
                options,
                "NoiseToggle setup is already running.",
                MB_ICONINFORMATION,
            );
            EXIT_ALREADY_RUNNING
        }
        Err(error) => fail(options, &error.to_string()),
    }
}

fn run_guarded<V, C>(
    payload: &[u8],
    options: &Options,
    paths: &Paths,
    version: Version,
    verify: V,
    run_clip: C,
) -> i32
where
    V: FnOnce(&Path, &Version) -> Result<()>,
    C: FnOnce(&ClipStudioComponent<'_>, Option<&Path>) -> Result<()>,
{
    let package = match Package::parse(payload).and_then(|package| {
        package.verify_hashes()?;
        Ok(package)
    }) {
        Ok(package) => package,
        Err(error) => return fail(options, &error.to_string()),
    };

    if let Some(pid) = options.wait_pid
        && let Err(error) = wait_for_pid(pid)
    {
        fail(options, &error.to_string());
        return if error.kind() == io::ErrorKind::TimedOut {
            EXIT_WAIT_TIMEOUT
        } else {
            EXIT_FAILURE
        };
    }

    let installed = installed_version(&paths.uninstall_key);
    match plan::decide(installed, version, options.update) {
        Decision::Downgrade => {
            let current = installed.map(|value| value.to_string()).unwrap_or_default();
            report(
                options,
                &format!(
                    "A newer NoiseToggle ({current}) is already installed. This package ({version}) will not downgrade it."
                ),
                MB_ICONERROR,
            );
            return EXIT_DOWNGRADE;
        }
        Decision::NoOp => return EXIT_SUCCESS,
        Decision::Proceed => {}
    }

    // `--update` and the NoiseToggle-only package never touch Clip Studio.
    let clip_active = !options.update && package.has_clip_studio_component();
    let legacy = plan::plan_legacy(&paths.install_dir, &paths.programs_dir);
    let previous_declined = plan::previous_declined(
        registry::read_dword(&paths.uninstall_key, "ClipStudioDeclined")
            .ok()
            .flatten(),
    );
    let offer = if clip_active {
        let installed_clip = clip_studio::discover(&clip_studio::ClipStudioContext {
            uninstall_key: &paths.clip_uninstall_key,
            app_paths_key: &paths.clip_app_paths_key,
            noise_toggle_install_dir: &paths.install_dir,
        });
        plan::component_offer(
            package
                .clip_studio
                .as_ref()
                .map(|component| component.version),
            installed_clip.map(|install| install.version),
            previous_declined,
        )
    } else {
        ComponentOffer::NotBundled
    };

    let choice = if options.silent {
        match offer {
            // `--with-clip-studio` / `--without-clip-studio` override the
            // remembered choice for unattended installs only.
            ComponentOffer::Install { default_checked } => ComponentChoice::Install {
                checked: options.clip_studio.unwrap_or(default_checked),
            },
            ComponentOffer::AlreadyInstalled { version } => {
                ComponentChoice::AlreadyInstalled { version }
            }
            ComponentOffer::NotBundled => ComponentChoice::NotBundled,
        }
    } else {
        match dialog::prompt_components(&paths.install_dir, offer) {
            Some(choice) => choice,
            None => return EXIT_SUCCESS,
        }
    };

    let declined = if matches!(offer, ComponentOffer::Install { .. }) {
        Some(!matches!(
            choice,
            ComponentChoice::Install { checked: true }
        ))
    } else {
        None
    };

    match install_noise_toggle(&package, paths, version, declined, verify) {
        Ok(()) => {}
        Err(error) => {
            let code = if error_code(&error) == verification_code() {
                EXIT_VERIFICATION_FAILED
            } else {
                EXIT_FAILURE
            };
            fail(options, &error.to_string());
            return code;
        }
    }

    // Post-install Clip Studio component handling. NoiseToggle itself is
    // already verified; a Clip Studio failure is reported without rolling back
    // the working NoiseToggle installation.
    if clip_active && let Err(error) = handle_clip_studio(&package, &choice, &legacy, run_clip) {
        fail(options, &error.to_string());
        return EXIT_FAILURE;
    }

    // Existing behaviour: start NoiseToggle after an interactive install.
    // Updates relaunch only when the updater asked for it.
    let start_after_install = options.relaunch || (!options.silent && !options.update);
    if start_after_install {
        let _ = Command::new(paths.exe())
            .current_dir(&paths.install_dir)
            .spawn();
    }
    if !options.silent {
        report(
            options,
            &format!("NoiseToggle {version} installed."),
            MB_ICONINFORMATION,
        );
    }
    EXIT_SUCCESS
}

fn handle_clip_studio(
    package: &Package<'_>,
    choice: &ComponentChoice,
    legacy: &LegacyPlan,
    run_clip: impl FnOnce(&ClipStudioComponent<'_>, Option<&Path>) -> Result<()>,
) -> Result<()> {
    match choice {
        ComponentChoice::Install { checked: true } => {
            let component = package
                .clip_studio
                .as_ref()
                .ok_or_else(|| installer_error("Embedded Clip Studio setup is missing."))?;
            let legacy_dir = legacy.present.then_some(legacy.install_dir.as_path());
            run_clip(component, legacy_dir)?;
            if legacy.present {
                plan::apply_legacy_cleanup(legacy, false);
            }
        }
        ComponentChoice::Install { checked: false } => {
            if legacy.present {
                plan::apply_legacy_cleanup(legacy, true);
            }
        }
        ComponentChoice::AlreadyInstalled { .. } | ComponentChoice::NotBundled => {}
    }
    Ok(())
}

fn installed_version(uninstall_key: &str) -> Option<Version> {
    match registry::read_string(uninstall_key, "DisplayVersion") {
        Ok(Some(text)) => Some(Version::parse(&text).unwrap_or(Version::new(0, 0, 0))),
        // The C# v0.1.19 entry has no DisplayVersion; treat it as 0.0.0.
        Ok(None) if registry::key_exists(uninstall_key) => Some(Version::new(0, 0, 0)),
        Ok(None) => None,
        Err(_) => None,
    }
}

fn wait_for_pid(pid: u32) -> io::Result<()> {
    let deadline = Instant::now() + WAIT_PID_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Timed out waiting for process {pid} to exit."),
            ));
        }
        let timeout = remaining.as_millis().min(u32::MAX as u128) as u32;
        match process_wait::wait_for_exit(pid, timeout) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error) if error.raw_os_error() == Some(87) => return Ok(()),
            Err(error) => return Err(error),
        }
    }
}

/// Install only the NoiseToggle base files, write the registry and shortcut,
/// reconcile the Run key, then verify. Any failure after commit restores the
/// previous files and registry values.
fn install_noise_toggle(
    package: &Package<'_>,
    paths: &Paths,
    version: Version,
    declined: Option<bool>,
    verify: impl FnOnce(&Path, &Version) -> Result<()>,
) -> Result<()> {
    fs::create_dir_all(&paths.install_dir).map_err(io_error)?;
    remove_stale_stage_directories(&paths.install_dir);
    let stage = UniqueDirectory::create(&paths.install_dir, "stage")?;
    for entry in package.base_entries() {
        stage.write(&entry.name, entry.data)?;
    }

    let uninstall_snapshot = registry::Snapshot::capture(
        &paths.uninstall_key,
        &uninstall_registration::UNINSTALL_VALUE_NAMES,
    )?;
    let run_snapshot = registry::Snapshot::capture(&paths.run_key, &["NoiseToggle"])?;

    stop_installed_noise_toggle(&paths.exe()).map_err(io_error)?;

    let writes: Vec<String> = package
        .base_entries()
        .map(|entry| entry.name.clone())
        .collect();
    let committed = commit_files(&paths.install_dir, stage.path(), &writes)?;

    let result = (|| -> Result<()> {
        uninstall_registration::write_uninstall_entry(
            &paths.uninstall_key,
            &paths.install_dir,
            &paths.shortcut(),
            &version.to_string(),
            package.estimated_size_kib(),
        )?;
        if let Some(declined) = declined {
            uninstall_registration::write_clip_studio_declined(&paths.uninstall_key, declined)?;
        }
        noisetoggle_platform::shell_links::write_shortcut(
            &paths.shortcut(),
            &paths.exe(),
            &paths.install_dir,
        )?;
        reconcile_run_key(paths)?;
        verify(&paths.exe(), &version)
    })();

    match result {
        Ok(()) => {
            drop(committed);
            Ok(())
        }
        Err(error) => {
            committed.rollback();
            let _ = uninstall_snapshot.restore();
            let _ = run_snapshot.restore();
            Err(error)
        }
    }
}

/// Keep an existing HKCU Run value pointing at the installed executable when it
/// already points into the install directory. Never create it.
fn reconcile_run_key(paths: &Paths) -> Result<()> {
    let Some(current) = registry::read_string(&paths.run_key, "NoiseToggle")? else {
        return Ok(());
    };
    let Some(current_path) = extract_run_path(&current) else {
        return Ok(());
    };
    let target = paths.exe();
    let same_directory = current_path
        .parent()
        .map(|parent| comparable(parent) == comparable(&paths.install_dir))
        .unwrap_or(false);
    if same_directory || comparable(&current_path) == comparable(&target) {
        registry::write_string(
            &paths.run_key,
            "NoiseToggle",
            &format!("\"{}\"", target.display()),
        )?;
    }
    Ok(())
}

fn extract_run_path(value: &str) -> Option<PathBuf> {
    let trimmed = value.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        let end = rest.find('"')?;
        return Some(PathBuf::from(&rest[..end]));
    }
    let first = trimmed
        .split_whitespace()
        .next()
        .filter(|token| !token.is_empty())?;
    Some(PathBuf::from(first))
}

fn comparable(path: &Path) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .to_ascii_lowercase()
}

fn process_image_path(pid: u32) -> Option<PathBuf> {
    struct Owned(HANDLE);
    impl Drop for Owned {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    let handle = Owned(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?);
    let mut buffer = vec![0u16; 32_768];
    let mut length = buffer.len() as u32;
    let result = unsafe {
        QueryFullProcessImageNameW(
            handle.0,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        )
    };
    result.ok()?;
    Some(PathBuf::from(String::from_utf16_lossy(
        &buffer[..length as usize],
    )))
}

/// PIDs whose `NoiseToggle` executable path is exactly `exe`.
pub fn list_matching_processes(exe: &Path) -> io::Result<Vec<u32>> {
    let expected = comparable(exe);
    Ok(processes::list_processes()?
        .into_iter()
        .filter(|process| process.name.eq_ignore_ascii_case("NoiseToggle"))
        .filter(|process| {
            process_image_path(process.pid)
                .map(|path| comparable(&path) == expected)
                .unwrap_or(false)
        })
        .map(|process| process.pid)
        .collect())
}

/// Stop only the process whose executable path is exactly `exe`. Sends
/// `WM_CLOSE`, waits briefly, then terminates only that verified process.
fn stop_installed_noise_toggle(exe: &Path) -> io::Result<()> {
    let matching = list_matching_processes(exe)?;
    for pid in &matching {
        let _ = process_window_close::request_close(*pid);
    }
    for pid in &matching {
        let _ = process_wait::wait_for_exit(*pid, 3_000).unwrap_or(true);
    }
    for pid in list_matching_processes(exe)? {
        terminate_process(pid)?;
    }
    Ok(())
}

fn terminate_process(pid: u32) -> io::Result<()> {
    use windows::Win32::System::Threading::{PROCESS_TERMINATE, TerminateProcess};

    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, false, pid) }
        .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))?;
    let result = unsafe { TerminateProcess(handle, 1) }
        .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff));
    let _ = unsafe { CloseHandle(handle) };
    result
}

pub fn verify_installed_version(exe: &Path, expected: &Version) -> Result<()> {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut child = Command::new(exe)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|error| {
            verification_error(format!("Could not start {}: {error}", exe.display()))
        })?;

    let deadline = Instant::now() + VERIFICATION_TIMEOUT;
    let status = loop {
        match child
            .try_wait()
            .map_err(|error| verification_error(error.to_string()))?
        {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(verification_error(format!(
                    "{} --version did not finish within {} seconds.",
                    exe.display(),
                    VERIFICATION_TIMEOUT.as_secs()
                )));
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };

    let mut output = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.read_to_string(&mut output);
    }
    let expected_line = format!("{APP_NAME} {expected}");
    if status.success() && output.trim() == expected_line {
        Ok(())
    } else {
        Err(verification_error(format!(
            "{} --version reported {output:?} (exit {:?}); expected {expected_line:?}.",
            exe.display(),
            status.code()
        )))
    }
}

struct AppliedFile {
    target: PathBuf,
    backup: Option<PathBuf>,
    installed: bool,
}

struct Committed {
    _backup: UniqueDirectory,
    applied: Vec<AppliedFile>,
}

impl Committed {
    fn rollback(&self) {
        for item in self.applied.iter().rev() {
            if item.installed {
                let _ = fs::remove_file(&item.target);
            }
            if let Some(backup) = &item.backup {
                if let Some(parent) = item.target.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::rename(backup, &item.target);
            }
        }
    }
}

fn commit_files(install_dir: &Path, stage_dir: &Path, writes: &[String]) -> Result<Committed> {
    let backup = UniqueDirectory::create(install_dir, "backup")?;
    let install_root = fs::canonicalize(install_dir).map_err(io_error)?;
    let mut applied = Vec::with_capacity(writes.len());

    for relative_name in writes {
        if let Err(error) = commit_replace(
            install_dir,
            &install_root,
            stage_dir,
            backup.path(),
            relative_name,
            &mut applied,
        ) {
            rollback_applied(&applied);
            return Err(io_error(error));
        }
    }
    Ok(Committed {
        _backup: backup,
        applied,
    })
}

fn commit_replace(
    install_dir: &Path,
    install_root: &Path,
    stage_dir: &Path,
    backup_dir: &Path,
    relative_name: &str,
    applied: &mut Vec<AppliedFile>,
) -> io::Result<()> {
    let target = install_dir.join(relative_path(relative_name));
    create_contained_parent(install_root, &target)?;
    let backup = move_target_to_backup(&target, backup_dir, relative_name)?;
    applied.push(AppliedFile {
        target: target.clone(),
        backup,
        installed: false,
    });

    let staged = stage_dir.join(relative_path(relative_name));
    fs::rename(&staged, &target)?;
    if let Some(last) = applied.last_mut() {
        last.installed = true;
    }
    Ok(())
}

fn rollback_applied(applied: &[AppliedFile]) {
    for item in applied.iter().rev() {
        if item.installed {
            let _ = fs::remove_file(&item.target);
        }
        if let Some(backup) = &item.backup {
            if let Some(parent) = item.target.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::rename(backup, &item.target);
        }
    }
}

fn create_contained_parent(install_root: &Path, target: &Path) -> io::Result<()> {
    let parent = target.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "install target has no parent")
    })?;
    fs::create_dir_all(parent)?;
    let canonical_parent = fs::canonicalize(parent)?;
    if !canonical_parent.starts_with(install_root) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "Install target resolves outside the installation directory: {}",
                target.display()
            ),
        ));
    }
    Ok(())
}

fn move_target_to_backup(
    target: &Path,
    backup_dir: &Path,
    relative_name: &str,
) -> io::Result<Option<PathBuf>> {
    match fs::symlink_metadata(target) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("Install target is not a regular file: {}", target.display()),
                ));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    let backup = backup_dir.join(relative_path(relative_name));
    if let Some(parent) = backup.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(target, &backup)?;
    Ok(Some(backup))
}

fn relative_path(name: &str) -> PathBuf {
    name.split('/').collect()
}

const MAX_UNIQUE_DIRECTORY_ATTEMPTS: u32 = 100;
static NEXT_UNIQUE_DIRECTORY: AtomicU64 = AtomicU64::new(0);

struct UniqueDirectory(PathBuf);

/// Remove staging directories left by an interrupted earlier run. Only
/// `.noisetoggle-stage-*.tmp` directories are touched: they hold new files
/// that were never committed. Backup directories are kept because they may
/// be the only copy of the previous version. Callers hold the setup mutex, so
/// no other installer can be using these directories.
fn remove_stale_stage_directories(install_dir: &Path) {
    let Ok(entries) = fs::read_dir(install_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(".noisetoggle-stage-")
            && name.ends_with(".tmp")
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

impl UniqueDirectory {
    fn create(parent: &Path, label: &str) -> Result<Self> {
        for _ in 0..MAX_UNIQUE_DIRECTORY_ATTEMPTS {
            let id = NEXT_UNIQUE_DIRECTORY.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!(
                ".noisetoggle-{label}-{}-{id}.tmp",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(io_error(error)),
            }
        }
        Err(io_error(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create a unique installer staging directory",
        )))
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, relative_name: &str, data: &[u8]) -> Result<()> {
        let path = self.0.join(relative_path(relative_name));
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(io_error)?;
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(io_error)?;
        file.write_all(data).map_err(io_error)?;
        file.sync_all().map_err(io_error)?;
        Ok(())
    }
}

impl Drop for UniqueDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn verification_code() -> windows::core::HRESULT {
    windows::core::HRESULT(0x8004_0BAD_u32 as i32)
}

fn error_code(error: &Error) -> windows::core::HRESULT {
    error.code()
}

fn verification_error(message: impl Into<String>) -> Error {
    Error::new(verification_code(), message.into())
}

fn installer_error(message: impl Into<String>) -> Error {
    Error::new(E_FAIL, message.into())
}

fn io_error(error: io::Error) -> Error {
    Error::new(E_FAIL, error.to_string())
}

fn fail(options: &Options, message: &str) -> i32 {
    if options.silent {
        eprintln!("{APP_NAME} setup failed: {message}");
    } else {
        msg(message, &format!("{APP_NAME} Setup"), MB_OK | MB_ICONERROR);
    }
    EXIT_FAILURE
}

fn report(options: &Options, text: &str, style: MESSAGEBOX_STYLE) {
    if options.silent {
        if style.0 & MB_ICONERROR.0 != 0 {
            eprintln!("{APP_NAME}: {text}");
        }
    } else {
        msg(text, &format!("{APP_NAME} Setup"), MB_OK | style);
    }
}

fn msg(text: &str, caption: &str, style: MESSAGEBOX_STYLE) {
    let text: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let caption: Vec<u16> = caption.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), PCWSTR(caption.as_ptr()), style) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::{
        COMPONENT_BASE, COMPONENT_CLIP_STUDIO_SETUP, NOTICES, PAYLOAD_MAGIC, PAYLOAD_TRAILER,
        PAYLOAD_VERSION,
    };
    use crate::registry::delete_key_tree;
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering as AtomicOrdering;

    static NEXT_TEST: AtomicU64 = AtomicU64::new(0);

    const CLIP_NAME: &str = "NoiseToggleClipStudio-1.0.0-x64-Setup.exe";

    struct Fixture {
        root: PathBuf,
        paths: Paths,
        registry_root: String,
    }

    impl Fixture {
        fn new(label: &str) -> Self {
            let id = NEXT_TEST.fetch_add(1, AtomicOrdering::Relaxed);
            let root = std::env::var_os("NOISETOGGLE_INSTALLER_TEST_ROOT")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join(format!(
                    "noisetoggle-installer-{label}-{}-{id}",
                    std::process::id()
                ));
            fs::create_dir_all(&root).unwrap();
            let registry_root = format!(
                "Software\\NoiseToggleInstallerTests\\noisetoggle-{label}-{}-{id}",
                std::process::id()
            );
            let paths = Paths {
                install_dir: root.join("appdata").join("Programs").join(APP_NAME),
                programs_dir: root.join("programs"),
                uninstall_key: format!("{registry_root}\\Uninstall\\NoiseToggle"),
                run_key: format!("{registry_root}\\Run"),
                clip_uninstall_key: format!("{registry_root}\\Uninstall\\NoiseToggleClipStudio"),
                clip_app_paths_key: format!(
                    "{registry_root}\\App Paths\\NoiseToggleClipStudio.exe"
                ),
                mutex_name: format!("Local\\NoiseToggle.Setup.Test-{}-{id}", std::process::id()),
            };
            fs::create_dir_all(&paths.programs_dir).unwrap();
            Self {
                root,
                paths,
                registry_root,
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = delete_key_tree(&self.registry_root);
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn encode(entries: &[(&str, u16, &[u8])]) -> Vec<u8> {
        let mut output = Vec::new();
        output.extend_from_slice(PAYLOAD_MAGIC);
        output.extend_from_slice(&PAYLOAD_VERSION.to_le_bytes());
        output.extend_from_slice(&0_u16.to_le_bytes());
        output.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for (name, component, data) in entries {
            output.extend_from_slice(&(name.len() as u16).to_le_bytes());
            output.extend_from_slice(&component.to_le_bytes());
            output.extend_from_slice(&(data.len() as u64).to_le_bytes());
            output.extend_from_slice(&crate::bundle::sha256(data));
            output.extend_from_slice(name.as_bytes());
            output.extend_from_slice(data);
        }
        output.extend_from_slice(PAYLOAD_TRAILER);
        output
    }

    fn base_payload(exe: &[u8]) -> Vec<u8> {
        encode(&[
            (APP_EXE, COMPONENT_BASE, exe),
            (NOTICES, COMPONENT_BASE, b"# notices"),
            ("LICENSE", COMPONENT_BASE, b"MIT"),
        ])
    }

    fn combined_payload(exe: &[u8], clip: &[u8]) -> Vec<u8> {
        encode(&[
            (APP_EXE, COMPONENT_BASE, exe),
            (NOTICES, COMPONENT_BASE, b"# notices"),
            ("LICENSE", COMPONENT_BASE, b"MIT"),
            (CLIP_NAME, COMPONENT_CLIP_STUDIO_SETUP, clip),
        ])
    }

    fn options(update: bool) -> Options {
        Options {
            silent: true,
            update,
            ..Options::default()
        }
    }

    fn v(major: u64, minor: u64, patch: u64) -> Version {
        Version::new(major, minor, patch)
    }

    #[test]
    fn fresh_install_writes_base_files_registry_and_shortcut() {
        let fixture = Fixture::new("fresh");
        let payload = base_payload(b"noise toggle v1");
        let code = run_with(
            &payload,
            &options(false),
            &fixture.paths,
            v(1, 0, 0),
            |_, _| Ok(()),
            |_, _| panic!("no Clip Studio component in the update payload"),
        );
        assert_eq!(code, EXIT_SUCCESS);
        assert_eq!(fs::read(fixture.paths.exe()).unwrap(), b"noise toggle v1");
        assert!(fixture.paths.shortcut().is_file());
        assert_eq!(
            registry::read_string(&fixture.paths.uninstall_key, "DisplayVersion").unwrap(),
            Some("1.0.0".to_owned())
        );
        assert_eq!(
            registry::read_string(&fixture.paths.uninstall_key, "DisplayName").unwrap(),
            Some("NoiseToggle".to_owned())
        );
        assert_eq!(
            registry::read_dword(&fixture.paths.uninstall_key, "EstimatedSize").unwrap(),
            Some(1)
        );
        let quiet = registry::read_string(&fixture.paths.uninstall_key, "QuietUninstallString")
            .unwrap()
            .unwrap();
        assert!(quiet.contains("-WindowStyle Hidden"));
        assert_eq!(
            registry::read_dword(&fixture.paths.uninstall_key, "ClipStudioDeclined").unwrap(),
            None
        );
    }

    #[test]
    fn upgrade_replaces_files_and_preserves_unrelated_data() {
        let fixture = Fixture::new("upgrade");
        fs::create_dir_all(&fixture.paths.install_dir).unwrap();
        fs::write(fixture.paths.exe(), b"old").unwrap();
        fs::write(fixture.paths.install_dir.join("settings.json"), b"settings").unwrap();
        registry::write_string(&fixture.paths.uninstall_key, "DisplayVersion", "0.9.0").unwrap();

        let payload = base_payload(b"new");
        let code = run_with(
            &payload,
            &options(false),
            &fixture.paths,
            v(1, 0, 0),
            |_, _| Ok(()),
            |_, _| unreachable!(),
        );
        assert_eq!(code, EXIT_SUCCESS);
        assert_eq!(fs::read(fixture.paths.exe()).unwrap(), b"new");
        assert_eq!(
            fs::read(fixture.paths.install_dir.join("settings.json")).unwrap(),
            b"settings"
        );
        assert_eq!(
            registry::read_string(&fixture.paths.uninstall_key, "DisplayVersion").unwrap(),
            Some("1.0.0".to_owned())
        );
    }

    #[test]
    fn equal_version_update_is_a_noop() {
        let fixture = Fixture::new("noop");
        fs::create_dir_all(&fixture.paths.install_dir).unwrap();
        fs::write(fixture.paths.exe(), b"original").unwrap();
        registry::write_string(&fixture.paths.uninstall_key, "DisplayVersion", "1.0.0").unwrap();

        let payload = base_payload(b"replacement");
        let code = run_with(
            &payload,
            &options(true),
            &fixture.paths,
            v(1, 0, 0),
            |_, _| panic!("verification must not run"),
            |_, _| panic!("Clip Studio must not run"),
        );
        assert_eq!(code, EXIT_SUCCESS);
        assert_eq!(fs::read(fixture.paths.exe()).unwrap(), b"original");
    }

    #[test]
    fn downgrade_is_refused() {
        let fixture = Fixture::new("downgrade");
        fs::create_dir_all(&fixture.paths.install_dir).unwrap();
        fs::write(fixture.paths.exe(), b"newer").unwrap();
        registry::write_string(&fixture.paths.uninstall_key, "DisplayVersion", "2.0.0").unwrap();

        let payload = base_payload(b"older");
        let code = run_with(
            &payload,
            &options(false),
            &fixture.paths,
            v(1, 0, 0),
            |_, _| panic!("verification must not run"),
            |_, _| panic!("Clip Studio must not run"),
        );
        assert_eq!(code, EXIT_DOWNGRADE);
        assert_eq!(fs::read(fixture.paths.exe()).unwrap(), b"newer");
    }

    #[test]
    fn failed_verification_rolls_back_files_and_registry() {
        let fixture = Fixture::new("rollback");
        fs::create_dir_all(&fixture.paths.install_dir).unwrap();
        fs::write(fixture.paths.exe(), b"previous").unwrap();
        registry::write_string(&fixture.paths.uninstall_key, "DisplayVersion", "0.9.0").unwrap();
        registry::write_string(&fixture.paths.run_key, "NoiseToggle", "previous run").unwrap();

        let payload = base_payload(b"new build");
        let package = Package::parse(&payload).unwrap();
        let result = install_noise_toggle(&package, &fixture.paths, v(1, 0, 0), None, |_, _| {
            Err(verification_error("simulated --version failure"))
        });
        assert!(result.is_err());
        assert_eq!(fs::read(fixture.paths.exe()).unwrap(), b"previous");
        assert_eq!(
            registry::read_string(&fixture.paths.uninstall_key, "DisplayVersion").unwrap(),
            Some("0.9.0".to_owned())
        );
        assert_eq!(
            registry::read_string(&fixture.paths.run_key, "NoiseToggle").unwrap(),
            Some("previous run".to_owned())
        );
        let leftovers: Vec<_> = fs::read_dir(&fixture.paths.install_dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".noisetoggle-")
            })
            .collect();
        assert!(leftovers.is_empty(), "leftovers: {leftovers:?}");
    }

    #[test]
    fn silent_without_clip_studio_skips_the_component_and_records_the_decline() {
        let fixture = Fixture::new("without-clip");
        let payload = combined_payload(b"noise toggle", b"clip setup bytes");
        let mut options = options(false);
        options.clip_studio = Some(false);
        let code = run_with(
            &payload,
            &options,
            &fixture.paths,
            v(1, 0, 0),
            |_, _| Ok(()),
            |_, _| panic!("--without-clip-studio must not run the component"),
        );
        assert_eq!(code, EXIT_SUCCESS);
        assert_eq!(
            registry::read_dword(&fixture.paths.uninstall_key, "ClipStudioDeclined").unwrap(),
            Some(1)
        );
    }

    #[test]
    fn silent_with_clip_studio_overrides_a_previous_decline() {
        let fixture = Fixture::new("with-clip");
        registry::write_dword(&fixture.paths.uninstall_key, "ClipStudioDeclined", 1).unwrap();
        let payload = combined_payload(b"noise toggle", b"clip setup bytes");
        let mut options = options(false);
        options.clip_studio = Some(true);
        let called = AtomicBool::new(false);
        let code = run_with(
            &payload,
            &options,
            &fixture.paths,
            v(1, 0, 0),
            |_, _| Ok(()),
            |_, _| {
                called.store(true, AtomicOrdering::SeqCst);
                Ok(())
            },
        );
        assert_eq!(code, EXIT_SUCCESS);
        assert!(called.load(AtomicOrdering::SeqCst));
        assert_eq!(
            registry::read_dword(&fixture.paths.uninstall_key, "ClipStudioDeclined").unwrap(),
            Some(0)
        );
    }

    #[test]
    fn combined_silent_install_runs_clip_studio_and_records_the_choice() {
        let fixture = Fixture::new("combined");
        let payload = combined_payload(b"noise toggle", b"clip setup bytes");
        let called = AtomicBool::new(false);
        let code = run_with(
            &payload,
            &options(false),
            &fixture.paths,
            v(1, 0, 0),
            |_, _| Ok(()),
            |_, _| {
                called.store(true, AtomicOrdering::SeqCst);
                Ok(())
            },
        );
        assert_eq!(code, EXIT_SUCCESS);
        assert!(called.load(AtomicOrdering::SeqCst));
        assert_eq!(
            registry::read_dword(&fixture.paths.uninstall_key, "ClipStudioDeclined").unwrap(),
            Some(0)
        );
    }

    #[test]
    fn combined_install_skips_clip_studio_when_already_installed() {
        let fixture = Fixture::new("already");
        let clip_dir = fixture.root.join("clip-studio");
        fs::create_dir_all(&clip_dir).unwrap();
        fs::write(clip_dir.join("NoiseToggleClipStudio.exe"), b"clip").unwrap();
        registry::write_string(
            &fixture.paths.clip_uninstall_key,
            "InstallLocation",
            &clip_dir.display().to_string(),
        )
        .unwrap();
        registry::write_string(&fixture.paths.clip_uninstall_key, "DisplayVersion", "2.0.0")
            .unwrap();

        let payload = combined_payload(b"noise toggle", b"clip setup bytes");
        let code = run_with(
            &payload,
            &options(false),
            &fixture.paths,
            v(1, 0, 0),
            |_, _| Ok(()),
            |_, _| panic!("a newer Clip Studio must never be replaced"),
        );
        assert_eq!(code, EXIT_SUCCESS);
        assert_eq!(
            registry::read_dword(&fixture.paths.uninstall_key, "ClipStudioDeclined").unwrap(),
            None
        );
    }

    #[test]
    fn previous_decline_cleans_the_legacy_layout_and_keeps_data() {
        let fixture = Fixture::new("declined");
        let media = fixture.paths.install_dir.join("media");
        fs::create_dir_all(&media).unwrap();
        let legacy_exe = fixture
            .paths
            .install_dir
            .join(crate::bundle::CLIP_STUDIO_EXE);
        fs::write(&legacy_exe, b"legacy clip").unwrap();
        let notice = media.join("THIRD_PARTY_NOTICES.md");
        fs::write(&notice, b"legacy notice").unwrap();
        let clip_shortcut = fixture
            .paths
            .programs_dir
            .join("NoiseToggle Clip Studio.lnk");
        fs::write(&clip_shortcut, b"shortcut").unwrap();
        // User data must survive.
        let data = fixture
            .root
            .join("appdata")
            .join("NoiseToggle")
            .join("ClipStudio");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("studio.sqlite3"), b"irreplaceable").unwrap();
        registry::write_dword(&fixture.paths.uninstall_key, "ClipStudioDeclined", 1).unwrap();

        let payload = combined_payload(b"noise toggle", b"clip setup bytes");
        let code = run_with(
            &payload,
            &options(false),
            &fixture.paths,
            v(1, 0, 0),
            |_, _| Ok(()),
            |_, _| panic!("declined component must not run"),
        );
        assert_eq!(code, EXIT_SUCCESS);
        assert!(!legacy_exe.exists());
        assert!(!notice.exists());
        assert!(!clip_shortcut.exists());
        assert_eq!(
            fs::read(data.join("studio.sqlite3")).unwrap(),
            b"irreplaceable"
        );
        assert_eq!(
            registry::read_dword(&fixture.paths.uninstall_key, "ClipStudioDeclined").unwrap(),
            Some(1)
        );
    }

    #[test]
    fn kept_component_imports_legacy_media_and_removes_legacy_files() {
        let fixture = Fixture::new("kept");
        let media = fixture.paths.install_dir.join("media");
        fs::create_dir_all(&media).unwrap();
        let legacy_exe = fixture
            .paths
            .install_dir
            .join(crate::bundle::CLIP_STUDIO_EXE);
        fs::write(&legacy_exe, b"legacy clip").unwrap();
        let notice = media.join("THIRD_PARTY_NOTICES.md");
        fs::write(&notice, b"legacy notice").unwrap();
        let clip_shortcut = fixture
            .paths
            .programs_dir
            .join("NoiseToggle Clip Studio.lnk");
        fs::write(&clip_shortcut, b"shortcut").unwrap();

        let payload = combined_payload(b"noise toggle", b"clip setup bytes");
        let called = AtomicBool::new(false);
        let saw_legacy = AtomicBool::new(false);
        let code = run_with(
            &payload,
            &options(false),
            &fixture.paths,
            v(1, 0, 0),
            |_, _| Ok(()),
            |_, legacy| {
                called.store(true, AtomicOrdering::SeqCst);
                saw_legacy.store(
                    legacy == Some(fixture.paths.install_dir.as_path()),
                    AtomicOrdering::SeqCst,
                );
                Ok(())
            },
        );
        assert_eq!(code, EXIT_SUCCESS);
        assert!(called.load(AtomicOrdering::SeqCst));
        assert!(saw_legacy.load(AtomicOrdering::SeqCst));
        assert!(!legacy_exe.exists());
        assert!(!notice.exists());
        // The standalone setup rewrote this shortcut; setup must not delete it.
        assert!(clip_shortcut.exists());
    }

    #[test]
    fn update_mode_never_touches_legacy_clip_studio_files() {
        let fixture = Fixture::new("update-legacy");
        let media = fixture.paths.install_dir.join("media");
        fs::create_dir_all(&media).unwrap();
        let legacy_exe = fixture
            .paths
            .install_dir
            .join(crate::bundle::CLIP_STUDIO_EXE);
        fs::write(&legacy_exe, b"legacy clip").unwrap();
        fs::write(media.join("THIRD_PARTY_NOTICES.md"), b"legacy notice").unwrap();

        let payload = combined_payload(b"noise toggle", b"clip setup bytes");
        let code = run_with(
            &payload,
            &options(true),
            &fixture.paths,
            v(1, 0, 0),
            |_, _| Ok(()),
            |_, _| panic!("update mode must not run Clip Studio"),
        );
        assert_eq!(code, EXIT_SUCCESS);
        assert!(legacy_exe.exists());
        assert!(media.join("THIRD_PARTY_NOTICES.md").exists());
    }

    #[test]
    fn run_key_is_kept_only_when_it_already_points_into_the_install_dir() {
        let fixture = Fixture::new("run-key");
        fs::create_dir_all(&fixture.paths.install_dir).unwrap();
        let old = fixture.paths.install_dir.join("NoiseToggle.exe");
        registry::write_string(
            &fixture.paths.run_key,
            "NoiseToggle",
            &format!("\"{}\" --minimized", old.display()),
        )
        .unwrap();

        let payload = base_payload(b"app");
        let code = run_with(
            &payload,
            &options(false),
            &fixture.paths,
            v(1, 0, 0),
            |_, _| Ok(()),
            |_, _| unreachable!(),
        );
        assert_eq!(code, EXIT_SUCCESS);
        assert_eq!(
            registry::read_string(&fixture.paths.run_key, "NoiseToggle").unwrap(),
            Some(format!("\"{}\"", fixture.paths.exe().display()))
        );

        // A Run value pointing elsewhere is left alone.
        registry::write_string(&fixture.paths.run_key, "NoiseToggle", r"D:\Other\app.exe").unwrap();
        let code = run_with(
            &base_payload(b"app2"),
            &options(false),
            &fixture.paths,
            v(1, 0, 1),
            |_, _| Ok(()),
            |_, _| unreachable!(),
        );
        assert_eq!(code, EXIT_SUCCESS);
        assert_eq!(
            registry::read_string(&fixture.paths.run_key, "NoiseToggle").unwrap(),
            Some(r"D:\Other\app.exe".to_owned())
        );
    }

    #[test]
    fn run_key_is_never_created() {
        let fixture = Fixture::new("run-key-create");
        let payload = base_payload(b"app");
        let code = run_with(
            &payload,
            &options(false),
            &fixture.paths,
            v(1, 0, 0),
            |_, _| Ok(()),
            |_, _| unreachable!(),
        );
        assert_eq!(code, EXIT_SUCCESS);
        assert_eq!(
            registry::read_string(&fixture.paths.run_key, "NoiseToggle").unwrap(),
            None
        );
    }

    #[cfg(windows)]
    #[test]
    fn native_process_path_lookup_ignores_a_portable_copy() {
        use std::process::{Child, Command, Stdio};
        use std::time::{Duration, Instant};

        struct ChildGuard(Option<Child>);
        impl Drop for ChildGuard {
            fn drop(&mut self) {
                if let Some(mut child) = self.0.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }

        fn spawn_ping(executable: &Path) -> Child {
            use std::os::windows::process::CommandExt;
            Command::new(executable)
                .args(["-n", "60", "127.0.0.1"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(0x0800_0000)
                .spawn()
                .expect("launch disposable process")
        }

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "NoiseToggle installer process test {}-{nonce}",
            std::process::id()
        ));
        let install_dir = root.join("install");
        let portable_dir = root.join("portable");
        fs::create_dir_all(&install_dir).unwrap();
        fs::create_dir_all(&portable_dir).unwrap();

        let source = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .expect("find the Windows directory")
            .join("System32")
            .join("ping.exe");
        let installed = install_dir.join("NoiseToggle.exe");
        let portable = portable_dir.join("NoiseToggle.exe");
        fs::copy(&source, &installed).unwrap();
        fs::copy(&source, &portable).unwrap();

        let installed = ChildGuard(Some(spawn_ping(&installed)));
        let portable = ChildGuard(Some(spawn_ping(&portable)));
        let installed_pid = installed.0.as_ref().unwrap().id();
        let portable_pid = portable.0.as_ref().unwrap().id();

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let listed = processes::list_processes().unwrap();
            if listed.iter().any(|process| process.pid == installed_pid)
                && listed.iter().any(|process| process.pid == portable_pid)
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "disposable processes did not start"
            );
            std::thread::sleep(Duration::from_millis(25));
        }

        assert_eq!(
            list_matching_processes(&install_dir.join("NoiseToggle.exe")).unwrap(),
            vec![installed_pid]
        );
        drop(installed);
        drop(portable);
        let _ = fs::remove_dir_all(root);
    }
}
