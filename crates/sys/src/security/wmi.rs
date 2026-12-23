//! Minimal read only WMI queries with finite timeouts.
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoSetProxyBlanket,
    CoUninitialize, EOAC_NONE, RPC_C_AUTHN_LEVEL_PKT_PRIVACY, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Variant::{
    VARIANT, VariantClear, VariantToBoolean, VariantToInt64, VariantToStringAlloc,
    VariantToStringArrayAlloc,
};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
    WbemLocator,
};
use windows::core::{BSTR, HSTRING, PWSTR};

/// RPC_C_AUTHN_WINNT / RPC_C_AUTHZ_NONE
const AUTHN_WINNT: u32 = 10;
const AUTHZ_NONE: u32 = 0;
const TIMEOUT_MS: i32 = 8000;

/// Initialises COM for this thread; undone only if this call did it.
pub struct Com(bool);

impl Com {
    pub fn new() -> Self {
        // SAFETY: "already initialised differently" is fine and simply not undone.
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

pub struct Row(IWbemClassObject);

struct Value(VARIANT);
impl Drop for Value {
    fn drop(&mut self) {
        // SAFETY: initialised by `Get`, cleared once.
        unsafe {
            let _ = VariantClear(&mut self.0);
        }
    }
}

/// Takes ownership of a CoTaskMemAlloc string.
fn take(p: PWSTR) -> String {
    // SAFETY: NUL terminated string allocated by the conversion function.
    unsafe {
        let s = p.to_string().unwrap_or_default();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0.cast_const().cast()));
        s
    }
}

impl Row {
    fn value(&self, name: &str) -> Option<Value> {
        let mut v = Value(VARIANT::default());
        // SAFETY: valid object and out parameter.
        unsafe { self.0.Get(&HSTRING::from(name), 0, &mut v.0, None, None).ok()? };
        // SAFETY: reading the discriminant of an initialised VARIANT. VT_EMPTY = 0, VT_NULL = 1.
        let kind = unsafe { v.0.Anonymous.Anonymous.vt.0 };
        (kind > 1).then_some(v)
    }

    pub fn text(&self, name: &str) -> Option<String> {
        let v = self.value(name)?;
        // SAFETY: initialised VARIANT.
        unsafe { VariantToStringAlloc(&v.0) }.ok().map(take)
    }

    pub fn number(&self, name: &str) -> Option<i64> {
        let v = self.value(name)?;
        // SAFETY: initialised VARIANT.
        unsafe { VariantToInt64(&v.0) }.ok()
    }

    pub fn flag(&self, name: &str) -> Option<bool> {
        let v = self.value(name)?;
        // SAFETY: initialised VARIANT.
        unsafe { VariantToBoolean(&v.0) }.ok().map(|b| b.as_bool())
    }

    pub fn list(&self, name: &str) -> Vec<String> {
        let Some(v) = self.value(name) else { return Vec::new() };
        let mut items: *mut PWSTR = std::ptr::null_mut();
        let mut count = 0u32;
        // SAFETY: on success `items` points to `count` strings; all of them and the array are freed.
        unsafe {
            if VariantToStringArrayAlloc(&v.0, &mut items, &mut count).is_err() || items.is_null() {
                return Vec::new();
            }
            let out = (0..count as usize).map(|i| take(*items.add(i))).collect();
            windows::Win32::System::Com::CoTaskMemFree(Some(items.cast_const().cast()));
            out
        }
    }
}

/// The caller keeps a [`Com`] alive for as long as the rows are used.
pub fn query(namespace: &str, wql: &str) -> Result<Vec<Row>, windows::core::Error> {
    // SAFETY: standard COM calls with owned interfaces and valid strings.
    unsafe {
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
        let empty = BSTR::new();
        let services =
            locator.ConnectServer(&BSTR::from(namespace), &empty, &empty, &empty, 0, &empty, None)?;
        CoSetProxyBlanket(
            &services,
            AUTHN_WINNT,
            AUTHZ_NONE,
            None,
            RPC_C_AUTHN_LEVEL_PKT_PRIVACY,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )?;
        let rows = services.ExecQuery(
            &BSTR::from("WQL"),
            &BSTR::from(wql),
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
            None,
        )?;
        let mut out = Vec::new();
        while out.len() < 500 {
            let mut one = [None];
            let mut got = 0u32;
            crate::system::wmi::next_row(rows.Next(TIMEOUT_MS, &mut one, &mut got))?;
            match one[0].take() {
                Some(o) if got == 1 => out.push(Row(o)),
                _ => break,
            }
        }
        Ok(out)
    }
}
