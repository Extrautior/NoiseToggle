use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use windows::Win32::Foundation::E_POINTER;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    FOLDERID_CommonStartMenu, FOLDERID_StartMenu, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};
use windows::core::{GUID, PWSTR, Result};

/// Environment variable that redirects the per-user data folders for an
/// isolated (measurement) run. When set to a non-empty directory, the app uses
/// `<dir>\Roaming` and `<dir>\Local` instead of the real Roaming/Local AppData
/// folders and skips the Windows startup registration and the Discord bridge
/// startup repair. Unset or empty keeps the normal profile paths.
pub const PROFILE_DIR_ENV: &str = "NOISETOGGLE_PROFILE_DIR";

/// The profile override root, or `None` when [`PROFILE_DIR_ENV`] is unset or
/// empty.
pub fn profile_root() -> Option<PathBuf> {
    let value = std::env::var_os(PROFILE_DIR_ENV)?;
    if value.is_empty() {
        return None;
    }
    Some(PathBuf::from(value))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KnownFolder {
    RoamingAppData,
    LocalAppData,
    ProgramFiles,
    ProgramData,
    Programs,
    CommonPrograms,
    Desktop,
    PublicDesktop,
    StartMenu,
    CommonStartMenu,
}

impl KnownFolder {
    fn guid(self) -> GUID {
        GUID::from_u128(match self {
            Self::RoamingAppData => 0x3EB685DB_65F9_4CF6_A03A_E3EF65729F3D,
            Self::LocalAppData => 0xF1B32785_6FBA_4FCF_9D55_7B8E7F157091,
            Self::ProgramFiles => 0x905E63B6_C1BF_494E_B29C_65B732D3D21A,
            Self::ProgramData => 0x62AB5D82_FDC1_4DC3_A9DD_070D1D495D97,
            Self::Programs => 0xA77F5D77_2E2B_44C3_A6A2_ABA601054A51,
            Self::CommonPrograms => 0x0139D44E_6AFE_49F2_8690_3DAFCAE6FFB8,
            Self::Desktop => 0xB4BFCC3A_DB2C_424C_B029_7FE99A87C641,
            Self::PublicDesktop => 0xC4AA340D_F20F_4863_AFEF_F87EF2E6BA25,
            Self::StartMenu => return FOLDERID_StartMenu,
            Self::CommonStartMenu => return FOLDERID_CommonStartMenu,
        })
    }
}

struct OwnedKnownFolderPath(PWSTR);

impl Drop for OwnedKnownFolderPath {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(Some(self.0.0 as *const _));
            }
        }
    }
}

pub fn locate(folder: KnownFolder) -> Result<PathBuf> {
    let guid = folder.guid();
    let owned =
        OwnedKnownFolderPath(unsafe { SHGetKnownFolderPath(&guid, KF_FLAG_DEFAULT, None)? });
    if owned.0.is_null() {
        return Err(windows::core::Error::from_hresult(E_POINTER));
    }

    let wide = unsafe {
        let mut len = 0usize;
        while *owned.0.0.add(len) != 0 {
            len += 1;
        }
        std::slice::from_raw_parts(owned.0.0, len)
    };

    Ok(PathBuf::from(OsString::from_wide(wide)))
}
