//! Publisher of a file and whether Windows itself signed it (embedded or catalog signature).
use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::File;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::Security::Cryptography::Catalog::{
    CATALOG_INFO, CryptCATAdminAcquireContext2, CryptCATAdminCalcHashFromFileHandle2,
    CryptCATAdminEnumCatalogFromHash, CryptCATAdminReleaseCatalogContext,
    CryptCATAdminReleaseContext, CryptCATCatalogInfoFromContext,
};
use windows::Win32::Security::Cryptography::{CERT_NAME_ATTR_TYPE, CertGetNameStringW};
use windows::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_CATALOG_INFO, WINTRUST_DATA, WINTRUST_FILE_INFO,
    WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_CATALOG, WTD_CHOICE_FILE, WTD_REVOKE_NONE,
    WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE, WTHelperGetProvSignerFromChain,
    WTHelperProvDataFromStateData, WinVerifyTrust,
};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::core::{PCWSTR, w};

use crate::programs::common::wide;

/// Common name and organisation of a signer certificate.
type Signer = (String, String);

/// Runs one verification and returns the signer when the signature is valid.
fn verify(data: &mut WINTRUST_DATA) -> Option<Signer> {
    data.cbStruct = size_of::<WINTRUST_DATA>() as u32;
    data.dwUIChoice = WTD_UI_NONE;
    data.fdwRevocationChecks = WTD_REVOKE_NONE;
    data.dwProvFlags = WTD_CACHE_ONLY_URL_RETRIEVAL;
    data.dwStateAction = WTD_STATEACTION_VERIFY;
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let window = HWND(-1isize as *mut c_void);
    // SAFETY: `data` and everything it points to live until the state is closed below.
    unsafe {
        let status = WinVerifyTrust(window, &mut action, data as *mut _ as *mut c_void);
        let mut signer = None;
        if status == 0 {
            let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
            if !provider.is_null() {
                let chain = WTHelperGetProvSignerFromChain(provider, 0, false, 0);
                if !chain.is_null() && (*chain).csCertChain > 0 {
                    let cert = (*(*chain).pasCertChain).pCert;
                    let attribute = |oid: &[u8]| {
                        let mut buf = [0u16; 256];
                        let n = CertGetNameStringW(
                            cert,
                            CERT_NAME_ATTR_TYPE,
                            0,
                            Some(oid.as_ptr() as *const c_void),
                            Some(&mut buf),
                        ) as usize;
                        String::from_utf16_lossy(&buf[..n.saturating_sub(1).min(buf.len())])
                    };
                    signer = Some((attribute(b"2.5.4.3\0"), attribute(b"2.5.4.10\0")));
                }
            }
        }
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(window, &mut action, data as *mut _ as *mut c_void);
        signer
    }
}

