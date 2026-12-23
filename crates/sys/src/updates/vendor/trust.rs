//! Trust rules of an elevated process: which files may be executed, who must have signed a
//! download, and where temporary files may live.
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use regex::Regex;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Security::Cryptography::{CERT_CONTEXT, CERT_NAME_ATTR_TYPE, CertGetNameStringW};
use windows::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO,
    WTD_CHOICE_FILE, WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT, WTD_REVOKE_WHOLECHAIN,
    WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE, WTHelperGetProvSignerFromChain,
    WTHelperProvDataFromStateData, WinVerifyTrust,
};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::PCWSTR;

use crate::{paths, store};

pub fn is_elevated() -> bool {
    // SAFETY: the token handle is closed below; the buffer matches the requested class.
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elevation).cast::<c_void>()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

/// Folders only administrators can write to.
fn trusted_roots() -> Vec<PathBuf> {
    vec![paths::program_files(), paths::program_files_x86(), paths::windows_dir()]
}

fn lower_parts(p: &Path) -> Option<Vec<String>> {
    if !p.is_absolute() {
        return None;
    }
    let mut out = Vec::new();
    for c in p.components() {
        match c {
            Component::ParentDir | Component::CurDir => return None,
            Component::Prefix(x) => {
                let s = x.as_os_str().to_string_lossy().to_lowercase();
                out.push(s.trim_start_matches(r"\\?\").to_string());
            }
            Component::RootDir => {}
            Component::Normal(s) => out.push(s.to_string_lossy().to_lowercase()),
        }
    }
    Some(out)
}

/// Pure prefix test: `path` lies strictly below one of `roots`. Empty or relative roots never match.
pub fn under_any(path: &Path, roots: &[PathBuf]) -> bool {
    let Some(p) = lower_parts(path) else { return false };
    roots.iter().any(|r| {
        lower_parts(r).is_some_and(|r| r.len() > 1 && p.len() > r.len() && p[..r.len()] == r[..])
    })
}

/// True when the file (links resolved) lies in Program Files or Windows.
pub fn is_trusted(path: &Path) -> bool {
    let Ok(real) = std::fs::canonicalize(path) else { return false };
    under_any(&real, &trusted_roots())
}

/// First existing file below Program Files / Program Files (x86).
pub fn find_program(relative: &[&str]) -> Option<PathBuf> {
    [paths::program_files(), paths::program_files_x86()]
        .iter()
        .filter(|b| b.is_absolute())
        .flat_map(|b| relative.iter().map(move |r| b.join(r)))
        .find(|p| p.is_file())
}

fn unique() -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    let t = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("{:x}-{}-{}", t, std::process::id(), N.fetch_add(1, Ordering::Relaxed))
}

/// A fresh, empty folder below the admin only machine data folder, so nobody can swap a verified
/// file before it is used. Removed again on drop unless [`WorkDir::keep`] was called.
pub struct WorkDir {
    pub path: PathBuf,
    keep: bool,
}

impl WorkDir {
    pub fn new() -> std::io::Result<Self> {
        let base = paths::machine_data();
        if !is_elevated() || !base.is_absolute() || !paths::program_data().is_absolute() {
            return Err(std::io::Error::other("needs administrator rights"));
        }
        store::harden(&base)?;
        let root = base.join("vendor");
        if store::is_reparse(&root) {
            return Err(std::io::Error::other("work folder is a link"));
        }
        std::fs::create_dir_all(&root)?;
        clean_old(&root);
        Self::at(&root)
    }

    pub fn at(root: &Path) -> std::io::Result<Self> {
        let path = root.join(unique());
        std::fs::create_dir(&path)?;
        Ok(Self { path, keep: false })
    }

    /// Leave the folder for a program that is still running from it; cleaned up after 14 days.
    pub fn keep(&mut self) {
        self.keep = true;
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

fn clean_old(root: &Path) {
    let limit = std::time::Duration::from_secs(14 * 24 * 3600);
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|a| a > limit));
        if old && !store::is_reparse(&e.path()) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Names of the verified signer certificate, read attribute by attribute (never parsed out of a
/// distinguished name string, which a crafted organisation value could spoof).
#[derive(Debug, Default, Clone)]
pub struct Signer {
    pub common_name: String,
    pub organization: String,
}

/// Anchored on both sides: "Intel Corporation Evil" or "Marvellous Apps" must not pass.
static DRIVER_SIGNERS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?i)^(Microsoft Windows Hardware Compatibility Publisher|Microsoft Windows|Microsoft Corporation"#,
        r#"|ASUSTeK Computer Inc\.?|ASUSTeK COMPUTER INC\.?|Realtek Semiconductor Corp\.?|MediaTek Inc\.?"#,
        r#"|Advanced Micro Devices,? Inc\.?|Intel Corporation|Qualcomm[^,"]*,? Inc\.?|ITE Tech\.? Inc\.?"#,
        r#"|Marvell[^,"]*,? Inc\.?|Broadcom Inc\.?)$"#
    ))
    .expect("static pattern")
});

