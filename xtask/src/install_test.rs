//! CI only, it installs software: installs the published 3.2.0, updates it to the freshly built
//! package the way 3.2.0 and Alerion Hub do, moves it, and uninstalls.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use windows_registry::{CURRENT_USER, LOCAL_MACHINE};

use crate::root;

const OLD: &str = "https://github.com/P3rc1v4l/OmniTune/releases/download/v3.2.0/OmniTune-v3.2.0.zip";
const UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\OmniTune";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

struct Test {
    failed: Vec<String>,
    program_files: PathBuf,
    program_data: PathBuf,
    system32: PathBuf,
}

impl Test {
    fn check(&mut self, ok: bool, name: &str) {
        println!("{} {name}", if ok { "ok  " } else { "FAIL" });
        if !ok {
            self.failed.push(name.to_string());
        }
    }

    fn tool(&self, name: &str, args: &[&str]) -> Result<String, String> {
        let out = Command::new(self.system32.join(name)).args(args).output().map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        if out.status.success() { Ok(text) } else { Err(format!("{name} {args:?}: {}", out.status)) }
    }

    /// `powershell -File Install.ps1`, exactly as 3.2.0's self update and Alerion Hub call it.
    fn script(&self, package: &Path, extra: &[&str]) -> bool {
        let shell = self.system32.join(r"WindowsPowerShell\v1.0");
        let modules = format!(
            "{};{}",
            self.program_files.join(r"WindowsPowerShell\Modules").display(),
            shell.join("Modules").display()
        );
        let code = Command::new(shell.join("powershell.exe"))
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(package.join("Install.ps1"))
            .args(["-Quiet", "-NoLaunch"])
            .args(extra)
            .env("PSModulePath", modules)
            .current_dir(&self.system32)
            .stdin(Stdio::null())
            .status();
        println!("installer: {code:?}");
        code.is_ok_and(|s| s.success())
    }

    fn installed_version(&self) -> String {
        LOCAL_MACHINE.open(UNINSTALL).and_then(|k| k.get_string("DisplayVersion")).unwrap_or_default()
    }

    /// What Apps & Features runs.
    fn uninstall(&mut self) {
        let line = LOCAL_MACHINE.open(UNINSTALL).and_then(|k| k.get_string("UninstallString")).unwrap_or_default();
        let parts = line.strip_prefix('"').and_then(|l| l.split_once('"'));
        self.check(parts.is_some_and(|p| p.1.trim() == "--uninstall"), "uninstall command points at the program");
        if let Some((exe, args)) = parts {
            let _ = Command::new(exe).args(args.split_whitespace()).status();
        }
        std::thread::sleep(Duration::from_secs(20));
    }

    fn log(&self, path: &Path) {
        println!("{}", fs::read_to_string(path).unwrap_or_default());
    }
}

fn unzip(zip: &Path, to: &Path) -> Result<(), String> {
    let _ = fs::remove_dir_all(to);
    fs::create_dir_all(to).map_err(|e| e.to_string())?;
    zip::ZipArchive::new(fs::File::open(zip).map_err(|e| e.to_string())?)
        .and_then(|mut z| z.extract(to))
        .map_err(|e| e.to_string())
}

fn history(data: &Path) -> usize {
    fs::read_dir(data.join("history")).map_or(0, Iterator::count)
}

