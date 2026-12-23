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
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{
    SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND, SHEmptyRecycleBinW, SHQUERYRBINFO,
    SHQueryRecycleBinW,
};
use windows::core::{PCWSTR, w};

/// Lower case executable names of all processes; `None` when they cannot be listed.
pub fn running_processes() -> Option<HashSet<String>> {
    // SAFETY: the snapshot handle is closed below; the entry carries its own size.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut names = HashSet::new();
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let len = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
            names.insert(String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase());
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
        (!names.is_empty()).then_some(names)
    }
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
