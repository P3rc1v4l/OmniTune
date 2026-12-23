//! System restore point. `srclient.dll` is loaded at run time: it is missing on some editions,
//! and a static import would keep the whole program from starting there.
use std::ffi::c_void;

use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_SERVICE_DISABLED, FreeLibrary,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Restore::{
    BEGIN_SYSTEM_CHANGE, END_SYSTEM_CHANGE, MODIFY_SETTINGS, RESTOREPOINTINFOW, STATEMGRSTATUS,
};
use windows::core::{BOOL, s, w};

use omni_core::{Status, Text, t};

use super::wmi;

type SetRestorePoint =
    unsafe extern "system" fn(*const RESTOREPOINTINFOW, *mut STATEMGRSTATUS) -> BOOL;

fn newest() -> Option<u64> {
    let rows = wmi::query(
        r"root\default",
        "SELECT SequenceNumber FROM SystemRestore",
        &["SequenceNumber"],
    )?;
    Some(rows.iter().filter_map(|r| r.first()?.parse().ok()).max().unwrap_or(0))
}

fn call(function: SetRestorePoint) -> Result<(), u32> {
    let mut info = RESTOREPOINTINFOW {
        dwEventType: BEGIN_SYSTEM_CHANGE,
        dwRestorePtType: MODIFY_SETTINGS,
        ..Default::default()
    };
    let text: Vec<u16> = omni_core::product::NAME.encode_utf16().collect();
    let mut description = [0u16; 256];
    let n = text.len().min(description.len() - 1);
    description[..n].copy_from_slice(&text[..n]);
    info.szDescription = description;
    let mut status = STATEMGRSTATUS::default();
    // SAFETY: both structures are valid for the duration of the calls.
    unsafe {
        if !function(&info, &mut status).as_bool() {
            let code = status.nStatus;
            return Err(code.0);
        }
        info.dwEventType = END_SYSTEM_CHANGE;
        info.llSequenceNumber = status.llSequenceNumber;
        let _ = function(&info, &mut status);
    }
    Ok(())
}

pub fn create() -> (Status, Text) {
    let unavailable =
        || (Status::Failed, t!("Systemwiederherstellung nicht verfügbar", "System restore is not available"));
    // SAFETY: the DLL is searched in System32 only; the symbol has the documented signature.
    let result = unsafe {
        let Ok(library) = LoadLibraryExW(w!("srclient.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
        else {
            return unavailable();
        };
        let Some(address) = GetProcAddress(library, s!("SRSetRestorePointW")) else {
            let _ = FreeLibrary(library);
            return unavailable();
        };
        let function = std::mem::transmute::<*const c_void, SetRestorePoint>(address as *const c_void);
        let before = newest();
        let result = call(function).map(|()| (before, newest()));
        let _ = FreeLibrary(library);
        result
    };
    match result {
        // Windows silently skips a second point within 24 hours.
        Ok((Some(before), Some(after))) if after <= before => (
            Status::Skipped,
            t!(
                "Windows hat keinen neuen Punkt angelegt (höchstens einer in 24 Stunden)",
                "Windows did not create a new point (at most one in 24 hours)"
            ),
        ),
        Ok(_) => (Status::Done, t!("Wiederherstellungspunkt erstellt", "Restore point created")),
        Err(code) if code == ERROR_SERVICE_DISABLED.0 => (
            Status::Failed,
            t!("Systemwiederherstellung ist ausgeschaltet", "System restore is turned off"),
        ),
        Err(code) if code == ERROR_ACCESS_DENIED.0 => (
            Status::Failed,
            t!("Administratorrechte fehlen", "Administrator rights missing"),
        ),
        Err(code) => (Status::Failed, t!("Fehler {code}", "Error {code}")),
    }
}
