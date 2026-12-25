//! Installs, updates and removes OmniTune. The program is its own installer: the setup file and the
//! package are this executable, started with `--install`.
//!
//! `<root>\app` holds the program, `<root>\data` what only administrators change and
//! `<root>\user\<sid>` the rest. Without a chosen folder it is Program Files and ProgramData.
mod acl;
mod process;

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use omni_core::{Lang, product};
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumeInformationW};
use windows::core::HSTRING;
use windows_registry::{CURRENT_USER, LOCAL_MACHINE};

use crate::{elevated, paths, store};

const ROOT_KEY: &str = r"SOFTWARE\OmniTune";
const UNINSTALL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\OmniTune";
const EXE: &str = "OmniTune.exe";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Exit codes, kept from the installer script.
pub const FAILED: i32 = 1;
pub const BAD_TARGET: i32 = 3;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Options {
    /// Self update and Alerion Hub: waits for a running operation, no message boxes.
    pub quiet: bool,
    pub no_launch: bool,
    /// Nobody is at the machine: never ask.
    pub unattended: bool,
    pub keep_data: bool,
    pub target: Option<String>,
}

impl Options {
    /// Unknown switches are refused: a typo must not turn into a different installation.
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut o = Self::default();
        let mut rest = args.iter();
        while let Some(arg) = rest.next() {
            match arg.as_str() {
                "--quiet" => o.quiet = true,
                "--no-launch" => o.no_launch = true,
                "--unattended" => o.unattended = true,
                "--keep-data" => o.keep_data = true,
                "--target" => o.target = Some(rest.next().ok_or("--target needs a folder")?.clone()),
                other => return Err(format!("unknown option {other}")),
            }
        }
        Ok(o)
    }
}

pub use acl::describe;
pub use process::pick_folder;

pub fn default_target() -> PathBuf {
    paths::program_files().join(product::NAME)
}

/// Staging folder for installers: inside Program Files, so no normal program can write to it.
fn staging() -> PathBuf {
    paths::program_files().join("OmniTune-Update")
}

fn german() -> bool {
    store::system_language() == Lang::De
}

fn say(de: &str, en: &str) -> String {
    if german() { de.into() } else { en.into() }
}

/// What the user typed or picked, as the folder OmniTune would get. `None` if it is no full path.
pub fn resolve_root(text: &str) -> Option<PathBuf> {
    let text = text.trim().trim_matches('"');
    let path = Path::new(text);
    if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        || !path.has_root()
    {
        return None;
    }
    let mut full = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                full.pop();
            }
            other => full.push(other),
        }
    }
    let named = full.file_name().is_some_and(|n| n.eq_ignore_ascii_case(product::NAME));
    Some(if named { full } else { full.join(product::NAME) })
}

fn fixed_ntfs(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else { return false };
    let drive = HSTRING::from(format!("{}\\", prefix.as_os_str().to_string_lossy()));
    let mut system = [0u16; 16];
    // SAFETY: NUL terminated drive root; the buffer length is passed with the slice.
    unsafe {
        // 3 = DRIVE_FIXED
        GetDriveTypeW(&drive) == 3
            && GetVolumeInformationW(&drive, None, None, None, None, Some(&mut system)).is_ok()
            && String::from_utf16_lossy(&system).trim_end_matches('\0') == "NTFS"
    }
}

/// Why this folder cannot hold the installation; `None` if it can.
pub fn root_problem(path: &Path) -> Option<String> {
    if !fixed_ntfs(path) {
        return Some(say("Nur fest eingebaute NTFS-Laufwerke.", "Only built-in NTFS drives."));
    }
    if crate::programs::common::under(path, &paths::windows_dir(), false) {
        return Some(say("Nicht in den Windows-Ordner.", "Not inside the Windows folder."));
    }
    if let Some(link) = path.ancestors().find(|d| d.parent().is_some() && store::is_reparse(d)) {
        return Some(format!("{} {}", say("Verknüpfter Ordner im Pfad:", "Linked folder in the path:"), link.display()));
    }
    let ours = ["app", "app.new", "app.bak", "data", "user", "install.log"];
    let foreign = fs::read_dir(path).into_iter().flatten().flatten().any(|e| {
        !ours.iter().any(|o| e.file_name().eq_ignore_ascii_case(o))
    });
    foreign.then(|| say("Der Ordner enthält andere Dateien.", "The folder contains other files."))
}

/// The folder suggested by the question at the first installation.
pub fn suggestion() -> PathBuf {
    let collected = Path::new(r"D:\Installationen");
    if collected.is_dir() { collected.join(product::NAME) } else { default_target() }
}

