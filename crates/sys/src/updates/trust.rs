//! Who may be executed: Authenticode signature with a named publisher, and file ownership.
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::Win32::Foundation::{HANDLE, HLOCAL, HWND, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
};
use windows::Win32::Security::Cryptography::{
    CERT_NAME_ATTR_TYPE, CertGetNameStringW, szOID_ORGANIZATION_NAME,
};
use windows::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO,
    WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_REVOKE_WHOLECHAIN, WTD_STATEACTION_CLOSE,
    WTD_STATEACTION_VERIFY, WTD_UI_NONE, WTHelperGetProvSignerFromChain,
    WTHelperProvDataFromStateData, WinVerifyTrust,
};
use windows::Win32::Security::{OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
use windows::core::{PCWSTR, PWSTR};

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// Succeeds only for a valid Authenticode signature whose organisation is `organisation`.
pub fn verify_signer(path: &Path, organisation: &str, check_revocation: bool) -> Result<(), String> {
    let name = wide(path);
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(name.as_ptr()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: if check_revocation { WTD_REVOKE_WHOLECHAIN } else { WTD_REVOKE_NONE },
        dwUnionChoice: WTD_CHOICE_FILE,
        dwStateAction: WTD_STATEACTION_VERIFY,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: all structures live until the CLOSE call below; the provider data is only read
    // between VERIFY and CLOSE.
    unsafe {
        let window = HWND(-1isize as *mut c_void);
        let status = WinVerifyTrust(window, &mut action, (&raw mut data).cast());
        let signer = if status == 0 {
            organisation_of(data.hWVTStateData)
        } else {
            None
        };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(window, &mut action, (&raw mut data).cast());
        match signer {
            Some(s) if s == organisation => Ok(()),
            Some(s) => Err(format!("signer is '{s}', expected '{organisation}'")),
            None => Err(format!("signature invalid (0x{status:08X})")),
        }
    }
}

/// # Safety
/// `state` must come from a successful `WinVerifyTrust` call that was not closed yet.
unsafe fn organisation_of(state: HANDLE) -> Option<String> {
    // SAFETY: the returned pointers belong to `state` and are checked for null.
    unsafe {
        let provider = WTHelperProvDataFromStateData(state);
        if provider.is_null() {
            return None;
        }
        let signer = WTHelperGetProvSignerFromChain(provider, 0, false, 0);
        if signer.is_null() || (*signer).csCertChain == 0 || (*signer).pasCertChain.is_null() {
            return None;
        }
        let cert = (*(*signer).pasCertChain).pCert;
        if cert.is_null() {
            return None;
        }
        let mut buf = [0u16; 256];
        let n = CertGetNameStringW(
            cert,
            CERT_NAME_ATTR_TYPE,
            0,
            Some(szOID_ORGANIZATION_NAME.0.cast()),
            Some(&mut buf),
        ) as usize;
        (n > 1).then(|| String::from_utf16_lossy(&buf[..n.min(buf.len()) - 1]))
    }
}

/// SYSTEM, Administrators, TrustedInstaller.
pub fn trusted_owner_sid(sid: &str) -> bool {
    matches!(
        sid,
        "S-1-5-18"
            | "S-1-5-32-544"
            | "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
    )
}

fn owner_sid(path: &Path) -> Option<String> {
    let name = wide(path);
    let mut owner = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: out pointers are valid; descriptor and string are freed with LocalFree.
    unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(name.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            &mut descriptor,
        )
        .ok()
        .ok()?;
        let mut text = PWSTR::null();
        let converted = ConvertSidToStringSidW(owner, &mut text);
        let sid = converted.ok().and_then(|()| text.to_string().ok());
        if !text.is_null() {
            LocalFree(Some(HLOCAL(text.0.cast())));
        }
        LocalFree(Some(HLOCAL(descriptor.0)));
        sid
    }
}

/// A file or folder that a normal user neither created nor redirected.
pub fn admin_owned(path: &Path) -> bool {
    !crate::store::is_reparse(path) && owner_sid(path).is_some_and(|s| trusted_owner_sid(&s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_files_are_admin_owned_and_unsigned_text_is_not_trusted() {
        assert!(admin_owned(&crate::paths::tool("kernel32.dll")));
        let dir = std::env::temp_dir().join(format!("omni-trust-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("fake.exe");
        std::fs::write(&file, b"not a program").unwrap();
        assert!(verify_signer(&file, "NVIDIA Corporation", false).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