pub fn run() -> Result<(), String> {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return Err("This test changes the system and runs only on CI.".into());
    }
    let version = env!("CARGO_PKG_VERSION");
    let root = root();
    let zip = root.join(format!(r"dist\OmniTune-v{version}.zip"));
    let setup = root.join(format!(r"dist\OmniTune-Setup-v{version}.exe"));
    let mut t = Test {
        failed: Vec::new(),
        program_files: omni_sys::paths::program_files(),
        program_data: omni_sys::paths::program_data(),
        system32: omni_sys::paths::system32(),
    };
    let target = t.program_files.join("OmniTune");
    let data = t.program_data.join("OmniTune");
    let temp = PathBuf::from(std::env::var_os("RUNNER_TEMP").ok_or("no RUNNER_TEMP")?);
    let old_zip = temp.join("old.zip");
    t.tool("curl.exe", &["-sSfL", "-o", &old_zip.to_string_lossy(), OLD])?;
    let old = temp.join("old");
    unzip(&old_zip, &old)?;
    // Where the 3.2.0 self update unpacks what it downloaded.
    let staged = t.program_files.join(r"OmniTune-Update").join(version).join("x");

    println!("---- 3.2.0, then its own self update");
    let ok = t.script(&old, &[]);
    t.check(ok && t.installed_version() == "3.2.0", "3.2.0 installed");
    let machine = data.join("machine.json");
    fs::write(&machine, r#"{"excluded":["winget|Mozilla.Firefox"],"schedule":{"frequency":"Weekly","cleanup":["temp-user"],"install_updates":false}}"#)
        .map_err(|e| e.to_string())?;
    unzip(&zip, &staged)?;
    let ok = t.script(&staged, &[]);
    t.check(ok, "installer exit code");
    t.check(t.installed_version() == version && target.join("OmniTune.exe").is_file(), "updated from 3.2.0");
    t.check(!target.join("Uninstall.ps1").exists(), "no scripts left in the program folder");
    t.check(fs::read_to_string(&machine).is_ok_and(|m| m.contains("Mozilla.Firefox")), "settings kept");

    println!("---- unpacked into a folder normal programs can write to (Alerion Hub)");
    let loose = temp.join("loose");
    unzip(&zip, &loose)?;
    let ok = t.script(&loose, &[]);
    t.check(ok && target.join("OmniTune.exe").is_file(), "installed from a loose folder");

    println!("---- a failing installation reports it");
    let ok = t.script(&loose, &["-Target", r"C:\Windows\x"]);
    t.check(!ok, "exit code of a refused target");

    println!("---- unattended run of the installed program");
    let exe = target.join("OmniTune.exe");
    let ok = Command::new(&exe).arg("--scheduled").status().is_ok_and(|s| s.success());
    t.check(ok && history(&data) > 0, "scheduled cleanup ran");
    let mut window = Command::new(&exe).spawn().map_err(|e| e.to_string())?;
    std::thread::sleep(Duration::from_secs(15));
    // 101 = panic; no OpenGL on this machine is possible.
    let code = window.try_wait().map_err(|e| e.to_string())?.and_then(|s| s.code());
    t.check(code != Some(101), "window did not panic");
    let _ = window.kill();

    println!("---- new self update while the run lock is held");
    let live = Command::new("cargo")
        .args(["test", "-p", "omni-sys", "--locked", "live_installer_waits", "--", "--ignored", "--nocapture"])
        .env("OMNI_PACKAGE", &zip)
        .current_dir(&root)
        .status();
    t.check(live.is_ok_and(|s| s.success()), "self update installer waits for the lock and installs");
    std::thread::sleep(Duration::from_secs(20));

    println!("---- move into a chosen folder below one that normal users may rename");
    let base = PathBuf::from(r"C:\OmniTest");
    let parent = base.join("Installationen");
    fs::create_dir_all(&parent).map_err(|e| e.to_string())?;
    let password = format!("Om!{}{}aZ", std::process::id(), history(&data) + 4711);
    t.tool("net.exe", &["user", "omniowner", &password, "/add"])?;
    let p = parent.to_string_lossy().into_owned();
    // The shape of D:\Installationen: owned by a normal account, separate entries for the folder
    // itself and for what lies below it.
    t.tool("icacls.exe", &[
        &p, "/inheritance:r", "/grant", "*S-1-5-32-544:(F)", "*S-1-5-32-544:(OI)(CI)(IO)(F)", "*S-1-5-18:(F)",
        "*S-1-5-18:(OI)(CI)(IO)(F)", "*S-1-5-11:(M)", "*S-1-5-11:(OI)(CI)(IO)(M)", "*S-1-5-32-545:(RX)",
        "*S-1-5-32-545:(OI)(CI)(IO)(RX)", "/q",
    ])?;
    fs::create_dir_all(parent.join(r"Game\save")).map_err(|e| e.to_string())?;
    fs::write(parent.join(r"Game\save\file.txt"), "keep").map_err(|e| e.to_string())?;
    fs::write(parent.join("sibling.txt"), "keep").map_err(|e| e.to_string())?;
    t.tool("icacls.exe", &[&p, "/setowner", "omniowner", "/q"])?;
    let neighbours = ["Game", r"Game\save", r"Game\save\file.txt", "sibling.txt"].map(|n| parent.join(n));
    let rights = |t: &Test| -> Vec<String> {
        neighbours.iter().map(|n| t.tool("icacls.exe", &[&n.to_string_lossy()]).unwrap_or_default()).collect()
    };
    let before = rights(&t);
    let entries = history(&data);
    let chosen = parent.join("OmniTune");
    let ok = t.script(&staged_copy(&zip, &staged)?, &["-Target", &p]);
    t.log(&chosen.join("install.log"));
    t.check(ok && chosen.join(r"app\OmniTune.exe").is_file(), "moved into the chosen folder");
    t.check(!target.join("OmniTune.exe").exists(), "old program folder gone after the move");
    t.check(!data.join("machine.json").exists(), "old data gone after the move");
    t.check(history(&chosen.join("data")) == entries && chosen.join(r"data\machine.json").is_file(), "history and settings moved");
    let task = t.tool("schtasks.exe", &["/query", "/tn", r"\OmniTune\Wartung", "/xml"]).unwrap_or_default();
    println!("{task}");
    let may = Command::new(chosen.join(r"app\OmniTune.exe")).arg("--check-install").status().is_ok_and(|s| s.success());
    t.check(may, "the moved copy may elevate");
    let above = omni_sys::setup::describe(&parent).map_err(|e| e.to_string())?;
    println!("{above}");
    t.check(above.starts_with("O:BA"), "the folder above has a protected owner");
    t.check(!above.contains("(A;;0x1301bf;;;AU)"), "the folder above can no longer be renamed by users");
    t.check(rights(&t) == before, "neighbour rights unchanged");
    let log = fs::read_to_string(t.program_files.join("OmniTune-install.log")).unwrap_or_default();
    t.check(log.contains("rights before"), "old rights logged");
    let kept = LOCAL_MACHINE.open(r"SOFTWARE\OmniTune\ProtectedFolders").and_then(|k| k.get_string(&p));
    t.check(kept.is_ok(), "old rights kept in the registry");
    let ok = t.script(&staged_copy(&zip, &staged)?, &[]);
    t.check(ok && chosen.join(r"app\OmniTune.exe").is_file() && !target.join("OmniTune.exe").exists(), "update stays in the chosen folder");
    t.uninstall();
    t.check(!chosen.exists(), "chosen folder removed");
    t.check(parent.join("sibling.txt").is_file(), "neighbours untouched");
    t.check(LOCAL_MACHINE.open(r"SOFTWARE\OmniTune").and_then(|k| k.get_string("Root")).is_err(), "location record removed");

    println!("---- a chosen folder whose parents do not exist yet");
    let deep = base.join(r"New\Deeper");
    let ok = t.script(&staged_copy(&zip, &staged)?, &["-Target", &deep.to_string_lossy()]);
    let exe_there = deep.join(r"OmniTune\app\OmniTune.exe");
    let may = Command::new(&exe_there).arg("--check-install").status().is_ok_and(|s| s.success());
    t.check(ok && may, "new parent folders are protected and the copy may elevate");
    t.uninstall();

    println!("---- 3.2.0 in a chosen folder, then its own self update");
    let second = base.join("Second");
    fs::create_dir_all(&second).map_err(|e| e.to_string())?;
    let ok = t.script(&old, &["-Target", &second.to_string_lossy()]);
    t.check(ok && second.join(r"OmniTune\app\OmniTune.exe").is_file(), "3.2.0 installed in a chosen folder");
    let ok = t.script(&staged_copy(&zip, &staged)?, &[]);
    t.check(ok && t.installed_version() == version, "updated in the chosen folder");
    t.uninstall();
    t.check(!second.join("OmniTune").exists(), "chosen folder removed again");

    println!("---- setup file, default place");
    let ok = Command::new(&setup).status().is_ok_and(|s| s.success());
    t.check(ok && exe.is_file() && t.installed_version() == version, "setup file installs");
    std::thread::sleep(Duration::from_secs(5));
    CURRENT_USER
        .create(RUN)
        .and_then(|k| k.set_string("OmniTune Updates", format!("\"{}\" --notify", exe.display())))
        .map_err(|e| e.to_string())?;
    t.uninstall();
    t.check(!target.exists(), "uninstalled");
    t.check(t.tool("schtasks.exe", &["/query", "/tn", r"\OmniTune\Wartung"]).is_err(), "task removed");
    t.check(CURRENT_USER.open(RUN).and_then(|k| k.get_string("OmniTune Updates")).is_err(), "sign-in entry removed");
    t.check(LOCAL_MACHINE.open(UNINSTALL).is_err(), "Apps & Features entry removed");

    if t.failed.is_empty() { Ok(()) } else { Err(format!("Installation test failed: {}", t.failed.join(", "))) }
}

/// A fresh copy of the package where a self update would put it (the installer removes it).
fn staged_copy(zip: &Path, to: &Path) -> Result<PathBuf, String> {
    std::thread::sleep(Duration::from_secs(10));
    unzip(zip, to)?;
    Ok(to.to_path_buf())
}
