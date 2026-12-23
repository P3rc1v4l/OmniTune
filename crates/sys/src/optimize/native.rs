//! Non registry targets (services, scheduled tasks, power) and questions about the process token.
use std::time::Duration;

use omni_core::{Cancel, Text, t};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree, VARIANT_BOOL};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenUser,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Power::{
    ACCESS_SCHEME, GetPwrCapabilities, PowerEnumerate, PowerGetActiveScheme, PowerSetActiveScheme,
    SYSTEM_POWER_CAPABILITIES,
};
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ENUM_SERVICE_TYPE,
    OpenSCManagerW, OpenServiceW, QUERY_SERVICE_CONFIGW, QueryServiceConfig2W, QueryServiceConfigW,
    SC_HANDLE, SC_MANAGER_CONNECT, SERVICE_CHANGE_CONFIG, SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
    SERVICE_DELAYED_AUTO_START_INFO, SERVICE_ERROR, SERVICE_NO_CHANGE, SERVICE_QUERY_CONFIG,
    SERVICE_START_TYPE,
};
use windows::Win32::System::TaskScheduler::{IRegisteredTask, ITaskService, TaskScheduler};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};
use windows::core::{BSTR, GUID, HSTRING, PCWSTR, PWSTR};

const HIGH_PERFORMANCE: GUID = GUID::from_u128(0x8c5e7fda_e8bf_4a96_9a85_a6e23a8c635c);
pub const BALANCED: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";

fn msg(e: windows::core::Error) -> String {
    e.message()
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: owned handle, closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn own_token() -> Option<Handle> {
    let mut token = HANDLE::default();
    // SAFETY: pseudo handle of this process, out parameter is a valid local.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()? };
    Some(Handle(token))
}

pub fn is_elevated() -> bool {
    let Some(token) = own_token() else { return false };
    let mut info = TOKEN_ELEVATION::default();
    let mut len = 0u32;
    // SAFETY: buffer and length describe `info`.
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            TokenElevation,
            Some((&raw mut info).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
    };
    ok.is_ok() && info.TokenIsElevated != 0
}

fn token_sid(token: &Handle) -> Option<String> {
    // u64 storage keeps TOKEN_USER aligned.
    let mut buf = [0u64; 32];
    let mut len = 0u32;
    // SAFETY: buffer of the stated size; on success it starts with a TOKEN_USER whose SID points
    // into the same buffer. The string returned by the conversion is freed with LocalFree.
    unsafe {
        GetTokenInformation(token.0, TokenUser, Some(buf.as_mut_ptr().cast()), size_of_val(&buf) as u32, &mut len)
            .ok()?;
        let user = &*buf.as_ptr().cast::<TOKEN_USER>();
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text).ok()?;
        let sid = text.to_string().ok();
        LocalFree(Some(HLOCAL(text.0.cast())));
        sid
    }
}

/// SID of the account this process runs as.
pub fn own_sid() -> Option<String> {
    token_sid(&own_token()?)
}

fn differs(elevated: bool, own: Option<&str>, desktop: Option<&str>) -> bool {
    elevated && (own.is_none() || own != desktop)
}

/// This elevated process belongs to another account than the desktop (a standard user entered an
/// administrator's credentials), or that cannot be ruled out. Temp folders, HKCU, the recycle bin
/// and Store packages are then the administrator's, not the ones of the person asking.
pub fn foreign_account() -> bool {
    is_elevated() && differs(true, own_sid().as_deref(), desktop_user_sid().as_deref())
}

pub fn foreign_text() -> Text {
    t!(
        "Nicht ausgeführt: Der Administrator ist ein anderes Konto als der angemeldete Benutzer. Der Vorgang hätte dessen Daten getroffen, nicht deine.",
        "Not run: the administrator is a different account than the signed-in user. It would have affected that account's data, not yours."
    )
}

pub fn foreign_scan_text() -> Text {
    t!(
        "Der Administrator ist ein anderes Konto: Einträge des angemeldeten Benutzers fehlen hier.",
        "The administrator is a different account: entries of the signed-in user are missing here."
    )
}