struct Log {
    path: PathBuf,
    last: String,
}

impl Log {
    fn new() -> Self {
        let path = paths::program_files().join("OmniTune-install.log");
        if fs::metadata(&path).is_ok_and(|m| m.len() > 512 * 1024) {
            let _ = fs::remove_file(&path);
        }
        Self { path, last: String::new() }
    }

    fn line(&mut self, text: &str) {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = writeln!(f, "{}  {text}", process::timestamp());
        }
        self.last = text.to_string();
    }
}

struct Failure {
    code: i32,
    text: String,
}

fn abort(text: impl Into<String>) -> Failure {
    Failure { code: FAILED, text: text.into() }
}

fn io_abort(what: &str) -> impl Fn(io::Error) -> Failure + '_ {
    move |e| abort(format!("{what}: {e}"))
}

/// Starts this program again with administrator rights, waits and returns its exit code.
pub fn elevate(args: &[String]) -> i32 {
    process::run_elevated(args).unwrap_or(FAILED)
}

/// Deletes folders a few seconds from now: a running program cannot remove its own file.
fn delete_later(folders: &[&Path]) {
    let list: Vec<String> =
        folders.iter().map(|f| format!("rd /s /q \"{}\"", f.display())).collect();
    if list.is_empty() {
        return;
    }
    let _ = Command::new(paths::tool("cmd.exe"))
        .raw_arg(format!("/d /c \"ping -n 8 127.0.0.1 >nul & {}\"", list.join(" & ")))
        .current_dir(paths::system32())
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// Copies this program into the staging folder, from where it can be run safely.
fn staged_copy(purpose: &str) -> io::Result<PathBuf> {
    let base = staging();
    if store::is_reparse(&base) {
        return Err(io::Error::other("OmniTune-Update is a link"));
    }
    let dir = base.join(format!("{purpose}-{}", std::process::id()));
    fs::create_dir_all(&dir)?;
    let exe = dir.join(EXE);
    fs::copy(std::env::current_exe()?, &exe)?;
    unblock(&exe);
    Ok(exe)
}

/// Drops the "came from the internet" mark, as the script did with Unblock-File.
fn unblock(file: &Path) {
    let mut stream = file.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    let _ = fs::remove_file(stream);
}

/// The first copy of the installer may lie in a folder where others can plant a DLL or swap files.
/// Everything that matters runs from a copy in Program Files.
pub fn relocate_installer(args: &[String]) -> Option<i32> {
    let exe = std::env::current_exe().ok()?;
    if !crate::programs::common::user_writable(&exe) {
        return None;
    }
    let code = staged_copy("setup").and_then(|copy| {
        let status = Command::new(&copy).args(args).current_dir(paths::system32()).status();
        if let Some(dir) = copy.parent() {
            delete_later(&[dir]);
        }
        status.map(|s| s.code().unwrap_or(FAILED))
    });
    Some(code.unwrap_or(FAILED))
}

/// Where the chosen folder is recorded, and whether the question was asked already.
fn record() -> (Option<PathBuf>, bool) {
    let Ok(key) = LOCAL_MACHINE.open(ROOT_KEY) else { return (None, false) };
    let root = key.get_string("Root").ok().map(PathBuf::from).filter(|p| p.is_absolute() && p.parent().is_some());
    (root, key.get_u32("Asked").is_ok_and(|v| v != 0))
}

/// Holds the run lock of the installed program; waits while it is busy.
fn wait_for_lock(data: &Path, limit: Duration) -> Result<Option<File>, Failure> {
    let dir = data.join("private");
    if !dir.is_dir() {
        return Ok(None);
    }
    let start = Instant::now();
    loop {
        match OpenOptions::new().read(true).write(true).create(true).truncate(false).share_mode(0).open(dir.join("run.lock")) {
            Ok(file) => return Ok(Some(file)),
            Err(_) if start.elapsed() < limit => std::thread::sleep(Duration::from_secs(3)),
            Err(_) => {
                return Err(abort(say(
                    "OmniTune arbeitet gerade - bitte erneut versuchen, wenn es fertig ist.",
                    "OmniTune is busy - please try again when it has finished.",
                )));
            }
        }
    }
}

/// Runs the installed program with one switch; true if it reported success.
fn helper(exe: &Path, switch: &str) -> bool {
    Command::new(exe)
        .arg(switch)
        .current_dir(paths::system32())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success())
}

