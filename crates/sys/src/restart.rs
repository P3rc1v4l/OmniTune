//! Restart at a chosen time through Windows itself, so it also happens with OmniTune closed.
//! Programs are not forced to close: one with unsaved work may hold the restart up.
use windows::Win32::Foundation::{CloseHandle, ERROR_NO_SHUTDOWN_IN_PROGRESS, HANDLE};
use windows::Win32::Security::{
    AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES,
};
use windows::Win32::System::Shutdown::{
    AbortSystemShutdownW, InitiateSystemShutdownExW, SHTDN_REASON_FLAG_PLANNED,
    SHTDN_REASON_MAJOR_APPLICATION, SHTDN_REASON_MINOR_INSTALLATION,
};
use windows::Win32::System::SystemInformation::{GetLocalTime, GetTickCount64};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{HSTRING, PCWSTR, w};

/// Seconds from `now` (seconds since midnight) to the next "HH:MM".
fn seconds_until(now: u32, time: &str) -> Option<u32> {
    if !omni_core::util::valid_time(time) {
        return None;
    }
    let (h, m) = time.split_once(':')?;
    let at = h.parse::<u32>().ok()? * 3600 + m.parse::<u32>().ok()? * 60;
    Some(if at > now { at - now } else { at + 86_400 - now })
}

/// Unix time of the last start of Windows: what was planned before it is gone.
pub fn booted_at(now: u64) -> u64 {
    // SAFETY: only returns a value.
    now.saturating_sub(unsafe { GetTickCount64() } / 1000)
}

pub fn seconds_until_today(time: &str) -> Option<u32> {
    // SAFETY: GetLocalTime only returns a value.
    let now = unsafe { GetLocalTime() };
    seconds_until(u32::from(now.wHour) * 3600 + u32::from(now.wMinute) * 60 + u32::from(now.wSecond), time)
}

/// The right every signed-in user holds, but which is switched off until asked for.
fn allow_shutdown() -> windows::core::Result<()> {
    // SAFETY: the token is closed again; the structure holds exactly one privilege.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut token)?;
        let mut privilege = LUID_AND_ATTRIBUTES { Attributes: SE_PRIVILEGE_ENABLED, ..Default::default() };
        let result = LookupPrivilegeValueW(PCWSTR::null(), w!("SeShutdownPrivilege"), &mut privilege.Luid)
            .and_then(|()| {
                let privileges = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [privilege] };
                AdjustTokenPrivileges(token, false, Some(&privileges), 0, None, None)
            });
        let _ = CloseHandle(token);
        result
    }
}

pub fn schedule(seconds: u32, message: &str) -> Result<(), String> {
    allow_shutdown().map_err(|e| e.message())?;
    // SAFETY: all strings live for the call; applications are not force closed.
    unsafe {
        InitiateSystemShutdownExW(
            PCWSTR::null(),
            &HSTRING::from(message),
            seconds,
            false,
            true,
            SHTDN_REASON_MAJOR_APPLICATION | SHTDN_REASON_MINOR_INSTALLATION | SHTDN_REASON_FLAG_PLANNED,
        )
    }
    .map_err(|e| e.message())
}

pub fn cancel() -> Result<(), String> {
    allow_shutdown().map_err(|e| e.message())?;
    // SAFETY: no pointers but the empty machine name.
    match unsafe { AbortSystemShutdownW(PCWSTR::null()) } {
        // Nothing to abort is what was wanted.
        Err(e) if e.code() == ERROR_NO_SHUTDOWN_IN_PROGRESS.to_hresult() => Ok(()),
        other => other.map_err(|e| e.message()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_time_of_day() {
        assert_eq!(seconds_until(3600, "02:00"), Some(3600));
        assert_eq!(seconds_until(3600, "01:00"), Some(86_400));
        assert_eq!(seconds_until(3600, "00:00"), Some(82_800));
        assert_eq!(seconds_until(0, "25:00"), None);
    }

    /// CI only: schedules a restart far in the future and takes it back at once.
    #[test]
    #[ignore = "schedules a restart of the machine it runs on"]
    fn live_restart_can_be_taken_back() {
        if std::env::var_os("OMNI_LIVE_TESTS").is_none() {
            return;
        }
        schedule(36_000, "OmniTune test").expect("schedule");
        cancel().expect("cancel");
        cancel().expect("nothing left to cancel");
    }
}
