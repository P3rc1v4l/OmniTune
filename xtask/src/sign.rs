//! Authenticode signature for the release build, only if a certificate is configured
//! (docs/CODE_SIGNING.md). The setup file is a copy of the program and carries the same signature.
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use crate::root;

fn signtool() -> Result<PathBuf, String> {
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut found: Vec<PathBuf> = fs::read_dir(&kits)
        .map_err(|e| format!("no Windows SDK: {e}"))?
        .flatten()
        .map(|e| e.path().join(r"x64\signtool.exe"))
        .filter(|p| p.is_file())
        .collect();
    found.sort();
    found.pop().ok_or_else(|| "signtool.exe not found".into())
}

fn base64(text: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let (mut bits, mut have) = (0u32, 0);
    for c in text.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err("certificate is not base64".into()),
        };
        bits = (bits << 6) | u32::from(value);
        have += 6;
        if have >= 8 {
            have -= 8;
            out.push((bits >> have) as u8);
        }
    }
    Ok(out)
}

pub fn run() -> Result<(), String> {
    let Some(encoded) = std::env::var("SIGN_PFX_BASE64").ok().filter(|v| !v.is_empty()) else {
        println!("::notice::No signing certificate configured - unsigned build (docs/CODE_SIGNING.md).");
        return Ok(());
    };
    let password = std::env::var("SIGN_PFX_PASSWORD").map_err(|_| "SIGN_PFX_PASSWORD is not set")?;
    let pfx = std::env::temp_dir().join(format!("codesign-{}.pfx", std::process::id()));
    fs::write(&pfx, base64(&encoded)?).map_err(|e| e.to_string())?;
    let exe = root().join(r"target\release\OmniTune.exe");
    let signed = signtool().and_then(|tool| {
        let step = |args: &[&str]| {
            let ok = Command::new(&tool).args(args).arg(&exe).status().is_ok_and(|s| s.success());
            ok.then_some(()).ok_or_else(|| format!("signtool {} failed", args[0]))
        };
        step(&[
            "sign", "/fd", "SHA256", "/f", &pfx.to_string_lossy(), "/p", &password,
            "/tr", "http://timestamp.digicert.com", "/td", "SHA256",
        ])?;
        step(&["verify", "/pa"])
    });
    let _ = fs::remove_file(&pfx);
    signed
}