fn embedded(path: &[u16]) -> Option<Signer> {
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(path.as_ptr()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA { dwUnionChoice: WTD_CHOICE_FILE, ..Default::default() };
    data.Anonymous.pFile = &mut info;
    verify(&mut data)
}

/// Most files in System32 are signed through a catalog only.
fn catalog(file: &Path, path: &[u16]) -> Option<Signer> {
    let handle = File::open(file).ok()?;
    let raw = HANDLE(handle.as_raw_handle());
    // SAFETY: contexts are released on every path; buffers have the sizes passed in.
    unsafe {
        let mut admin = 0isize;
        CryptCATAdminAcquireContext2(&mut admin, None, w!("SHA256"), None, None).ok()?;
        let signer = (|| {
            let mut hash = [0u8; 64];
            let mut len = hash.len() as u32;
            CryptCATAdminCalcHashFromFileHandle2(
                admin,
                raw,
                &mut len,
                Some(hash.as_mut_ptr()),
                None,
            )
            .ok()?;
            let hash = hash.get(..len as usize)?;
            let context = CryptCATAdminEnumCatalogFromHash(admin, hash, None, None);
            if context == 0 {
                return None;
            }
            let mut found =
                CATALOG_INFO { cbStruct: size_of::<CATALOG_INFO>() as u32, ..Default::default() };
            let got = CryptCATCatalogInfoFromContext(context, &mut found, 0);
            let _ = CryptCATAdminReleaseCatalogContext(admin, context, 0);
            got.ok()?;
            let tag = wide(hash.iter().map(|b| format!("{b:02X}")).collect::<String>());
            let mut info = WINTRUST_CATALOG_INFO {
                cbStruct: size_of::<WINTRUST_CATALOG_INFO>() as u32,
                pcwszCatalogFilePath: PCWSTR(found.wszCatalogFile.as_ptr()),
                pcwszMemberTag: PCWSTR(tag.as_ptr()),
                pcwszMemberFilePath: PCWSTR(path.as_ptr()),
                hMemberFile: raw,
                hCatAdmin: admin,
                ..Default::default()
            };
            let mut data =
                WINTRUST_DATA { dwUnionChoice: WTD_CHOICE_CATALOG, ..Default::default() };
            data.Anonymous.pCatalog = &mut info;
            verify(&mut data)
        })();
        let _ = CryptCATAdminReleaseContext(admin, 0);
        signer
    }
}

/// Signer of a validly signed local file, cached per run.
pub(crate) fn signer(file: &Path) -> Option<Signer> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Signer>>>> = OnceLock::new();
    if !file.is_file() || file.to_string_lossy().starts_with(r"\\") {
        return None;
    }
    let key = file.to_string_lossy().to_lowercase();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().ok().and_then(|c| c.get(&key).cloned()) {
        return hit;
    }
    let path = wide(file);
    let found = embedded(&path).or_else(|| catalog(file, &path));
    if let Ok(mut c) = cache.lock() {
        c.insert(key, found.clone());
    }
    found
}

/// CompanyName of the version resource.
pub(crate) fn company(file: &Path) -> Option<String> {
    let path = wide(file);
    // SAFETY: the buffer has the size reported by the API; returned pointers point into it.
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(path.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(path.as_ptr()), None, size, data.as_mut_ptr() as *mut c_void)
            .ok()?;
        let query = |sub: &str| -> Option<(*const u16, usize)> {
            let sub = wide(sub);
            let mut value: *mut c_void = std::ptr::null_mut();
            let mut len = 0u32;
            VerQueryValueW(
                data.as_ptr() as *const c_void,
                PCWSTR(sub.as_ptr()),
                &mut value,
                &mut len,
            )
            .as_bool()
            .then_some((value as *const u16, len as usize))
        };
        let (translation, len) = query(r"\VarFileInfo\Translation")?;
        if len < 4 {
            return None;
        }
        let (language, codepage) =
            (translation.read_unaligned(), translation.add(1).read_unaligned());
        let (value, len) =
            query(&format!(r"\StringFileInfo\{language:04x}{codepage:04x}\CompanyName"))?;
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(value, len));
        let text = text.trim_end_matches('\0').trim().to_string();
        (!text.is_empty()).then_some(text)
    }
}

/// Version resource first, signer name as fallback.
pub(crate) fn publisher(file: &Path) -> String {
    if !file.is_file() || file.to_string_lossy().starts_with(r"\\") {
        return String::new();
    }
    company(file).or_else(|| signer(file).map(|(cn, _)| cn)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_files_are_recognised() {
        for tool in ["ping.exe", "notepad.exe", "rundll32.exe"] {
            let path = crate::paths::tool(tool);
            let (cn, o) = signer(&path).unwrap_or_else(|| panic!("{tool} unsigned"));
            assert!(crate::startup::rules::microsoft_signer(&cn, &o), "{tool}: {cn} / {o}");
            assert!(publisher(&path).contains("Microsoft"), "{tool}");
        }
    }
}
