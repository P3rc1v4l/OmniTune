//! Locations resolved through the Windows API. Never through environment variables: an elevated
//! process inherits variables the unprivileged user can set.
use std::path::PathBuf;

use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetSystemWindowsDirectoryW};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_LocalAppData, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Videos, FOLDERID_ProgramData, FOLDERID_ProgramFiles,
    FOLDERID_ProgramFilesX86, FOLDERID_Programs, FOLDERID_CommonPrograms, FOLDERID_PublicDesktop,
    FOLDERID_RoamingAppData, FOLDERID_Startup, FOLDERID_CommonStartup, FOLDERID_Profile,
    KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};
use windows::core::GUID;

fn known(id: &GUID) -> PathBuf {
    // SAFETY: the returned pointer is a NUL terminated string owned by us and freed below.
    unsafe {
        match SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) {
            Ok(p) => {
                let s = p.to_string().unwrap_or_default();
                windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
                PathBuf::from(s)
            }
            Err(_) => PathBuf::new(),
        }
    }
}

macro_rules! folder {
    ($($name:ident => $id:ident),* $(,)?) => {
        $(pub fn $name() -> PathBuf { known(&$id) })*
    };
}
folder!(
    program_data => FOLDERID_ProgramData,
    program_files => FOLDERID_ProgramFiles,
    program_files_x86 => FOLDERID_ProgramFilesX86,
    local_app_data => FOLDERID_LocalAppData,
    roaming_app_data => FOLDERID_RoamingAppData,
    profile => FOLDERID_Profile,
    desktop => FOLDERID_Desktop,
    documents => FOLDERID_Documents,
    downloads => FOLDERID_Downloads,
    music => FOLDERID_Music,
    pictures => FOLDERID_Pictures,
    videos => FOLDERID_Videos,
    public_desktop => FOLDERID_PublicDesktop,
    start_menu => FOLDERID_Programs,
    common_start_menu => FOLDERID_CommonPrograms,
    user_startup => FOLDERID_Startup,
    common_startup => FOLDERID_CommonStartup,
);

fn from_buf(f: impl Fn(&mut [u16]) -> u32, fallback: &str) -> PathBuf {
    let mut buf = [0u16; 260];
    let n = f(&mut buf) as usize;
    if n == 0 || n >= buf.len() {
        PathBuf::from(fallback)
    } else {
        PathBuf::from(String::from_utf16_lossy(&buf[..n]))
    }
}

pub fn windows_dir() -> PathBuf {
    // SAFETY: writes at most buf.len() units.
    from_buf(|b| unsafe { GetSystemWindowsDirectoryW(Some(b)) }, r"C:\Windows")
}

pub fn system32() -> PathBuf {
    // SAFETY: as above.
    from_buf(|b| unsafe { GetSystemDirectoryW(Some(b)) }, r"C:\Windows\System32")
}

/// Absolute path of a tool in System32 (never searched through PATH).
pub fn tool(name: &str) -> PathBuf {
    system32().join(name)
}

/// Machine wide data, writable by administrators only (see [`crate::store::harden`]).
pub fn machine_data() -> PathBuf {
    program_data().join(omni_core::product::NAME)
}

/// Per user data (appearance, caches).
pub fn user_data() -> PathBuf {
    roaming_app_data().join(omni_core::product::NAME)
}

/// The winget execution alias: what a normal user can start (not the package folder itself).
pub fn user_winget() -> PathBuf {
    local_app_data().join(r"Microsoft\WindowsApps\winget.exe")
}

pub fn install_dir() -> PathBuf {
    program_files().join(omni_core::product::NAME)
}