/// SID of the user who owns the desktop (the shell process). An elevated worker started with
/// another account's credentials must not write into that account's HKCU.
pub fn desktop_user_sid() -> Option<String> {
    // SAFETY: plain queries; handles are closed by `Handle`.
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(GetShellWindow(), Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let process = Handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let mut token = HANDLE::default();
        OpenProcessToken(process.0, TOKEN_QUERY, &mut token).ok()?;
        token_sid(&Handle(token))
    }
}

struct Service(SC_HANDLE);
impl Drop for Service {
    fn drop(&mut self) {
        // SAFETY: owned service handle.
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

fn open_service(name: &str, access: u32) -> windows::core::Result<Service> {
    // SAFETY: valid NUL terminated strings; handles are owned by `Service`.
    unsafe {
        let manager = Service(OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)?);
        Ok(Service(OpenServiceW(manager.0, &HSTRING::from(name), access)?))
    }
}

/// Start type and delayed auto start flag; `Ok(None)` when the service does not exist.
pub fn service_start(name: &str) -> Result<Option<(u32, bool)>, String> {
    let service = match open_service(name, SERVICE_QUERY_CONFIG) {
        Ok(s) => s,
        // ERROR_SERVICE_DOES_NOT_EXIST
        Err(e) if e.code().0 as u32 == 0x8007_0424 => return Ok(None),
        Err(e) => return Err(msg(e)),
    };
    // 8 KiB is the documented maximum of the configuration; u64 keeps it aligned.
    let mut buf = vec![0u64; 1024];
    let mut needed = 0u32;
    // SAFETY: the buffer has the stated size and alignment.
    unsafe {
        QueryServiceConfigW(service.0, Some(buf.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>()), 8192, &mut needed)
            .map_err(msg)?;
    }
    // SAFETY: filled by the successful call above.
    let start = unsafe { (*buf.as_ptr().cast::<QUERY_SERVICE_CONFIGW>()).dwStartType.0 };
    let mut raw = [0u8; size_of::<SERVICE_DELAYED_AUTO_START_INFO>()];
    // SAFETY: the buffer has the size of the requested structure (a single BOOL).
    let delayed = unsafe {
        QueryServiceConfig2W(service.0, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, Some(&mut raw), &mut needed).is_ok()
    } && raw.iter().any(|b| *b != 0);
    Ok(Some((start, delayed)))
}

pub fn set_service_start(name: &str, start: u32, delayed: bool) -> Result<(), String> {
    if !(2..=4).contains(&start) {
        return Err("invalid start type".into());
    }
    let service = open_service(name, SERVICE_CHANGE_CONFIG).map_err(msg)?;
    let info = SERVICE_DELAYED_AUTO_START_INFO { fDelayedAutostart: delayed.into() };
    // SAFETY: only the start type and the delayed flag change; all other fields are "no change".
    unsafe {
        ChangeServiceConfigW(
            service.0,
            ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
            SERVICE_START_TYPE(start),
            SERVICE_ERROR(SERVICE_NO_CHANGE),
            PCWSTR::null(),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        )
        .map_err(msg)?;
        if start == 2 {
            ChangeServiceConfig2W(service.0, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, Some((&raw const info).cast()))
                .map_err(msg)?;
        }
    }
    Ok(())
}

/// Initialises COM for this thread and undoes it only if this call did it.
struct Com(bool);
impl Com {
    fn new() -> Self {
        // SAFETY: a failure (already initialised differently) is remembered and not undone.
        Com(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful CoInitializeEx.
            unsafe { CoUninitialize() }
        }
    }
}

fn with_task<T>(
    folder: &str,
    name: &str,
    f: impl FnOnce(&IRegisteredTask) -> windows::core::Result<T>,
) -> Result<Option<T>, String> {
    let _com = Com::new();
    let run = || -> windows::core::Result<T> {
        // SAFETY: standard COM calls with owned interfaces.
        unsafe {
            let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            let empty = VARIANT::default();
            service.Connect(&empty, &empty, &empty, &empty)?;
            let task = service.GetFolder(&BSTR::from(folder))?.GetTask(&BSTR::from(name))?;
            f(&task)
        }
    };
    match run() {
        Ok(v) => Ok(Some(v)),
        // File or path not found.
        Err(e) if matches!(e.code().0 as u32, 0x8007_0002 | 0x8007_0003) => Ok(None),
        Err(e) => Err(msg(e)),
    }
}

/// `Ok(None)` when the task does not exist.
pub fn task_enabled(folder: &str, name: &str) -> Result<Option<bool>, String> {
    // SAFETY: valid task interface.
    with_task(folder, name, |t| unsafe { t.Enabled() }.map(|b| b.as_bool()))
}

pub fn set_task_enabled(folder: &str, name: &str, enabled: bool) -> Result<(), String> {
    // SAFETY: valid task interface.
    with_task(folder, name, |t| unsafe { t.SetEnabled(VARIANT_BOOL::from(enabled)) })?
        .ok_or_else(|| "task not found".into())
}

pub fn can_hibernate() -> bool {
    let mut caps = SYSTEM_POWER_CAPABILITIES::default();
    // SAFETY: valid out parameter.
    unsafe { GetPwrCapabilities(&mut caps) && caps.SystemS4 }
}

pub fn set_hibernation(on: bool) -> Result<(), String> {
    let state = if on { "on" } else { "off" };
    let out = crate::proc::run(
        &crate::paths::tool("powercfg.exe"),
        &["/hibernate", state],
        Duration::from_secs(120),
        &Cancel::default(),
        |_| {},
    )
    .map_err(|e| e.to_string())?;
    if out.ok() { Ok(()) } else { Err(format!("powercfg {}: {}", out.code, out.last_line())) }
}

pub fn active_plan() -> Result<String, String> {
    // SAFETY: the returned GUID is owned by us and freed with LocalFree.
    unsafe {
        let mut guid: *mut GUID = std::ptr::null_mut();
        let status = PowerGetActiveScheme(None, &mut guid);
        if status.0 != 0 || guid.is_null() {
            return Err(format!("PowerGetActiveScheme {}", status.0));
        }
        let text = format!("{:?}", *guid).to_lowercase();
        LocalFree(Some(HLOCAL(guid.cast())));
        Ok(text)
    }
}

pub fn parse_guid(text: &str) -> Option<GUID> {
    let hex: String = text.chars().filter(|c| *c != '-').collect();
    let shape = text.len() == 36 && [8, 13, 18, 23].iter().all(|i| text.as_bytes().get(*i) == Some(&b'-'));
    if !shape || hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u128::from_str_radix(&hex, 16).ok().map(GUID::from_u128)
}

pub fn set_plan(text: &str) -> Result<(), String> {
    let guid = parse_guid(text).ok_or("invalid power plan id")?;
    // SAFETY: valid GUID pointer for the duration of the call.
    let status = unsafe { PowerSetActiveScheme(None, Some(&guid)) };
    if status.0 == 0 { Ok(()) } else { Err(format!("PowerSetActiveScheme {}", status.0)) }
}

pub fn high_performance() -> String {
    format!("{HIGH_PERFORMANCE:?}").to_lowercase()
}

pub fn has_high_performance() -> bool {
    for index in 0..64 {
        let mut guid = GUID::zeroed();
        let mut size = size_of::<GUID>() as u32;
        // SAFETY: the buffer is one GUID, as required for ACCESS_SCHEME.
        let status = unsafe {
            PowerEnumerate(None, None, None, ACCESS_SCHEME, index, Some((&raw mut guid).cast()), &mut size)
        };
        if status.0 != 0 {
            break;
        }
        if guid == HIGH_PERFORMANCE {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreign_account_rule() {
        assert!(!differs(false, Some("a"), Some("b")));
        assert!(!differs(true, Some("a"), Some("a")));
        assert!(differs(true, Some("a"), Some("b")));
        assert!(differs(true, Some("a"), None));
        assert!(differs(true, None, None));
        assert!(own_sid().unwrap().starts_with("S-1-"));
    }

    #[test]
    fn missing_task_is_not_an_error() {
        assert_eq!(task_enabled("\\OmniTuneTestMissing", "x"), Ok(None));
    }
}
