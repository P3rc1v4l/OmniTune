//! Settings files and the protected data folder.
use std::fs;
use std::io::Write;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::time::Duration;

use omni_core::Cancel;
use omni_core::settings::{MachineSettings, UserSettings};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::paths;

const REPARSE: u32 = 0x400;

pub fn is_reparse(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_attributes() & REPARSE != 0)
}

pub fn read_json<T: DeserializeOwned + Default>(path: &Path) -> T {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(b.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&b)).ok())
        .unwrap_or_default()
}

/// Write to a temporary file, then rename over the target.
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(value)?)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
}

pub fn user_settings() -> UserSettings {
    read_json(&paths::user_data().join("settings.json"))
}

pub fn save_user_settings(s: &UserSettings) -> std::io::Result<()> {
    write_json(&paths::user_data().join("settings.json"), s)
}

pub fn machine_settings() -> MachineSettings {
    read_json::<MachineSettings>(&paths::machine_data().join("machine.json")).sanitized()
}

/// Needs administrator rights.
pub fn save_machine_settings(s: &MachineSettings) -> std::io::Result<()> {
    harden(&paths::machine_data())?;
    write_json(&paths::machine_data().join("machine.json"), &s.clone().sanitized())
}

/// Creates `dir` so that only administrators and SYSTEM can write and users can read. A folder or
/// link planted beforehand by a normal user is taken over or removed. Needs administrator rights.
pub fn harden(dir: &Path) -> std::io::Result<()> {
    if is_reparse(dir) {
        fs::remove_dir(dir).or_else(|_| fs::remove_file(dir))?;
    }
    fs::create_dir_all(dir)?;
    let icacls = paths::tool("icacls.exe");
    let target = dir.to_string_lossy().into_owned();
    let run = |args: &[&str]| -> std::io::Result<()> {
        let out = crate::proc::run(&icacls, args, Duration::from_secs(120), &Cancel::default(), |_| {})?;
        if out.ok() {
            Ok(())
        } else {
            Err(std::io::Error::other(format!("icacls: {}", out.last_line())))
        }
    };
    run(&[&target, "/setowner", "*S-1-5-32-544", "/T", "/L", "/C", "/Q"])?;
    run(&[
        &target,
        "/inheritance:r",
        "/grant:r",
        "*S-1-5-32-544:(OI)(CI)F",
        "*S-1-5-18:(OI)(CI)F",
        "*S-1-5-32-545:(OI)(CI)RX",
        "/L",
        "/Q",
    ])?;
    // Children lose whatever explicit rights they had and inherit from the folder.
    if fs::read_dir(dir)?.next().is_some() {
        run(&[&format!("{target}\\*"), "/reset", "/T", "/L", "/C", "/Q"])?;
    }
    Ok(())
}

/// Whether this process runs with administrator rights.
pub fn is_elevated() -> bool {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    // SAFETY: token handle is closed; the output buffer matches the requested class.
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut info = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut info as *mut TOKEN_ELEVATION).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        let _ = CloseHandle(token);
        ok.is_ok() && info.TokenIsElevated != 0
    }
}

/// Windows display language, reduced to the two the app speaks.
pub fn system_language() -> omni_core::Lang {
    // SAFETY: no arguments, returns a language id.
    let id = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    if id & 0x3ff == 0x07 { omni_core::Lang::De } else { omni_core::Lang::En }
}

/// A full screen game, video or presentation is running: unattended work has to wait.
pub fn user_is_busy() -> bool {
    use windows::Win32::UI::Shell::{
        QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
        SHQueryUserNotificationState,
    };
    // SAFETY: no arguments, returns a state value.
    unsafe { SHQueryUserNotificationState() }.is_ok_and(|state| {
        [QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN, QUNS_PRESENTATION_MODE].contains(&state)
    })
}
