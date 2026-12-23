//! Small Windows calls the cleanup needs: running processes, services, privileges, recycle bin.
use std::collections::HashSet;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, ERROR_NOT_ALL_ASSIGNED, GetLastError, HANDLE, LUID};
use windows::Win32::Security::{
    AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_PRIVILEGES_ATTRIBUTES, TOKEN_QUERY,
};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Services::{
    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
    SC_HANDLE, SC_MANAGER_CONNECT, SERVICE_CONTROL_STOP, SERVICE_QUERY_STATUS, SERVICE_RUNNING,
    SERVICE_START, SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE, SERVICE_STOP, SERVICE_STOPPED,
    StartServiceW,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::{
    SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND, SHEmptyRecycleBinW, SHQUERYRBINFO,
    SHQueryRecycleBinW,
};
use windows::core::{PCWSTR, PWSTR, w};
use windows_registry::LOCAL_MACHINE;

use super::walk::Keep;

/// Id and lower case executable name of all processes; `None` when they cannot be listed.
fn processes() -> Option<Vec<(u32, String)>> {
    // SAFETY: the snapshot handle is closed below; the entry carries its own size.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut list = Vec::new();
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let len = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
            list.push((entry.th32ProcessID, name));
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
        (!list.is_empty()).then_some(list)
    }
}

pub fn running_processes() -> Option<HashSet<String>> {
    Some(processes()?.into_iter().map(|p| p.1).collect())
}

fn process_ids() -> Option<Vec<u32>> {
    Some(processes()?.into_iter().map(|p| p.0).collect())
}

/// Full paths in `PendingFileRenameOperations`: pairs of source and target, where an empty target
/// means "delete". The value contains empty strings, so it is no regular multi string.
fn pending_paths(data: &[u8]) -> Vec<String> {
    let units: Vec<u16> =
        data.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    units
        .split(|u| *u == 0)
        .filter(|s| !s.is_empty())
        .map(|s| {
            let s = String::from_utf16_lossy(s);
            let s = s.trim_start_matches(['!', '*', '1', '2']);
            s.strip_prefix(r"\??\").unwrap_or(s).to_string()
        })
        .collect()
}

/// Lower case path without 8.3 short names; for a missing file at least its folder is resolved.
fn long_form(path: &str) -> String {
    let path = Path::new(path);
    let full = std::fs::canonicalize(path).ok().or_else(|| {
        Some(std::fs::canonicalize(path.parent()?).ok()?.join(path.file_name()?))
    });
    let full = full.unwrap_or_else(|| path.to_path_buf());
    full.to_string_lossy().trim_start_matches(r"\\?\").to_lowercase()
}

/// Programs that are running and files a pending installation replaces at the next start.
pub fn needed_files() -> Keep {
    let mut keep = Keep::default();
    match LOCAL_MACHINE.open(r"SYSTEM\CurrentControlSet\Control\Session Manager") {
        Ok(key) => {
            for name in ["PendingFileRenameOperations", "PendingFileRenameOperations2"] {
                match key.get_value(name) {
                    Ok(v) => keep.paths.extend(pending_paths(&v)),
                    // File not found: nothing is pending.
                    Err(e) if e.code().0 as u32 == 0x8007_0002 => {}
                    Err(_) => keep.unknown = true,
                }
            }
        }
        Err(_) => keep.unknown = true,
    }
    let Some(ids) = process_ids() else { return Keep { unknown: true, ..keep } };
    for id in ids {
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        // SAFETY: the process handle is closed; the buffer has the stated length. Protected
        // processes cannot be asked, but those never run from a temporary folder.
        unsafe {
            let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id) else { continue };
            if QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok() {
                keep.paths.push(String::from_utf16_lossy(&buf[..len as usize]));
            }
            let _ = CloseHandle(process);
        }
    }
    keep.paths.sort();
    keep.paths.dedup();
    keep.paths = keep.paths.iter().map(|p| long_form(p)).collect();
    keep
}

pub fn free_space(dir: &Path) -> Option<u64> {
    let name: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0u64;
    // SAFETY: NUL terminated path and a valid out pointer.
    unsafe { GetDiskFreeSpaceExW(PCWSTR(name.as_ptr()), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

/// Size and number of items over all drives of the current user.
pub fn recycle_bin() -> Option<(u64, u64)> {
    let mut info = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    // SAFETY: the structure carries its size.
    unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) }.ok()?;
    let (size, count) = (info.i64Size, info.i64NumItems);
    Some((size.max(0) as u64, count.max(0) as u64))
}

pub fn empty_recycle_bin() -> Result<(), String> {
    let flags = SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND;
    // SAFETY: no window and no root path: all drives.
    unsafe { SHEmptyRecycleBinW(None, PCWSTR::null(), flags) }.map_err(|e| e.message())
}

/// Backup and restore privileges while alive (administrators only).
pub struct Privileges(HANDLE, Vec<LUID>);

impl Privileges {
    fn set(token: HANDLE, luid: LUID, attributes: TOKEN_PRIVILEGES_ATTRIBUTES) -> bool {
        let state = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: attributes }],
        };
        // SAFETY: one privilege, matching the count. Success can still mean "not assigned".
        unsafe {
            AdjustTokenPrivileges(token, false, Some(&state), 0, None, None).is_ok()
                && GetLastError() != ERROR_NOT_ALL_ASSIGNED
        }
    }

    pub fn backup_restore() -> Option<Self> {
        let mut token = HANDLE::default();
        // SAFETY: pseudo handle of this process and a valid out pointer.
        unsafe {
            OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token)
        }
        .ok()?;
        let mut held = Self(token, Vec::new());
        for name in [w!("SeBackupPrivilege"), w!("SeRestorePrivilege")] {
            let mut luid = LUID::default();
            // SAFETY: static name and valid out pointer.
            unsafe { LookupPrivilegeValueW(PCWSTR::null(), name, &mut luid) }.ok()?;
            if !Self::set(token, luid, SE_PRIVILEGE_ENABLED) {
                return None;
            }
            held.1.push(luid);
        }
        Some(held)
    }
}

