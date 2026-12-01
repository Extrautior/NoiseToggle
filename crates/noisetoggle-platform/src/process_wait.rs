//! Native Windows process wait and termination adapter.

#![cfg(windows)]

use std::io;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, HANDLE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};

use crate::processes::process_tree;

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn invalid_pid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "invalid process id")
}

fn open_process(
    access: windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS,
    pid: u32,
) -> io::Result<OwnedHandle> {
    unsafe { OpenProcess(access, false, pid) }
        .map(OwnedHandle)
        .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))
}

/// Waits for `pid` to exit. Returns `Ok(true)` when the process exits,
/// `Ok(false)` when the timeout expires.
pub fn wait_for_exit(pid: u32, timeout_ms: u32) -> io::Result<bool> {
    if pid == 0 {
        return Err(invalid_pid());
    }

    let process = open_process(PROCESS_SYNCHRONIZE, pid)?;

    match unsafe { WaitForSingleObject(process.0, timeout_ms) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        WAIT_FAILED => Err(io::Error::last_os_error()),
        _ => Err(io::Error::other("unexpected process wait result")),
    }
}

fn terminate_one(process: &OwnedHandle) -> io::Result<()> {
    if let Err(error) = unsafe { TerminateProcess(process.0, 1) }
        && unsafe { WaitForSingleObject(process.0, 0) } != WAIT_OBJECT_0
    {
        return Err(io::Error::other(error));
    }
    Ok(())
}

fn open_running_process(pid: u32) -> io::Result<Option<OwnedHandle>> {
    match open_process(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, pid) {
        Ok(process) => Ok(Some(process)),
        Err(error) if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER.0 as i32) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Terminates only the supplied process root and its descendants.
pub fn terminate_process_tree(pid: u32) -> io::Result<()> {
    if pid == 0 {
        return Err(invalid_pid());
    }

    let Some(root) = open_running_process(pid)? else {
        return Ok(());
    };
    let mut error = None;
    for descendant in process_tree(pid)
        .into_iter()
        .filter(|id| *id != 0 && *id != pid)
    {
        let result = open_running_process(descendant)
            .and_then(|process| process.as_ref().map_or(Ok(()), terminate_one));
        if let Err(failure) = result {
            error.get_or_insert(failure);
        }
    }
    terminate_one(&root)?;
    error.map_or(Ok(()), Err)
}
