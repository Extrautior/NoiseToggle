//! Elevated application-side runner for the NVIDIA Broadcast bridge commands.
//!
//! Mirrors upstream `BroadcastBridgeMaintenance` Install/Restore: installed and
//! version checks, clean-backup refusal/validation through the stage layer,
//! staged archive build, hard stop of Broadcast with a 900 ms settle, atomic
//! `ReplaceFileW` commit, and a detached hidden restart in the cleanup path.

use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use noisetoggle_core::maintenance_action::BroadcastBridgeMaintenanceAction as MaintenanceAction;
use noisetoggle_integrations::{
    broadcast_backup::sanitize_version,
    broadcast_stage::{PendingArchive, prepare_install_with_build_notice, prepare_restore},
};
use noisetoggle_platform::{
    com::ComApartment,
    file_version::product_version,
    known_folders::{KnownFolder, locate},
    process_wait::{terminate_process_tree, wait_for_exit},
    processes::list_processes,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{IShellDispatch2, Shell};
use windows::core::BSTR;

const PROCESS_NAME: &str = "NVIDIA Broadcast";
const EXECUTABLE_NAME: &str = "NVIDIA Broadcast.exe";
const EXIT_TIMEOUT_MS: u32 = 5_000;
const SETTLE: Duration = Duration::from_millis(900);

/// Runs maintenance, forwarding the original upstream progress strings, and
/// returns the upstream completion message.
pub fn run_with_progress<F>(action: MaintenanceAction, mut progress: F) -> Result<String, String>
where
    F: FnMut(&str),
{
    assert_installed()?;
    let version = installed_version()?;
    match action {
        MaintenanceAction::Install => install(&version, &mut progress),
        MaintenanceAction::Restore => restore(&version, &mut progress),
    }
}

fn install<F: FnMut(&str)>(version: &str, progress: &mut F) -> Result<String, String> {
    progress("Checking NVIDIA Broadcast and its clean backup...");
    let pending =
        prepare_install_with_build_notice(&target_archive(), &resources_dir(), version, || {
            progress("Building the native bridge archive...")
        })
        .map_err(|error| error.to_string())?;

    progress("Restarting NVIDIA Broadcast with the bridge...");
    let backup = pending.backup().to_path_buf();
    replace_and_restart(pending)?;

    Ok(format!(
        "NoiseToggle NVIDIA Broadcast bridge v7 was installed for NVIDIA Broadcast {version}.\r\n\r\nClean backup:\r\n{}",
        backup.display(),
    ))
}

fn restore<F: FnMut(&str)>(version: &str, progress: &mut F) -> Result<String, String> {
    progress("Validating the clean NVIDIA Broadcast backup...");
    let pending = prepare_restore(&target_archive(), &resources_dir(), version)
        .map_err(|error| error.to_string())?;

    progress("Restoring and restarting NVIDIA Broadcast...");
    let backup = pending.backup().to_path_buf();
    replace_and_restart(pending)?;

    Ok(format!(
        "NVIDIA Broadcast {version} was restored from its clean NoiseToggle backup.\r\n\r\nClean backup:\r\n{}",
        backup.display(),
    ))
}

/// Stop, settle, atomically replace, then always attempt the detached restart.
/// A staged archive that is never committed is removed by `PendingArchive`'s
/// `Drop`, so a refusal or stop failure leaves the target untouched.
fn replace_and_restart(pending: PendingArchive) -> Result<(), String> {
    stop_broadcast()?;
    thread::sleep(SETTLE);
    let replaced = pending.commit().map_err(|error| error.to_string());
    let restarted = start_broadcast();
    replaced.and(restarted)
}

fn stop_broadcast() -> Result<(), String> {
    for process in list_processes().map_err(|error| error.to_string())? {
        if !process.name.eq_ignore_ascii_case(PROCESS_NAME) {
            continue;
        }
        let terminated = terminate_process_tree(process.pid);
        match wait_for_exit(process.pid, EXIT_TIMEOUT_MS) {
            Ok(true) => continue,
            Err(error) if error.raw_os_error() == Some(87) => continue,
            _ => terminated.map_err(|error| error.to_string())?,
        }
    }
    Ok(())
}

fn start_broadcast() -> Result<(), String> {
    let executable = executable();
    if !executable.is_file() {
        return Ok(());
    }
    let _com =
        ComApartment::initialize(COINIT_APARTMENTTHREADED).map_err(|error| error.to_string())?;
    let shell: IShellDispatch2 =
        unsafe { CoCreateInstance(&Shell, None, CLSCTX_ALL) }.map_err(|error| error.to_string())?;
    unsafe {
        shell.ShellExecute(
            &BSTR::from(executable.to_string_lossy().as_ref()),
            &VARIANT::from("--launch-hidden"),
            &VARIANT::from(broadcast_directory().to_string_lossy().as_ref()),
            &VARIANT::from("open"),
            &VARIANT::from(0i32),
        )
    }
    .map_err(|error| error.to_string())
}

fn assert_installed() -> Result<(), String> {
    if !target_archive().is_file() || !executable().is_file() {
        return Err(format!(
            "NVIDIA Broadcast was not found at {}.",
            broadcast_directory().display()
        ));
    }
    Ok(())
}

fn installed_version() -> Result<String, String> {
    let version = product_version(&executable())
        .map_err(|_| "Could not detect the installed NVIDIA Broadcast version.".to_string())?;
    if version.trim().is_empty() {
        return Err("Could not detect the installed NVIDIA Broadcast version.".to_string());
    }
    Ok(sanitize_version(&version))
}

fn broadcast_directory() -> PathBuf {
    let program_files = locate(KnownFolder::ProgramFiles)
        .ok()
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    program_files
        .join("NVIDIA Corporation")
        .join("NVIDIA Broadcast")
}

fn resources_dir() -> PathBuf {
    broadcast_directory().join("resources")
}

fn executable() -> PathBuf {
    broadcast_directory().join(EXECUTABLE_NAME)
}

fn target_archive() -> PathBuf {
    resources_dir().join("app.asar")
}
