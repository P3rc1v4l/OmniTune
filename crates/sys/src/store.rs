//! Settings files and the protected data folder.
use std::fs;
use std::io::Write;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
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

/// Owner Administrators, no inheritance: SYSTEM and Administrators full, Users read and execute.
const SHARED: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";
/// The same without Users: they cannot even open (and thereby block) what lies in here.
const PRIVATE: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

/// Creates `dir` with a protected access list in the same step, so there is never a moment in
/// which a normal user can write into it.
fn create_protected(dir: &Path, sddl: &str) -> std::io::Result<()> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows::Win32::Storage::FileSystem::CreateDirectoryW;
    use windows::core::HSTRING;
    let failed = |e: windows::core::Error| std::io::Error::other(e.message());
    // SAFETY: the descriptor lives until LocalFree; all strings are NUL terminated.
    unsafe {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &HSTRING::from(sddl),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )
        .map_err(failed)?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let made = CreateDirectoryW(&HSTRING::from(dir.as_os_str()), Some(&attributes));
        LocalFree(Some(HLOCAL(descriptor.0)));
        made.map_err(failed)
    }
}

/// A folder nobody without administrator rights created, redirected or can write to.
fn trustworthy(dir: &Path) -> bool {
    dir.is_dir() && !is_reparse(dir) && !crate::programs::common::writable_by_users(dir)
}

fn ensure(dir: &Path, sddl: &str) -> std::io::Result<()> {
    if trustworthy(dir) {
        return Ok(());
    }
    if fs::symlink_metadata(dir).is_ok() {
        // Planted beforehand: whatever rights or links it carries, move it away as a whole.
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let mut aside = dir.as_os_str().to_owned();
        aside.push(format!(".untrusted-{stamp}"));
        fs::rename(dir, aside)?;
    }
    create_protected(dir, sddl)?;
    if trustworthy(dir) {
        Ok(())
    } else {
        Err(std::io::Error::other("data folder cannot be protected"))
    }
}

/// Makes sure `dir` is writable by administrators and SYSTEM only (users can read). Needs
/// administrator rights.
pub fn harden(dir: &Path) -> std::io::Result<()> {
    ensure(dir, SHARED)
}

/// The run lock, out of reach of normal users. Needs administrator rights.
pub fn lock_file() -> std::io::Result<std::path::PathBuf> {
    let data = paths::machine_data();
    harden(&data)?;
    let private = data.join("private");
    ensure(&private, PRIVATE)?;
    Ok(private.join("run.lock"))
}

/// This program runs from its protected place in Program Files. Only then may it be elevated: a
/// copy in a user folder could be swapped or given a planted DLL while the prompt is open.
pub fn is_installed_copy() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let inside = crate::programs::common::under(&exe, &paths::install_dir(), true);
    inside && !crate::programs::common::user_writable(&exe)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs administrator rights (the CI runner has them).
    #[test]
    fn harden_moves_a_planted_folder_aside() {
        if !is_elevated() {
            return;
        }
        let base = std::env::temp_dir().join(format!("omni-harden-{}", std::process::id()));
        let dir = base.join("data");
        fs::create_dir_all(dir.join("planted")).unwrap();
        let grant = [dir.to_str().unwrap(), "/grant", "*S-1-5-11:(OI)(CI)F"];
        let out = crate::proc::run(
            &paths::tool("icacls.exe"),
            &grant,
            std::time::Duration::from_secs(60),
            &omni_core::Cancel::default(),
            |_| {},
        );
        assert!(out.unwrap().ok());
        harden(&dir).unwrap();
        assert!(trustworthy(&dir));
        assert!(!dir.join("planted").exists());
        harden(&dir).unwrap();
        let _ = fs::remove_dir_all(&base);
    }
}
