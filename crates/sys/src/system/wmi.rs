//! Minimal WMI access on its own thread, so the caller's COM apartment is not touched.
use std::sync::mpsc;
use std::time::Duration;

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoSetProxyBlanket,
    CoUninitialize, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WBEM_FLAG_FORWARD_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_GENERIC_FLAG_TYPE, WBEM_S_TIMEDOUT, WbemLocator,
};
use windows::Win32::Foundation::ERROR_TIMEOUT;
use windows::core::{BSTR, HRESULT, HSTRING, PCWSTR};

/// Checks the result of one `Next` call. It reports running out of time with a success
/// code, which must not pass for a complete (possibly empty) answer.
pub(crate) fn next_row(status: HRESULT) -> windows::core::Result<()> {
    if status.0 == WBEM_S_TIMEDOUT.0 {
        return Err(ERROR_TIMEOUT.to_hresult().into());
    }
    status.ok()
}

/// One row: the requested properties as text, in the order asked for.
pub type Row = Vec<String>;

fn connect(namespace: &str) -> windows::core::Result<IWbemServices> {
    let empty = BSTR::new();
    // SAFETY: COM is initialised on this thread by the caller; all arguments are owned values.
    unsafe {
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
        let services = locator.ConnectServer(
            &BSTR::from(namespace),
            &empty,
            &empty,
            &empty,
            0,
            &empty,
            None,
        )?;
        CoSetProxyBlanket(
            &services,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            None,
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )?;
        Ok(services)
    }
}

fn property(object: &IWbemClassObject, name: &str) -> windows::core::Result<String> {
    let mut value = VARIANT::default();
    let name = HSTRING::from(name);
    // SAFETY: NUL terminated name and a valid out variant.
    unsafe { object.Get(PCWSTR(name.as_ptr()), 0, &mut value, None, None) }?;
    Ok(value.to_string())
}

fn read(namespace: &str, query: &str, properties: &[&str]) -> windows::core::Result<Vec<Row>> {
    let services = connect(namespace)?;
    // SAFETY: owned strings; the enumerator fills at most one slot per call.
    unsafe {
        let results = services.ExecQuery(
            &BSTR::from("WQL"),
            &BSTR::from(query),
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
            None,
        )?;
        let mut rows = Vec::new();
        loop {
            let mut objects: [Option<IWbemClassObject>; 1] = [None];
            let mut returned = 0u32;
            next_row(results.Next(5_000, &mut objects, &mut returned))?;
            let Some(object) = objects[0].take().filter(|_| returned == 1) else { break };
            rows.push(properties.iter().map(|p| property(&object, p).unwrap_or_default()).collect());
            if rows.len() >= 500 {
                break;
            }
        }
        Ok(rows)
    }
}

/// Argument of a class method.
pub enum Arg {
    Text(&'static str),
    Number(i32),
}

fn invoke(
    namespace: &str,
    class: &str,
    method: &str,
    arguments: &[(&str, Arg)],
) -> windows::core::Result<u32> {
    let services = connect(namespace)?;
    let missing = || windows::core::Error::from(windows::Win32::Foundation::E_FAIL);
    let method_name = HSTRING::from(method);
    // SAFETY: owned strings and valid out pointers throughout.
    unsafe {
        let mut definition = None;
        services.GetObject(
            &BSTR::from(class),
            WBEM_GENERIC_FLAG_TYPE(0),
            None,
            Some(&mut definition),
            None,
        )?;
        let mut signature = None;
        definition.ok_or_else(missing)?.GetMethod(
            PCWSTR(method_name.as_ptr()),
            0,
            &mut signature,
            std::ptr::null_mut(),
        )?;
        let input = signature.ok_or_else(missing)?.SpawnInstance(0)?;
        for (name, value) in arguments {
            let name = HSTRING::from(*name);
            let value = match value {
                Arg::Text(s) => VARIANT::from(*s),
                Arg::Number(n) => VARIANT::from(*n),
            };
            input.Put(PCWSTR(name.as_ptr()), 0, &value, 0)?;
        }
        let mut output = None;
        services.ExecMethod(
            &BSTR::from(class),
            &BSTR::from(method),
            WBEM_GENERIC_FLAG_TYPE(0),
            None,
            &input,
            Some(&mut output),
            None,
        )?;
        let output = output.ok_or_else(missing)?;
        property(&output, "ReturnValue")?.parse().map_err(|_| missing())
    }
}

/// Runs `work` on a fresh thread with its own COM apartment.
fn on_thread<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        // SAFETY: balanced initialise/uninitialise on a thread owned by this function.
        unsafe {
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() {
                let _ = tx.send(work());
                CoUninitialize();
            }
        }
    });
    rx.recv_timeout(limit).ok()
}

/// `None` when WMI is unavailable, access is denied or it does not answer in time.
pub fn query(
    namespace: &'static str,
    query: &'static str,
    properties: &'static [&'static str],
) -> Option<Vec<Row>> {
    on_thread(Duration::from_secs(15), move || read(namespace, query, properties).ok()).flatten()
}

/// Calls a static method and returns its `ReturnValue`.
pub fn call(
    namespace: &'static str,
    class: &'static str,
    method: &'static str,
    arguments: Vec<(&'static str, Arg)>,
) -> Result<u32, String> {
    on_thread(Duration::from_secs(600), move || {
        invoke(namespace, class, method, &arguments).map_err(|e| {
            let code = e.code().0;
            format!("{code:#010x}")
        })
    })
    .unwrap_or_else(|| Err("timeout".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timeout_is_not_the_end_of_the_data() {
        assert!(next_row(HRESULT(0)).is_ok());
        assert!(next_row(HRESULT(1)).is_ok(), "WBEM_S_FALSE ends the enumeration");
        assert!(next_row(HRESULT(WBEM_S_TIMEDOUT.0)).is_err());
        assert!(next_row(HRESULT(-1)).is_err());
    }

    /// Exercises the method call path with a registry read, which changes nothing.
    #[test]
    fn class_method_call() {
        let attempt = || call(
            r"root\default",
            "StdRegProv",
            "GetStringValue",
            vec![
                // HKEY_LOCAL_MACHINE
                ("hDefKey", Arg::Number(0x8000_0002_u32 as i32)),
                ("sSubKeyName", Arg::Text(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")),
                ("sValueName", Arg::Text("CurrentBuild")),
            ],
        );
        // The WMI service of a fresh machine can drop a call (0x800706BE) while it starts up.
        let mut code = attempt();
        for _ in 0..4 {
            if code.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_secs(3));
            code = attempt();
        }
        assert_eq!(code, Ok(0));
    }
}
