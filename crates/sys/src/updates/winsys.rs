//! Pre-flight checks, run lock, restore point, registry helpers, running processes.
use std::fs::{File, OpenOptions};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use omni_core::settings::MachineSettings;
use omni_core::{Ctx, Level, Outcome, Status, Text, t};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Restore::{
    BEGIN_SYSTEM_CHANGE, END_SYSTEM_CHANGE, MODIFY_SETTINGS, RESTOREPOINTINFOW, STATEMGRSTATUS,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::{
    QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};
use windows::core::{BOOL, PCWSTR, PWSTR, s, w};
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

use crate::{paths, store};

/// Battery percentage that blocks the run, if any.
fn battery_blocks(on_ac: u8, percent: u8, minimum: u8) -> Option<u8> {
    // AC state 0 = on battery; percent 255 = unknown / no battery.
    (on_ac == 0 && percent <= 100 && percent < minimum).then_some(percent)
}

fn free_space_gb(dir: &Path) -> Option<u64> {
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0u64;
    // SAFETY: NUL terminated path and a valid out pointer.
    unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free), None, None).ok()? };
    Some(free >> 30)
}

/// A reason not to start, or `None`. Low disk space only warns.
pub fn preflight(ctx: &Ctx, settings: &MachineSettings) -> Option<Text> {
    let mut power = SYSTEM_POWER_STATUS::default();
    // SAFETY: valid out structure.
    if unsafe { GetSystemPowerStatus(&mut power) }.is_ok()
        && let Some(p) = battery_blocks(
            power.ACLineStatus,
            power.BatteryLifePercent,
            settings.min_battery_percent,
        )
    {
        return Some(t!(
            "Akku bei {p} % ohne Netzteil, bitte Ladegerät anschließen",
            "Battery at {p}% and not charging, please plug in"
        ));
    }
    let online = super::http::get_text(
        "http://www.msftconnecttest.com/connecttest.txt",
        false,
        Duration::from_secs(10),
    )
    .is_ok_and(|body| body.contains("Microsoft Connect Test"));
    if !online {
        return Some(t!("keine Internetverbindung", "no internet connection"));
    }
    if let Some(free) = free_space_gb(&paths::windows_dir())
        && free < u64::from(settings.min_free_space_gb)
    {
        ctx.log(
            Level::Warn,
            t!(
                "Nur noch {free} GB auf dem Systemlaufwerk frei",
                "Only {free} GB free on the system drive"
            ),
        );
    }
    None
}

/// Held while updates are installed. A lock file in the admin only folder: normal users cannot
/// hold it, and Windows releases it when the process dies.
pub struct RunLock(#[allow(dead_code)] File);

impl RunLock {
    pub fn acquire() -> Result<Self, Text> {
        let dir = paths::machine_data();
        let failed = |e: std::io::Error| {
            t!("Datenordner nicht nutzbar: {e}", "Data folder cannot be used: {e}")
        };
        store::harden(&dir).map_err(failed)?;
        match OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(dir.join("run.lock"))
        {
            Ok(f) => Ok(Self(f)),
            // 32 = sharing violation, 33 = lock violation
            Err(e) if matches!(e.raw_os_error(), Some(32 | 33)) => {
                Err(t!("ein anderer Update-Lauf ist aktiv", "another update run is active"))
            }
            Err(e) => Err(failed(e)),
        }
    }
}

type SetRestorePoint =
    unsafe extern "system" fn(*const RESTOREPOINTINFOW, *mut STATEMGRSTATUS) -> BOOL;

/// SrClient.dll is missing on Windows Server, so it is loaded only when needed.
fn set_restore_point_function() -> Option<SetRestorePoint> {
    // SAFETY: loaded from System32 only; the export has the documented signature. The library
    // stays loaded for the lifetime of the process.
    unsafe {
        let library =
            LoadLibraryExW(w!("SrClient.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        let address = GetProcAddress(library, s!("SRSetRestorePointW"))?;
        Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, SetRestorePoint>(address))
    }
}

pub fn restore_point() -> Outcome {
    let title = t!("Wiederherstellungspunkt", "Restore point");
    let _com = super::wua::Com::init();
    let Some(set) = set_restore_point_function() else {
        let message = t!("auf diesem System nicht vorhanden", "not available on this system");
        return Outcome::new(title, Status::Skipped, message);
    };
    let mut description = [0u16; 256];
    for (to, from) in description.iter_mut().zip("OmniTune".encode_utf16()) {
        *to = from;
    }
    let mut info = RESTOREPOINTINFOW {
        dwEventType: BEGIN_SYSTEM_CHANGE,
        dwRestorePtType: MODIFY_SETTINGS,
        llSequenceNumber: 0,
        szDescription: description,
    };
    let mut status = STATEMGRSTATUS::default();
    // SAFETY: both structures are valid for the duration of the calls.
    let ok = unsafe { set(&info, &mut status) }.as_bool();
    if !ok {
        let code = { status.nStatus }.0;
        let message = t!(
            "nicht möglich, Fehler {code} (Computerschutz ausgeschaltet?)",
            "not possible, error {code} (system protection switched off?)"
        );
        return Outcome::new(title, Status::Skipped, message);
    }
    // Every begin needs its end.
    info.dwEventType = END_SYSTEM_CHANGE;
    info.llSequenceNumber = status.llSequenceNumber;
    // SAFETY: as above.
    let _ = unsafe { set(&info, &mut status) };
    Outcome::new(title, Status::Done, t!("erstellt", "created"))
}

/// True while a fullscreen game, presentation or other fullscreen app is running.
pub fn user_busy() -> bool {
    // SAFETY: only returns a value.
    unsafe { SHQueryUserNotificationState() }.is_ok_and(|s| {
        s == QUNS_BUSY || s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_PRESENTATION_MODE
    })
}

/// Full paths and names of the running processes (path empty when it cannot be queried).
pub fn processes() -> Vec<(String, PathBuf)> {
    let mut list = Vec::new();
    // SAFETY: the snapshot and process handles are closed, buffers have the passed sizes.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return list;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut next = Process32FirstW(snapshot, &mut entry);
        while next.is_ok() {
            let len = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            let mut path = PathBuf::new();
            if let Ok(process) =
                OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, entry.th32ProcessID)
            {
                let mut buf = [0u16; 1024];
                let mut size = buf.len() as u32;
                if QueryFullProcessImageNameW(
                    process,
                    PROCESS_NAME_WIN32,
                    PWSTR(buf.as_mut_ptr()),
                    &mut size,
                )
                .is_ok()
                {
                    path = PathBuf::from(String::from_utf16_lossy(&buf[..size as usize]));
                }
                let _ = CloseHandle(process);
            }
            list.push((name, path));
            next = Process32NextW(snapshot, &mut entry);
        }
        let _ = CloseHandle(snapshot);
    }
    list
}

