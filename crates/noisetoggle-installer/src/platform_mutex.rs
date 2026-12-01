//! Single-instance setup mutex.

use std::io;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, HANDLE, SetLastError,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::PCWSTR;

pub struct SetupMutex(HANDLE);

impl SetupMutex {
    /// Returns `Ok(None)` when another setup process already owns the mutex.
    pub fn acquire(name: &str) -> io::Result<Option<Self>> {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe { SetLastError(ERROR_SUCCESS) };
        let handle = unsafe { CreateMutexW(None, true, PCWSTR::from_raw(wide.as_ptr())) }
            .map_err(|error| io::Error::other(error.message().to_string()))?;
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Ok(None);
        }
        Ok(Some(Self(handle)))
    }
}

impl Drop for SetupMutex {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