fn remove_tree(path: &Path) -> io::Result<()> {
    // Links inside are removed, never followed.
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(_) => Ok(()),
    }
}

fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

fn shortcut_dirs() -> [PathBuf; 2] {
    [paths::desktop(), paths::common_start_menu()]
}

/// Files that go next to the program.
pub struct Extras<'a> {
    pub files: &'a [(&'a str, &'a str)],
}

/// Puts the new files next to the target, checks that they start and swaps the folders.
fn place(target: &Path, extras: &Extras<'_>) -> Result<PathBuf, Failure> {
    let staged = suffixed(target, ".new");
    let backup = suffixed(target, ".bak");
    let failed = io_abort("copy");
    // A run that was interrupted between the two renames left only the backup: bring it back first.
    if !target.exists() && backup.exists() {
        fs::rename(&backup, target).map_err(&failed)?;
    }
    remove_tree(&staged).map_err(&failed)?;
    remove_tree(&backup).map_err(&failed)?;
    fs::create_dir_all(&staged).map_err(&failed)?;
    let exe = staged.join(EXE);
    fs::copy(std::env::current_exe().map_err(&failed)?, &exe).map_err(&failed)?;
    unblock(&exe);
    fs::write(staged.join("VERSION"), format!("{}\n", product::VERSION)).map_err(&failed)?;
    for (name, content) in extras.files {
        fs::write(staged.join(name), content).map_err(&failed)?;
    }
    // The new program has to start and report its version before anything is replaced.
    let reported = Command::new(&exe).arg("--version").current_dir(paths::system32()).creation_flags(CREATE_NO_WINDOW).output();
    let good = reported.as_ref().is_ok_and(|o| {
        o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == product::VERSION
    });
    if !good {
        let _ = remove_tree(&staged);
        return Err(abort(say(
            "Das neue Programm startet nicht richtig - nichts wurde geändert.",
            "The new program did not start correctly - nothing was changed.",
        )));
    }
    if target.exists() {
        fs::rename(target, &backup).map_err(&failed)?;
    }
    if let Err(e) = fs::rename(&staged, target) {
        let _ = fs::rename(&backup, target);
        return Err(abort(format!("Could not put the new files in place: {e}")));
    }
    Ok(backup)
}

fn register(exe: &Path, target: &Path) -> io::Result<()> {
    for dir in shortcut_dirs() {
        crate::programs::common::create_shortcut(
            &dir.join("OmniTune.lnk"),
            exe,
            "",
        )
        .map_err(|e| io::Error::other(e.message()))?;
    }
    let failed = |e: windows_registry::Result<()>| e.map_err(|e| io::Error::other(e.to_string()));
    let key = LOCAL_MACHINE.create(UNINSTALL_KEY).map_err(|e| io::Error::other(e.to_string()))?;
    failed(key.set_string("DisplayName", product::NAME))?;
    failed(key.set_string("DisplayVersion", product::VERSION))?;
    failed(key.set_string("Publisher", "ALERION Studios"))?;
    failed(key.set_string("DisplayIcon", exe.display().to_string()))?;
    failed(key.set_string("InstallLocation", target.display().to_string()))?;
    failed(key.set_string("UninstallString", format!("\"{}\" --uninstall", exe.display())))?;
    failed(key.set_u32("NoModify", 1))?;
    failed(key.set_u32("NoRepair", 1))
}