impl Drop for Privileges {
    fn drop(&mut self) {
        for luid in &self.1 {
            Self::set(self.0, *luid, TOKEN_PRIVILEGES_ATTRIBUTES(0));
        }
        // SAFETY: token opened in `backup_restore`, closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct Sc(SC_HANDLE);
impl Drop for Sc {
    fn drop(&mut self) {
        // SAFETY: handle from the service manager, closed once.
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

fn state(service: &Sc) -> Option<SERVICE_STATUS_CURRENT_STATE> {
    let mut status = SERVICE_STATUS::default();
    // SAFETY: valid handle and out pointer.
    unsafe { QueryServiceStatus(service.0, &mut status) }.ok()?;
    Some(status.dwCurrentState)
}

fn wait_for(service: &Sc, wanted: SERVICE_STATUS_CURRENT_STATE, limit: Duration) -> bool {
    let started = Instant::now();
    loop {
        if state(service) == Some(wanted) {
            return true;
        }
        if started.elapsed() > limit {
            return false;
        }
        sleep(Duration::from_millis(250));
    }
}

/// Services stopped for the time of a cleanup; started again on drop.
#[derive(Default)]
pub struct StoppedServices(Vec<Sc>);

impl StoppedServices {
    pub fn stop(&mut self, name: &str) -> Result<(), String> {
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: NUL terminated name; handles are owned by `Sc`.
        let service = unsafe {
            let manager =
                Sc(OpenSCManagerW(None, None, SC_MANAGER_CONNECT).map_err(|e| e.message())?);
            let access = SERVICE_STOP | SERVICE_START | SERVICE_QUERY_STATUS;
            Sc(OpenServiceW(manager.0, PCWSTR(wide.as_ptr()), access).map_err(|e| e.message())?)
        };
        let now = state(&service).ok_or_else(|| name.to_string())?;
        if now == SERVICE_STOPPED {
            return Ok(());
        }
        let mut status = SERVICE_STATUS::default();
        // SAFETY: valid handle and out pointer.
        let sent = unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut status) };
        if let Err(e) = sent {
            return Err(format!("{name}: {}", e.message()));
        }
        // Remembered before waiting, so a slow stop is still followed by a start.
        self.0.push(service);
        match self.0.last() {
            Some(s) if wait_for(s, SERVICE_STOPPED, Duration::from_secs(30)) => Ok(()),
            _ => Err(format!("{name}: timeout")),
        }
    }
}

impl Drop for StoppedServices {
    fn drop(&mut self) {
        for service in self.0.iter().rev() {
            if state(service) != Some(SERVICE_RUNNING) {
                wait_for(service, SERVICE_STOPPED, Duration::from_secs(60));
                // SAFETY: valid handle, no arguments.
                unsafe {
                    let _ = StartServiceW(service.0, None);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_operations_with_empty_targets() {
        let text = "\\??\\C:\\Temp\\a.tmp\0\0\\??\\C:\\Temp\\b.tmp\0!\\??\\C:\\App\\b.dll\0\0";
        let data: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(pending_paths(&data), [r"C:\Temp\a.tmp", r"C:\Temp\b.tmp", r"C:\App\b.dll"]);
    }

    #[test]
    fn own_program_is_among_the_needed_files() {
        let keep = needed_files();
        let own = long_form(&std::env::current_exe().unwrap().to_string_lossy());
        assert!(keep.unknown || keep.paths.contains(&own));
    }
}
