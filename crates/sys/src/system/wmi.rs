//! Minimal read only WMI query on its own thread, so the caller's COM apartment is not touched.
use std::sync::mpsc;
use std::time::Duration;

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoSetProxyBlanket,
    CoUninitialize, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
    WbemLocator,
};
use windows::core::{BSTR, HSTRING, PCWSTR};

/// One row: the requested properties as text, in the order asked for.
pub type Row = Vec<String>;

fn read(namespace: &str, query: &str, properties: &[&str]) -> windows::core::Result<Vec<Row>> {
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
            results.Next(5_000, &mut objects, &mut returned).ok()?;
            let Some(object) = objects[0].take().filter(|_| returned == 1) else { break };
            let mut row = Row::new();
            for name in properties {
                let mut value = VARIANT::default();
                let name = HSTRING::from(*name);
                let got = object.Get(PCWSTR(name.as_ptr()), 0, &mut value, None, None);
                row.push(if got.is_ok() { value.to_string() } else { String::new() });
            }
            rows.push(row);
            if rows.len() >= 500 {
                break;
            }
        }
        Ok(rows)
    }
}

/// `None` when WMI is unavailable, access is denied or it does not answer in time.
pub fn query(
    namespace: &'static str,
    query: &'static str,
    properties: &'static [&'static str],
) -> Option<Vec<Row>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        // SAFETY: balanced initialise/uninitialise on a thread owned by this function.
        unsafe {
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() {
                let _ = tx.send(read(namespace, query, properties).ok());
                CoUninitialize();
            }
        }
    });
    rx.recv_timeout(Duration::from_secs(15)).ok().flatten()
}