fn install_steps(
    o: &Options,
    extras: &Extras<'_>,
    ask: impl FnOnce(&Path) -> Option<PathBuf>,
    log: &mut Log,
) -> Result<(), Failure> {
    let (old_root, asked) = record();
    let default = default_target();

    // ---- where to: asked once, then remembered
    let mut root = old_root.clone();
    let mut remember = false;
    if root.is_none() {
        let choice = if let Some(text) = &o.target {
            let chosen = if Path::new(text.trim_end_matches('\\')).as_os_str().eq_ignore_ascii_case(default.as_os_str()) {
                Some(default.clone())
            } else {
                resolve_root(text)
            };
            let chosen = chosen.ok_or_else(|| Failure { code: BAD_TARGET, text: "Target is no full path".into() })?;
            if chosen != default
                && let Some(why) = root_problem(&chosen) {
                    return Err(Failure { code: BAD_TARGET, text: format!("Target not usable: {why}") });
                }
            Some(chosen)
        } else if asked || o.unattended {
            None
        } else {
            ask(&suggestion())
        };
        if let Some(chosen) = choice {
            remember = true;
            if chosen != default {
                root = Some(chosen);
            }
        }
    }
    let target = root.as_ref().map_or(default.clone(), |r| r.join("app"));
    let old_target = old_root.as_ref().map_or(default, |r| r.join("app"));
    let old_data = old_root.as_ref().map_or_else(paths::default_machine_data, |r| r.join("data"));

    if let (Some(root), None) = (&root, &old_root) {
        // New chosen folder: closed to normal programs before anything is written into it.
        acl::protect_parents(root, &mut |line| log.line(line))
            .and_then(|()| acl::prepare_root(root))
            .map_err(io_abort(&say("Der Ordner konnte nicht geschützt werden", "The chosen folder could not be protected")))?;
    }
    if let Some(root) = root.as_ref().filter(|r| r.is_dir()) {
        log.path = root.join("install.log");
    }

    // ---- wait for running operations, then close the program
    let limit = Duration::from_secs(if o.quiet { 3600 } else { 60 });
    let lock = wait_for_lock(&old_data, limit)?;
    let folders = [target.as_path(), old_target.as_path()];
    let was_open = process::stop_running(&folders);

    // ---- copy next to the target, then swap
    let backup = place(&target, extras)?;
    let exe = target.join(EXE);
    drop(lock);

    // The program reads the chosen folder from here; --migrate then moves the data into it.
    if remember {
        // `create` opens an existing key and keeps what is in it, the recorded rights included.
        let written = LOCAL_MACHINE.create(ROOT_KEY).and_then(|key| {
            key.set_u32("Asked", 1)?;
            root.as_ref().map_or(Ok(()), |r| key.set_string("Root", r.display().to_string()))
        });
        written.map_err(|e| abort(e.to_string()))?;
    }

    // ---- data folder, migration, task
    if !helper(&exe, "--migrate") {
        let _ = remove_tree(&target);
        if backup.exists() {
            let _ = fs::rename(&backup, &target);
        }
        if remember
            && let Ok(key) = LOCAL_MACHINE.create(ROOT_KEY) {
                let _ = key.remove_value("Root");
                let _ = key.remove_value("Asked");
            }
        return Err(abort(say(
            "Einstellungen konnten nicht vorbereitet werden - die bisherige Version bleibt.",
            "Settings could not be prepared - the previous version was kept.",
        )));
    }
    let _ = remove_tree(&backup);
    if !helper(&exe, "--apply-schedule") {
        log.line("WARN: maintenance task could not be registered");
    }
    register(&exe, &target).map_err(io_abort("registration"))?;

    // The program has moved: the old copy goes.
    if old_target != target {
        let _ = remove_tree(&old_target);
    }
    // Packages of earlier updates, except the one this installer is running from.
    if let Ok(me) = std::env::current_exe() {
        let stale: Vec<PathBuf> = fs::read_dir(staging())
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| !crate::programs::common::under(&me, p, true))
            .collect();
        for dir in &stale {
            let _ = remove_tree(dir);
        }
    }
    // The package this installer came in (self update, setup file) has served its purpose.
    if let Some(dir) = std::env::current_exe().ok().and_then(|me| me.parent().map(Path::to_path_buf))
        && crate::programs::common::under(&dir, &staging(), true) {
            delete_later(&[&dir]);
        }
    if !o.no_launch || was_open {
        // Through Explorer, so the window starts without administrator rights.
        let _ = Command::new(paths::windows_dir().join("explorer.exe")).arg(&exe).spawn();
    }
    Ok(())
}

/// Needs administrator rights. `ask` shows the folder question and returns the choice.
pub fn install(o: &Options, extras: &Extras<'_>, ask: impl FnOnce(&Path) -> Option<PathBuf>) -> i32 {
    let mut log = Log::new();
    // Read before the environment is cleared: on the build server nobody can answer.
    let mut o = o.clone();
    o.unattended |= std::env::var_os("GITHUB_ACTIONS").is_some();
    let o = &o;
    let _ = elevated::clean_environment(&staging());
    log.line(&format!("Install {} (quiet={})", product::VERSION, o.quiet));
    match install_steps(o, extras, ask, &mut log) {
        Ok(()) => {
            log.line(&format!("Installed version {}", product::VERSION));
            0
        }
        Err(f) => {
            log.line(&format!("ABORT: {}", f.text));
            eprintln!("{}", f.text);
            if !o.quiet && !o.unattended {
                process::message(&f.text);
            }
            f.code
        }
    }
}