/// Install folder from an uninstall entry. Broad folders are never "the program".
pub fn program_folder(install_location: &str, display_icon: &str) -> Option<String> {
    let clean = |s: &str| s.trim().trim_matches('"').trim_end_matches('\\').to_string();
    let mut folder = clean(install_location);
    if folder.is_empty() {
        let icon = clean(display_icon.split(',').next().unwrap_or(""));
        folder = icon.rsplit_once('\\').map(|(dir, _)| dir.to_string()).unwrap_or_default();
    }
    let lower = folder.to_lowercase();
    let tail = lower.get(2..).unwrap_or("");
    let broad = matches!(
        tail,
        "" | r"\windows" | r"\program files" | r"\program files (x86)" | r"\programdata"
    );
    (folder.chars().count() > 12 && !broad).then_some(folder)
}

/// Names of running processes that live inside one of the folders.
pub fn running_in(folders: &[String], processes: &[(String, PathBuf)]) -> Vec<String> {
    let prefixes: Vec<String> = folders.iter().map(|f| format!("{}\\", f.to_lowercase())).collect();
    let mut names: Vec<String> = processes
        .iter()
        .filter(|(_, path)| {
            let path = path.to_string_lossy().to_lowercase();
            prefixes.iter().any(|p| path.starts_with(p))
        })
        .map(|(name, _)| name.clone())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Running processes of the program with this display name (winget knows no process names).
pub fn processes_of(display_name: &str) -> Vec<String> {
    const PATHS: [&str; 2] = [
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
        r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
    ];
    let mut folders = Vec::new();
    for (root, path) in
        [(LOCAL_MACHINE, PATHS[0]), (LOCAL_MACHINE, PATHS[1]), (CURRENT_USER, PATHS[0])]
    {
        let Ok(key) = root.open(path) else { continue };
        let Ok(names) = key.keys() else { continue };
        for entry in names.filter_map(|n| key.open(n).ok()) {
            if entry.get_string("DisplayName").is_ok_and(|n| n == display_name)
                && let Some(folder) = program_folder(
                    &value(&entry, "InstallLocation"),
                    &value(&entry, "DisplayIcon"),
                )
            {
                folders.push(folder);
            }
        }
    }
    if folders.is_empty() {
        return Vec::new();
    }
    running_in(&folders, &processes())
}

/// String value or empty.
pub fn value(key: &Key, name: &str) -> String {
    key.get_string(name).unwrap_or_default()
}

pub fn machine_value(path: &str, name: &str) -> String {
    LOCAL_MACHINE.open(path).map(|k| value(&k, name)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery() {
        assert_eq!(battery_blocks(0, 30, 40), Some(30));
        assert_eq!(battery_blocks(1, 30, 40), None);
        assert_eq!(battery_blocks(0, 255, 40), None);
        assert_eq!(battery_blocks(0, 80, 40), None);
    }

    #[test]
    fn folders() {
        assert_eq!(
            program_folder("\"C:\\Program Files\\obs-studio\\\"", ""),
            Some(r"C:\Program Files\obs-studio".into())
        );
        assert_eq!(
            program_folder("", r"C:\Program Files\VideoLAN\VLC\vlc.exe,0"),
            Some(r"C:\Program Files\VideoLAN\VLC".into())
        );
        for broad in [r"C:\Program Files (x86)", r"C:\Windows", r"C:\ProgramData\", r"C:\a"] {
            assert_eq!(program_folder(broad, ""), None, "{broad}");
        }
    }

    #[test]
    fn processes_in_folder() {
        let procs = vec![
            ("obs64.exe".to_string(), PathBuf::from(r"C:\Program Files\obs-studio\bin\obs64.exe")),
            ("other.exe".to_string(), PathBuf::from(r"C:\Program Files\obs-studio2\other.exe")),
        ];
        let folders = vec![r"c:\program files\OBS-Studio".to_string()];
        assert_eq!(running_in(&folders, &procs), ["obs64.exe"]);
        assert!(processes().iter().any(|(_, p)| p.is_absolute()));
    }
}