pub fn is_driver_signer(s: &Signer) -> bool {
    [&s.common_name, &s.organization].iter().any(|n| DRIVER_SIGNERS.is_match(n))
}

fn cert_attr(cert: *const CERT_CONTEXT, oid: &[u8]) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: valid certificate context, NUL terminated OID, buffer length passed by the slice.
    let n = unsafe {
        CertGetNameStringW(cert, CERT_NAME_ATTR_TYPE, 0, Some(oid.as_ptr().cast::<c_void>()), Some(&mut buf))
    } as usize;
    String::from_utf16_lossy(&buf[..n.saturating_sub(1).min(buf.len())])
}

/// Authenticode check (embedded or, for .cat files, the catalog's own signature) including
/// revocation. Returns the signer only for a fully valid signature.
pub fn verify_signature(path: &Path) -> Result<Signer, String> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_WHOLECHAIN,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let none = HWND(-1isize as *mut c_void); // INVALID_HANDLE_VALUE: never show UI
    // SAFETY: all structures outlive both calls; the state is closed before returning; the
    // provider pointers are only read while the state is open.
    unsafe {
        let status = WinVerifyTrust(none, &mut action, (&raw mut data).cast());
        let result = if status != 0 {
            Err(format!("0x{:08X}", status as u32))
        } else {
            let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
            let signer = if provider.is_null() {
                std::ptr::null_mut()
            } else {
                WTHelperGetProvSignerFromChain(provider, 0, false, 0)
            };
            if signer.is_null() || (*signer).csCertChain == 0 || (*signer).pasCertChain.is_null() {
                Err("no signer".into())
            } else {
                let cert = (*(*signer).pasCertChain).pCert;
                Ok(Signer {
                    common_name: cert_attr(cert, b"2.5.4.3\0"),
                    organization: cert_attr(cert, b"2.5.4.10\0"),
                })
            }
        };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(none, &mut action, (&raw mut data).cast());
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots() -> Vec<PathBuf> {
        vec![r"C:\Program Files".into(), r"C:\Windows".into(), PathBuf::new()]
    }

    #[test]
    fn trusted_paths_without_prefix_or_traversal_tricks() {
        let ok = [r"C:\Program Files\Dell\x.exe", r"c:\windows\System32\pnputil.exe", r"\\?\C:\Program Files\a.exe"];
        for p in ok {
            assert!(under_any(Path::new(p), &roots()), "{p}");
        }
        let bad = [
            r"C:\Users\u\AppData\Local\Discord\Update.exe",
            r"C:\Program Files\..\Users\Public\x.exe",
            r"C:\Program Files Evil\x.exe",
            r"C:\SWSetup\HPImageAssistant\HPImageAssistant.exe",
            r"Program Files\x.exe",
            "",
        ];
        for p in bad {
            assert!(!under_any(Path::new(p), &roots()), "{p}");
        }
    }

    #[test]
    fn signer_names() {
        let s = |cn: &str, o: &str| Signer { common_name: cn.into(), organization: o.into() };
        assert!(is_driver_signer(&s("Microsoft Windows Hardware Compatibility Publisher", "Microsoft Corporation")));
        assert!(is_driver_signer(&s("ASUSTeK Computer Inc.", "ASUSTeK Computer Inc.")));
        assert!(!is_driver_signer(&s("Evil Corp", "Evil Corp")));
        assert!(!is_driver_signer(&s("Intel Corporation Evil", "Marvellous Apps")));
        assert!(!is_driver_signer(&s("x, CN=Intel Corporation", "")));
        assert!(!is_driver_signer(&Signer::default()));
    }

    #[test]
    fn verifies_real_files_read_only() {
        let dir = std::env::temp_dir().join(format!("omni-sig-{}", unique()));
        std::fs::create_dir(&dir).unwrap();
        let unsigned = dir.join("x.exe");
        std::fs::write(&unsigned, b"MZ").unwrap();
        assert!(verify_signature(&unsigned).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
