//! One time hardening of an elevated process. A UAC elevated process inherits environment
//! variables the unprivileged user controls; children (installers, .NET tools) must not see them.
use std::path::PathBuf;

use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoInitializeSecurity, EOAC_NONE,
    RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows_registry::LOCAL_MACHINE;

use crate::{paths, store};

/// Profiler and runtime hooks that make .NET processes load code of the caller's choice.
const HOOKS: [&str; 7] = ["COR_", "CORECLR_", "COMPLUS_", "DOTNET_", "PSMODULEPATH", "__COMPAT_LAYER", "PATHEXT"];

fn machine_path() -> String {
    let system = paths::system32();
    let windows = paths::windows_dir();
    let base = format!("{};{}", system.display(), windows.display());
    let configured = LOCAL_MACHINE
        .open(r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment")
        .and_then(|k| k.get_string("Path"))
        .unwrap_or_default();
    // Unexpanded entries refer to system variables only; drop them instead of expanding.
    let extra: Vec<&str> = configured.split(';').filter(|p| !p.is_empty() && !p.contains('%')).collect();
    format!("{base};{}", extra.join(";"))
}

/// Must run before any other thread exists. Returns the private temp folder.
pub fn harden_process() -> std::io::Result<PathBuf> {
    let data = paths::machine_data();
    store::harden(&data)?;
    let temp = data.join("tmp");
    if store::is_reparse(&temp) {
        std::fs::remove_dir(&temp)?;
    }
    std::fs::create_dir_all(&temp)?;
    let names: Vec<String> = std::env::vars_os()
        .filter_map(|(k, _)| k.into_string().ok())
        .filter(|k| {
            let upper = k.to_ascii_uppercase();
            HOOKS.iter().any(|h| upper.starts_with(h))
        })
        .collect();
    // SAFETY: called from `main` while the process is still single threaded.
    unsafe {
        for name in names {
            std::env::remove_var(name);
        }
        std::env::set_var("PATHEXT", ".COM;.EXE;.BAT;.CMD");
        std::env::set_var("PATH", machine_path());
        std::env::set_var("TEMP", &temp);
        std::env::set_var("TMP", &temp);
        std::env::set_var("WINDIR", paths::windows_dir());
        std::env::set_var("SystemRoot", paths::windows_dir());
    }
    // COM security for the whole process (restore points, Windows Update, task scheduler).
    // SAFETY: plain initialisation calls, errors mean "already set" and are fine.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = CoInitializeSecurity(
            None,
            -1,
            None,
            None,
            RPC_C_AUTHN_LEVEL_DEFAULT,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
            None,
        );
    }
    Ok(temp)
}
