//! Native Windows product-version extraction from a file's version resource.
//!
//! Mirrors `FileVersionInfo.GetVersionInfo(path).ProductVersion`: the value is
//! read from `StringFileInfo` for the first `VarFileInfo\Translation` entry and
//! returned exactly as stored (no trimming, no guessed fallback).

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::core::PCWSTR;

const TRANSLATION: &str = "\\VarFileInfo\\Translation";

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Builds the `\StringFileInfo\llllcccc\ProductVersion` query block.
fn product_version_block(language: u16, code_page: u16) -> String {
    format!(
        "\\StringFileInfo\\{:04x}{:04x}\\ProductVersion",
        language, code_page
    )
}

fn last_error(context: &str) -> io::Error {
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(0) | None => io::Error::other(context.to_string()),
        _ => error,
    }
}

unsafe fn query(data: &[u8], sub_block: &[u16]) -> Option<(*const u8, u32)> {
    let mut pointer: *mut core::ffi::c_void = std::ptr::null_mut();
    let mut length: u32 = 0;
    let found = unsafe {
        VerQueryValueW(
            data.as_ptr() as *const core::ffi::c_void,
            PCWSTR(sub_block.as_ptr()),
            &mut pointer,
            &mut length,
        )
    };
    if !found.as_bool() || pointer.is_null() {
        None
    } else {
        Some((pointer as *const u8, length))
    }
}

pub fn product_version(path: &Path) -> io::Result<String> {
    let name = wide(path.as_os_str());
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(name.as_ptr()), None);
        if size == 0 {
            return Err(last_error("the file has no version information"));
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(name.as_ptr()), None, size, data.as_mut_ptr().cast())
            .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))?;
        let translation = wide(OsStr::new(TRANSLATION));
        let (pointer, _length) = query(&data, &translation)
            .filter(|&(_, length)| length >= 4)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "version resource has no \\VarFileInfo\\Translation table",
                )
            })?;
        let bytes = std::slice::from_raw_parts(pointer, 4);
        let language = u16::from_le_bytes([bytes[0], bytes[1]]);
        let code_page = u16::from_le_bytes([bytes[2], bytes[3]]);
        let sub_block = wide(OsStr::new(&product_version_block(language, code_page)));
        let (pointer, length) = query(&data, &sub_block).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "version resource has no ProductVersion string",
            )
        })?;
        let chars = std::slice::from_raw_parts(pointer as *const u16, length as usize);
        let end = chars.iter().position(|&c| c == 0).unwrap_or(chars.len());
        Ok(String::from_utf16_lossy(&chars[..end]))
    }
}

#[cfg(test)]
mod tests {
    use super::product_version_block;

    #[test]
    fn formats_translation_from_resource_table() {
        assert_eq!(
            product_version_block(0x0409, 0x04b0),
            "\\StringFileInfo\\040904b0\\ProductVersion"
        );
    }

    #[test]
    fn zero_pads_language_and_code_page() {
        assert_eq!(
            product_version_block(0x0000, 0x0000),
            "\\StringFileInfo\\00000000\\ProductVersion"
        );
        assert_eq!(
            product_version_block(0x0807, 0x04e4),
            "\\StringFileInfo\\080704e4\\ProductVersion"
        );
    }
}