/// Needs administrator rights. Windows settings changed with the optimisation module stay.
pub fn uninstall(o: &Options) -> i32 {
    let _ = elevated::clean_environment(&staging());
    let (root, _) = record();
    let target = root.as_ref().map_or_else(default_target, |r| r.join("app"));
    let Ok(me) = std::env::current_exe() else { return FAILED };
    if crate::programs::common::under(&me, &target, true) {
        // This file lives in the folder to delete: hand over to a copy.
        let mut command = vec!["--uninstall".to_string()];
        command.extend(o.quiet.then(|| "--quiet".to_string()));
        command.extend(o.keep_data.then(|| "--keep-data".to_string()));
        let started = staged_copy("uninstall")
            .and_then(|copy| Command::new(copy).args(command).current_dir(paths::system32()).spawn());
        return i32::from(started.is_err());
    }
    let data = root.as_ref().map_or_else(paths::default_machine_data, |r| r.join("data"));
    // Never cut a running installation or cleanup.
    match wait_for_lock(&data, Duration::from_secs(600)) {
        Ok(lock) => drop(lock),
        Err(f) => {
            eprintln!("{}", f.text);
            if !o.quiet {
                process::message(&f.text);
            }
            return f.code;
        }
    }
    process::stop_running(&[target.as_path()]);
    let exe = target.join(EXE);
    if exe.is_file() {
        helper(&exe, "--remove-schedule");
    }
    for dir in shortcut_dirs() {
        let _ = fs::remove_file(dir.join("OmniTune.lnk"));
    }
    let _ = LOCAL_MACHINE.remove_tree(UNINSTALL_KEY);
    // The optional notification at sign-in (of the account that uninstalls).
    if let Ok(run) = CURRENT_USER.create(r"Software\Microsoft\Windows\CurrentVersion\Run") {
        let _ = run.remove_value("OmniTune Updates");
    }
    let _ = CURRENT_USER.remove_tree(r"Software\Classes\AppUserModelId\ALERION.OmniTune");
    if !o.keep_data {
        let gone = match &root {
            Some(r) => vec![data.clone(), r.join("user"), r.join("install.log")],
            None => vec![data.clone(), paths::default_user_data()],
        };
        for path in &gone {
            let _ = remove_tree(path);
        }
        // ProtectedFolders stays: it says what the folders above allowed before.
        if let Ok(key) = LOCAL_MACHINE.create(ROOT_KEY) {
            let _ = key.remove_value("Root");
            let _ = key.remove_value("Asked");
        }
    }
    let leftovers = [target.clone(), suffixed(&target, ".bak"), suffixed(&target, ".new")];
    for folder in &leftovers {
        for _ in 0..5 {
            if remove_tree(folder).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    // The chosen folder itself goes only when nothing is left in it.
    if let Some(r) = &root {
        let _ = fs::remove_dir(r);
    }
    // Everything left of installers and updates, this copy included.
    if crate::programs::common::under(&me, &staging(), true) {
        delete_later(&[&staging()]);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn options_are_read_and_typos_refused() {
        let o = Options::parse(&args(&["--quiet", "--no-launch", "--target", r"D:\x"])).unwrap();
        assert!(o.quiet && o.no_launch && !o.unattended);
        assert_eq!(o.target.as_deref(), Some(r"D:\x"));
        assert!(Options::parse(&args(&["--quite"])).is_err());
        assert!(Options::parse(&args(&["--target"])).is_err());
    }

    #[test]
    fn the_chosen_folder_gets_its_own_subfolder() {
        let got = |s: &str| resolve_root(s).map(|p| p.display().to_string());
        assert_eq!(got(r#" "D:\Installationen\" "#).as_deref(), Some(r"D:\Installationen\OmniTune"));
        assert_eq!(got(r"D:\Installationen\omnitune").as_deref(), Some(r"D:\Installationen\omnitune"));
        assert_eq!(got(r"D:\a\..\b").as_deref(), Some(r"D:\b\OmniTune"));
        assert_eq!(got(r"D:x"), None);
        assert_eq!(got(r"\\server\share"), None);
        assert_eq!(got("relative"), None);
    }

    #[test]
    fn unusable_folders_are_named() {
        assert!(root_problem(&paths::windows_dir().join("OmniTune")).is_some());
        let dir = std::env::temp_dir().join(format!("omni-root-{}", std::process::id()));
        fs::create_dir_all(dir.join("data")).unwrap();
        assert!(root_problem(&dir).is_none());
        fs::write(dir.join("other.txt"), "x").unwrap();
        assert!(root_problem(&dir).is_some());
        fs::remove_dir_all(dir).unwrap();
    }
}
