//! One time hardening of an elevated process. A UAC elevated process inherits environment
//! variables the unprivileged user controls; children (installers, .NET tools) must not see them.
use std::ffi::OsString;
use std::path::PathBuf;

use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoInitializeSecurity, EOAC_NONE,
    RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows_registry::LOCAL_MACHINE;

use crate::{paths, store};

/// Descriptive variables that no program loads code from. Everything else is dropped and, where
/// programs need it, set again from Windows itself: a UAC elevated process inherits whatever the
/// unprivileged user put into the environment (profiler hooks, `ChocolateyInstall`, `ComSpec`).
const KEPT: [&str; 10] = [
    "COMPUTERNAME", "NUMBER_OF_PROCESSORS", "OS", "PROCESSOR_ARCHITECTURE", "PROCESSOR_IDENTIFIER",
    "PROCESSOR_LEVEL", "PROCESSOR_REVISION", "SESSIONNAME", "USERDOMAIN", "USERNAME",
];

fn machine_path() -> String {
    let system = paths::system32();
    let windows = paths::windows_dir();
    let base = format!(
        "{};{};{}",
        system.display(),
        windows.display(),
        system.join(r"WindowsPowerShell\v1.0").display()
    );
    let configured = LOCAL_MACHINE
        .open(r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment")
        .and_then(|k| k.get_string("Path"))
        .unwrap_or_default();
    // Unexpanded entries refer to system variables only; drop them instead of expanding.
    let extra: Vec<&str> = configured.split(';').filter(|p| !p.is_empty() && !p.contains('%')).collect();
    format!("{base};{}", extra.join(";"))
}

fn trusted_variables(temp: &std::path::Path) -> Vec<(&'static str, OsString)> {
    let windows = paths::windows_dir();
    let drive: String = windows.to_string_lossy().chars().take(2).collect();
    let program_files = paths::program_files();
    let program_files_x86 = paths::program_files_x86();
    let program_data = paths::program_data();
    let profile = paths::profile();
    let modules = [
        paths::system32().join(r"WindowsPowerShell\v1.0\Modules"),
        program_files.join(r"WindowsPowerShell\Modules"),
    ];
    let modules = modules.map(|p| p.display().to_string()).join(";");
    vec![
        ("SystemDrive", drive.into()),
        ("SystemRoot", windows.clone().into()),
        ("windir", windows.into()),
        ("ComSpec", paths::tool("cmd.exe").into()),
        ("PATH", machine_path().into()),
        ("PATHEXT", ".COM;.EXE;.BAT;.CMD".into()),
        ("PSModulePath", modules.into()),
        ("TEMP", temp.into()),
        ("TMP", temp.into()),
        ("ProgramData", program_data.clone().into()),
        ("ALLUSERSPROFILE", program_data.clone().into()),
        ("ProgramFiles", program_files.clone().into()),
        ("ProgramW6432", program_files.clone().into()),
        ("ProgramFiles(x86)", program_files_x86.clone().into()),
        ("CommonProgramFiles", program_files.join("Common Files").into()),
        ("CommonProgramW6432", program_files.join("Common Files").into()),
        ("CommonProgramFiles(x86)", program_files_x86.join("Common Files").into()),
        ("PUBLIC", profile.parent().map(|p| p.join("Public")).unwrap_or_default().into()),
        ("USERPROFILE", profile.into()),
        ("APPDATA", paths::roaming_app_data().into()),
        ("LOCALAPPDATA", paths::local_app_data().into()),
        ("ChocolateyInstall", program_data.join("chocolatey").into()),
    ]
}

/// Replaces the inherited environment by a trusted one. Must run while there is only one thread.
pub fn clean_environment(temp: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(temp)?;
    apply_variables(temp);
    Ok(())
}

fn apply_variables(temp: &std::path::Path) {
    let inherited: Vec<OsString> = std::env::vars_os()
        .map(|(k, _)| k)
        .filter(|k| {
            let name = k.to_string_lossy();
            // Names starting with "=" hold the current folder per drive.
            !name.starts_with('=') && !KEPT.iter().any(|keep| name.eq_ignore_ascii_case(keep))
        })
        .collect();
    let trusted = trusted_variables(temp);
    // SAFETY: called from `main` while the process is still single threaded.
    unsafe {
        for name in inherited {
            std::env::remove_var(name);
        }
        for (name, value) in trusted {
            std::env::set_var(name, value);
        }
    }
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
    apply_variables(&temp);
    com_security();
    Ok(temp)
}

/// COM security for the whole process (restore points, Windows Update, task scheduler). Set from a
/// parked thread of its own: the window needs the main thread for OLE (drag and drop), which fails
/// on a thread that already joined the multithreaded apartment.
fn com_security() {
    let (ready, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        initialise_com();
        let _ = ready.send(());
        // Keeps the multithreaded apartment alive for threads that do not initialise COM.
        loop {
            std::thread::park();
        }
    });
    let _ = wait.recv();
}

fn initialise_com() {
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
}
