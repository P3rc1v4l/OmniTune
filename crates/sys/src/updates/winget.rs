//! winget: locating the real executable, parsing its tables, installing.
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use omni_core::job::Source;
use omni_core::settings::MachineSettings;
use omni_core::util::valid_package_id;
use omni_core::{Cancel, Ctx, Status, Text, t};
use serde::{Deserialize, Serialize};
use windows::Win32::Storage::Packaging::Appx::{
    GetPackagePathByFullName, GetPackagesByPackageFamily,
};
use windows::core::{PCWSTR, PWSTR, w};

use super::{Candidate, Priority, Run, Scanned, trust, winsys};
use crate::programs::common;
use crate::{paths, proc, store};

const FAMILY: PCWSTR = w!("Microsoft.DesktopAppInstaller_8wekyb3d8bbwe");
const COMMON: [&str; 2] = ["--accept-source-agreements", "--disable-interactivity"];

// ---------------------------------------------------------------- executable

/// Folders of the registered App Installer packages, newest first.
fn package_dirs() -> Vec<PathBuf> {
    let mut count = 0u32;
    let mut length = 0u32;
    // SAFETY: the first call only reports sizes, the second one gets buffers of exactly that size.
    unsafe {
        let _ = GetPackagesByPackageFamily(FAMILY, &mut count, None, &mut length, None);
        if count == 0 || length == 0 || count > 64 {
            return Vec::new();
        }
        let mut names = vec![PWSTR::null(); count as usize];
        let mut buffer = vec![0u16; length as usize];
        let status = GetPackagesByPackageFamily(
            FAMILY,
            &mut count,
            Some(names.as_mut_ptr()),
            &mut length,
            Some(PWSTR(buffer.as_mut_ptr())),
        );
        if status.0 != 0 {
            return Vec::new();
        }
        let mut dirs: Vec<PathBuf> = names
            .iter()
            .take(count as usize)
            .filter_map(|name| {
                let mut size = 0u32;
                let name = PCWSTR(name.0);
                let _ = GetPackagePathByFullName(name, &mut size, None);
                let mut path = vec![0u16; size as usize];
                let status =
                    GetPackagePathByFullName(name, &mut size, Some(PWSTR(path.as_mut_ptr())));
                (status.0 == 0 && size > 1)
                    .then(|| PathBuf::from(String::from_utf16_lossy(&path[..size as usize - 1])))
            })
            .collect();
        newest_first(&mut dirs);
        dirs
    }
}

fn newest_first(dirs: &mut [PathBuf]) {
    dirs.sort_by(|a, b| omni_core::util::compare_versions(&dir_version(b), &dir_version(a)));
}

fn app_installer_dir(name: &str) -> bool {
    name.starts_with("Microsoft.DesktopAppInstaller_") && name.ends_with("__8wekyb3d8bbwe")
}

/// "1.30.320.0" out of "Microsoft.DesktopAppInstaller_1.30.320.0_x64__8wekyb3d8bbwe".
fn dir_version(dir: &std::path::Path) -> String {
    dir.file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.split('_').nth(1))
        .unwrap_or("")
        .to_string()
}

/// winget.exe inside the protected WindowsApps folder with a Microsoft signature. Never taken
/// from PATH or the user's alias folder: this process may be elevated.
pub fn exe() -> Option<PathBuf> {
    let root = paths::program_files().join("WindowsApps");
    let mut dirs = package_dirs();
    // The package query only knows the current user's packages (another admin account, SYSTEM).
    if dirs.is_empty() {
        dirs = std::fs::read_dir(&root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_str().is_some_and(app_installer_dir))
            .map(|e| e.path())
            .collect();
        newest_first(&mut dirs);
    }
    dirs.into_iter()
        .filter(|dir| dir.starts_with(&root))
        .map(|dir| dir.join("winget.exe"))
        .find(|exe| exe.is_file() && trust::verify_signer(exe, "Microsoft Corporation", false).is_ok())
}

fn missing() -> Text {
    t!(
        "winget wurde nicht gefunden (App-Installer aus dem Microsoft Store installieren)",
        "winget not found (install App Installer from the Microsoft Store)"
    )
}

// ---------------------------------------------------------------- parsers

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub name: String,
    pub id: String,
    pub version: String,
    pub available: String,
    pub source: String,
    /// winget cut the id off; it cannot be installed.
    pub truncated: bool,
}

/// Text after the last carriage return (progress spinners overwrite the line).
fn visible(line: &str) -> &str {
    let line = line.trim_end_matches(['\r', '\n']);
    line.rsplit('\r').next().unwrap_or(line).trim_end()
}

fn separator(line: &str) -> bool {
    line.len() >= 10 && line.bytes().all(|b| b == b'-')
}

/// `winget upgrade`. Columns are read from the right because names contain spaces and wide
/// characters. Only the first table counts; a second one lists pinned packages.
pub fn parse_upgrade<S: AsRef<str>>(lines: &[S]) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut lines = lines.iter().map(|l| visible(l.as_ref()));
    if !lines.any(separator) {
        return rows;
    }
    for line in lines {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let [.., available, source] = tokens[..] else { break };
        if tokens.len() < 4 || !matches!(source, "winget" | "msstore") {
            break;
        }
        let mut index = tokens.len() - 3;
        let mut version = tokens[index].to_string();
        if index >= 1 && matches!(tokens[index - 1], "<" | ">") {
            index -= 1;
            version = format!("{} {version}", tokens[index]);
        }
        let Some(id_index) = index.checked_sub(1) else { continue };
        let id = tokens[id_index];
        let name = if id_index > 0 { tokens[..id_index].join(" ") } else { id.to_string() };
        rows.push(Row {
            name,
            id: id.to_string(),
            version,
            available: available.to_string(),
            source: source.to_string(),
            truncated: id.ends_with('…') || id.ends_with("..."),
        });
    }
    rows
}

/// Columns a character takes in the console (East Asian wide characters take two).
fn width(c: char) -> usize {
    match u32::from(c) {
        0x0300..=0x036F | 0x200B..=0x200F => 0,
        0x1100..=0x115F
        | 0x2E80..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

/// The part of `line` between the display columns `start` and `end`.
fn cell(line: &str, start: usize, end: usize) -> String {
    let mut column = 0;
    let mut out = String::new();
    for c in line.chars() {
        if column >= end {
            break;
        }
        if column >= start {
            out.push(c);
        }
        column += width(c);
    }
    out.trim().to_string()
}

/// `winget list`. Columns may be empty, so cells are cut at the header positions; the header
/// words themselves are localized and not read.
pub fn parse_list<S: AsRef<str>>(lines: &[S]) -> Vec<Row> {
    let lines: Vec<&str> = lines.iter().map(|l| visible(l.as_ref())).collect();
    let Some(sep) = lines.iter().position(|l| separator(l)).filter(|s| *s >= 1) else {
        return Vec::new();
    };
    let mut starts = Vec::new();
    let mut column = 0;
    let mut in_word = false;
    for c in lines[sep - 1].chars() {
        if !c.is_whitespace() && !in_word {
            starts.push(column);
        }
        in_word = !c.is_whitespace();
        column += width(c);
    }
    if starts.len() < 3 {
        return Vec::new();
    }
    let mut rows = Vec::new();
    for line in &lines[sep + 1..] {
        if line.is_empty() {
            break;
        }
        let cells: Vec<String> = (0..starts.len())
            .map(|i| cell(line, starts[i], starts.get(i + 1).copied().unwrap_or(usize::MAX)))
            .collect();
        if cells[1].is_empty() {
            continue;
        }
        let id = cells[1].clone();
        rows.push(Row {
            name: cells[0].clone(),
            truncated: id.ends_with('…'),
            id,
            version: cells[2].clone(),
            available: if starts.len() >= 5 { cells[3].clone() } else { String::new() },
            source: if starts.len() >= 4 {
                cells[starts.len() - 1].clone()
            } else {
                String::new()
            },
        });
    }
    rows
}

// ---------------------------------------------------------------- decisions

const SECURITY_PACKAGES: &[&str] = &[
    "Microsoft.AppInstaller", "chocolatey", "Google.Chrome*", "Mozilla.Firefox*", "Brave.Brave*",
    "Microsoft.Edge*", "Opera.Opera*", "Vivaldi.Vivaldi", "LibreWolf.LibreWolf",
    "Microsoft.DotNet.*", "Microsoft.VCRedist.*", "Oracle.JavaRuntimeEnvironment", "Oracle.JDK.*",
    "EclipseAdoptium.*", "Microsoft.OpenJDK.*", "7zip.7zip", "RARLab.WinRAR", "VideoLAN.VLC",
    "Git.Git", "OpenJS.NodeJS*", "Python.Python.*", "Microsoft.PowerShell", "Zoom.Zoom",
    "Mozilla.Thunderbird*", "Notepad++.Notepad++", "WinSCP.WinSCP", "PuTTY.PuTTY",
    "Tailscale.Tailscale", "OpenVPNTechnologies.*", "WireGuard.WireGuard", "Microsoft.OneDrive",
    "Adobe.Acrobat.Reader*", "Foxit.FoxitReader*", "TeamViewer.TeamViewer*", "AnyDesk.AnyDesk",
    "Docker.DockerDesktop", "GitHub.cli", "KeePassXCTeam.KeePassXC", "Bitwarden.Bitwarden",
    "AgileBits.1Password", "Microsoft.WSL", "Microsoft.Teams*", "Microsoft.Office", "python*",
    "nodejs*", "git", "7zip*", "googlechrome", "firefox", "vlc", "dotnet*", "vcredist*",
];

fn unknown_version(v: &str) -> bool {
    let v = v.to_lowercase();
    v.contains("unknown") || v.contains("unbekannt") || v.contains('<') || v.contains('>')
}

fn preview_build(text: &str) -> bool {
    text.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).any(|part| {
        ["beta", "alpha", "preview", "insider", "canary", "nightly"]
            .iter()
            .any(|w| part.contains(w))
            || part
                .strip_prefix("rc")
                .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
    })
}

/// Priority of a package from winget or Chocolatey.
pub(super) fn package_priority(id: &str, from: &str, to: &str) -> Priority {
    if unknown_version(from) || preview_build(id) || preview_build(to) {
        return Priority::Optional;
    }
    let lower = id.to_lowercase();
    let security = SECURITY_PACKAGES.iter().any(|p| {
        let p = p.to_lowercase();
        match p.strip_suffix('*') {
            Some(prefix) => lower.starts_with(prefix),
            None => lower == p,
        }
    });
    if security { Priority::Critical } else { Priority::Normal }
}

/// Launchers that update themselves; winget usually fails on them.
fn updates_itself(id: &str) -> bool {
    [
        "EpicGames.EpicGamesLauncher",
        "Discord.Discord",
        "Valve.Steam",
        "Blizzard.BattleNet",
        "ElectronicArts.EADesktop",
        "Ubisoft.Connect",
    ]
    .iter()
    .any(|l| l.eq_ignore_ascii_case(id))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    Ok,
    Reboot,
    RebootFirst,
    NotApplicable,
    TechMismatch,
    InUse,
    NotFound,
    Busy,
    DiskFull,
    Cancelled,
    Error,
}

pub fn classify(exit: i32) -> Code {
    match exit as u32 {
        0 => Code::Ok,
        3010 | 1641 | 0x8A15_0109 => Code::Reboot,
        0x8A15_010A => Code::RebootFirst,
        0x8A15_002B => Code::NotApplicable,
        0x8A15_008E => Code::TechMismatch,
        0x8A15_0101 | 0x8A15_0111 => Code::InUse,
        0x8A15_0014 => Code::NotFound,
        0x8A15_0103 => Code::Busy,
        0x8A15_0104 => Code::DiskFull,
        0x8A15_010C => Code::Cancelled,
        _ => Code::Error,
    }
}

fn result_of(code: Code, exit: i32) -> (Status, Text) {
    let (status, text) = match code {
        Code::Ok => (Status::Done, t!("aktualisiert", "updated")),
        Code::Reboot => (
            Status::DoneRebootRequired,
            t!("aktualisiert, Neustart nötig", "updated, restart required"),
        ),
        Code::RebootFirst => (
            Status::Skipped,
            t!("zuerst neu starten, dann erneut versuchen", "restart first, then try again"),
        ),
        Code::NotApplicable => (
            Status::Skipped,
            t!("kein passendes Update für diese Installation", "no applicable update"),
        ),
        Code::TechMismatch => (
            Status::Skipped,
            t!(
                "mit anderem Installationsverfahren installiert, bitte neu installieren",
                "installed with a different installer type, please reinstall"
            ),
        ),
        Code::InUse => (
            Status::Skipped,
            t!("Programm ist in Benutzung", "the program is in use"),
        ),
        Code::NotFound => (Status::Failed, t!("Paket nicht gefunden", "package not found")),
        Code::Busy => (
            Status::Failed,
            t!("eine andere Installation läuft", "another installation is running"),
        ),
        Code::DiskFull => (Status::Failed, t!("Datenträger voll", "disk full")),
        Code::Cancelled => (Status::Cancelled, t!("abgebrochen", "cancelled")),
        Code::Error => (
            Status::Failed,
            t!("Fehler {exit:#010X}", "error {exit:#010X}"),
        ),
    };
    (status, text)
}

// ---------------------------------------------------------------- memory

/// Outcome that will repeat for the same available version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stuck {
    NotApplicable,
    TechMismatch,
    StillOutdated,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Remembered {
    available: String,
    kind: Stuck,
}

type Memory = HashMap<String, Remembered>;

fn memory_path() -> PathBuf {
    paths::machine_data().join("winget-memory.json")
}

fn remember(memory: &mut Memory, id: &str, available: &str, status: Status, stuck: Option<Stuck>) {
    match stuck {
        Some(kind) => {
            memory.insert(id.to_string(), Remembered { available: available.to_string(), kind });
        }
        None if matches!(status, Status::Done | Status::DoneRebootRequired) => {
            memory.remove(id);
        }
        None => {}
    }
}

fn stuck_text(kind: Stuck) -> Text {
    match kind {
        Stuck::NotApplicable => t!(
            "Zuletzt: kein passendes Update für diese Installation",
            "Last time: no applicable update"
        ),
        Stuck::TechMismatch => t!(
            "Zuletzt: anderes Installationsverfahren, Neuinstallation nötig",
            "Last time: different installer type, reinstall needed"
        ),
        Stuck::StillOutdated => t!(
            "Zuletzt: Version nach dem Update unverändert",
            "Last time: version unchanged after the update"
        ),
    }
}

// ---------------------------------------------------------------- scan and apply

fn upgrades(exe: &std::path::Path, include_unknown: bool, cancel: &Cancel) -> Result<Vec<Row>, Text> {
    let mut args = vec!["upgrade", COMMON[0], COMMON[1]];
    if include_unknown {
        args.push("--include-unknown");
    }
    let out = proc::run(exe, &args, Duration::from_secs(600), cancel, |_| {})
        .map_err(|e| t!("winget startet nicht: {e}", "winget does not start: {e}"))?;
    if out.cancelled {
        return Err(t!("abgebrochen", "cancelled"));
    }
    let rows = parse_upgrade(&out.lines);
    if out.timed_out || (rows.is_empty() && !out.ok() && classify(out.code) == Code::Error) {
        let line = out.last_line().to_string();
        return Err(t!("Abfrage fehlgeschlagen: {line}", "query failed: {line}"));
    }
    Ok(rows)
}

fn candidate(row: &Row, memory: &Memory) -> Candidate {
    let mut priority = package_priority(&row.id, &row.version, &row.available);
    let mut c = Candidate::new(Source::Winget, &row.id, Text::raw(&row.name), priority);
    c.subtitle = Text::raw(&row.id);
    c.from = row.version.clone();
    c.to = row.available.clone();
    c.details.push((t!("Paket", "Package"), Text::raw(&row.id)));
    c.details.push((t!("Quelle", "Source"), Text::raw(&row.source)));
    if row.truncated || !valid_package_id(&row.id) {
        c.selectable = false;
        priority = Priority::Optional;
        c.details.push((
            t!("Hinweis", "Note"),
            t!("Paketkennung unvollständig", "package id is incomplete"),
        ));
    }
    if let Some(known) = memory.get(&row.id).filter(|k| k.available == row.available) {
        priority = Priority::Optional;
        c.details.push((t!("Hinweis", "Note"), stuck_text(known.kind)));
    }
    if updates_itself(&row.id) {
        priority = Priority::Optional;
        c.details.push((
            t!("Hinweis", "Note"),
            t!("Aktualisiert sich beim Start selbst", "Updates itself when started"),
        ));
    }
    c.priority = priority;
    c
}

/// The app execution alias: what a normal user can start (the package folder itself cannot be).
pub(crate) fn user_winget() -> PathBuf {
    paths::local_app_data().join(r"Microsoft\WindowsApps\winget.exe")
}

fn installed_for_user(exe: &std::path::Path, id: &str) -> bool {
    let args = ["list", "--id", id, "--exact", "--scope", "user", COMMON[0], COMMON[1]];
    proc::run(exe, &args, Duration::from_secs(120), &Cancel::default(), |_| {})
        .is_ok_and(|out| out.ok())
}

pub(super) fn scan(ctx: &Ctx, settings: &MachineSettings) -> Scanned {
    let exe = exe().ok_or_else(missing)?;
    let memory: Memory = store::read_json(&memory_path());
    let rows = upgrades(&exe, settings.winget_include_unknown, &ctx.cancel)?;
    Ok(rows.iter().map(|r| candidate(r, &memory)).collect())
}

pub(super) fn apply(run: &mut Run<'_>, ids: &[String]) {
    let Some(exe) = exe() else {
        run.fail_all(ids, Status::Failed, missing());
        return;
    };
    let include_unknown = run.settings.winget_include_unknown;
    let rows = match upgrades(&exe, include_unknown, &run.ctx.cancel) {
        Ok(rows) => rows,
        Err(e) => {
            run.fail_all(ids, Status::Failed, e);
            return;
        }
    };
    let mut ordered: Vec<&String> = ids.iter().collect();
    // The package manager itself first.
    ordered.sort_by_key(|id| id.as_str() != "Microsoft.AppInstaller");

    let mut memory: Memory = store::read_json(&memory_path());
    let first_outcome = run.report.outcomes.len();
    let mut installed: Vec<(usize, Row)> = Vec::new();
    for id in ordered {
        let Some(row) = rows
            .iter()
            .find(|r| &r.id == id && !r.truncated && valid_package_id(&r.id))
        else {
            run.gone(id);
            continue;
        };
        let title = Text::raw(&row.name);
        if !run.begin(&title) {
            continue;
        }
        let running = winsys::processes_of(&row.name);
        if !running.is_empty() {
            let names = running.join(", ");
            run.finish(
                title,
                Status::Skipped,
                t!("läuft gerade ({names}), bitte schließen", "is running ({names}), please close it"),
            );
            continue;
        }
        let mut args = vec![
            "upgrade", "--id", &row.id, "--exact", "--source", &row.source, "--silent",
            "--accept-package-agreements", COMMON[0], COMMON[1],
        ];
        if unknown_version(&row.version) {
            args.push("--include-unknown");
        }
        // A package installed for the user only is upgraded with the user's own rights: its
        // installer and old uninstaller live in folders the user can write to.
        let elevated = store::is_elevated();
        let per_user = elevated && installed_for_user(&exe, &row.id);
        // A running installer is never killed: cancel takes effect before the next package.
        let install = |args: &[&str]| {
            let timeout = Duration::from_secs(90 * 60);
            if per_user {
                common::run_as_shell_user(&user_winget(), &args.join(" "), timeout).map(|e| {
                    proc::Output { code: e.code, timed_out: e.timed_out, ..Default::default() }
                })
            } else {
                proc::run(&exe, args, timeout, &Cancel::default(), |_| {})
            }
        };
        let out = match install(&args) {
            Ok(out) => out,
            Err(e) => {
                run.finish(title, Status::Failed, Text::raw(e.to_string()));
                continue;
            }
        };
        let mut exit = out.code;
        let mut code = classify(exit);
        // "No applicable upgrade" is often a scope mismatch: try each scope once.
        if code == Code::NotApplicable {
            // Elevated, user packages are already handled with the user's rights.
            let scopes: &[&str] = if elevated && !per_user { &["machine"] } else { &["user", "machine"] };
            for scope in scopes.iter().copied() {
                let mut retry = args.clone();
                retry.extend(["--scope", scope]);
                if let Ok(o) = install(&retry)
                    && matches!(classify(o.code), Code::Ok | Code::Reboot)
                {
                    exit = o.code;
                    code = classify(exit);
                    break;
                }
            }
        }
        let (status, message) = if out.timed_out {
            (Status::Failed, t!("Zeitüberschreitung", "timed out"))
        } else {
            result_of(code, exit)
        };
        let stuck = match code {
            Code::NotApplicable => Some(Stuck::NotApplicable),
            Code::TechMismatch => Some(Stuck::TechMismatch),
            _ => None,
        };
        remember(&mut memory, &row.id, &row.available, status, stuck);
        if matches!(status, Status::Done) {
            installed.push((run.report.outcomes.len(), row.clone()));
        }
        run.finish(title, status, message);
    }

    // Verification: still listed with the same version means the update did not happen.
    if !installed.is_empty()
        && let Ok(still) = upgrades(&exe, include_unknown, &Cancel::default())
    {
        for (index, row) in installed {
            let unchanged = !unknown_version(&row.version)
                && still.iter().any(|s| s.id == row.id && s.version == row.version);
            if unchanged && let Some(outcome) = run.report.outcomes.get_mut(index) {
                outcome.status = Status::Failed;
                outcome.message = t!(
                    "Version nach dem Update unverändert",
                    "version unchanged after the update"
                );
                remember(&mut memory, &row.id, &row.available, Status::Failed, Some(Stuck::StillOutdated));
            }
        }
    }
    if run.report.outcomes.len() > first_outcome {
        let _ = store::write_json(&memory_path(), &memory);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines as `proc::run` delivers them: no empty lines.
    const FIXTURE: &[&str] = &[
        "   - \\ | ",
        "Name                                             Id                                      Version         Available      Source",
        "------------------------------------------------------------------------------------------------------------------------------",
        "AIDA64 Extreme v7.50                             FinalWire.AIDA64.Extreme                7.50            8.40           winget",
        "FiveM                                            Cfx.re.FiveM                            Unknown         2.0.0.25776    winget",
        "Python Launcher                                  Python.Launcher                         < 3.14.7        3.14.7         winget",
        "Windows-Subsystem für Linux                      Microsoft.WSL                           2.7.8.0         2.7.14         winget",
        "NVIDIA App                                       XP8CLZL93F5Z4P                          1.0             2.0            msstore",
        "35 upgrades available.",
    ];

    #[test]
    fn upgrade_table() {
        let rows = parse_upgrade(FIXTURE);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].id, "FinalWire.AIDA64.Extreme");
        assert_eq!((rows[0].version.as_str(), rows[0].available.as_str()), ("7.50", "8.40"));
        assert_eq!(rows[1].version, "Unknown");
        assert_eq!(rows[2].version, "< 3.14.7");
        assert_eq!(rows[2].id, "Python.Launcher");
        assert_eq!(rows[3].name, "Windows-Subsystem für Linux");
        assert_eq!(rows[4].source, "msstore");
    }

    #[test]
    fn upgrade_table_german_with_second_table() {
        let lines = [
            "Name                    ID                          Version              Verfügbar            Quelle",
            "-----------------------------------------------------------------------------------------------------",
            "Microsoft Teams         Microsoft.Teams             26334.1703.5459.7547 26334.1708.5530.6563 winget",
            "微信 电脑版              Tencent.WeChat              3.9.0                3.9.1                winget",
            "Sehr langer Name…       Vendor.VeryLongPackageId…   1.0                  1.1                  winget",
            "16 Aktualisierungen verfügbar.",
            "Name      ID           Version Verfügbar Quelle",
            "----------------------------------------------",
            "Pinned    Vendor.Pin   1.0     2.0       winget",
        ];
        let rows = parse_upgrade(&lines);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].id, "Tencent.WeChat");
        assert_eq!(rows[1].name, "微信 电脑版");
        assert!(rows[2].truncated && !rows[0].truncated);
        assert!(parse_upgrade(&["No installed package found"]).is_empty());
    }

    #[test]
    fn list_table_with_empty_columns_and_wide_names() {
        let lines = [
            "Name                          Id                                            Version Available Source",
            "-----------------------------------------------------------------------------------------------------",
            "AEGIS                         ARP\\User\\X64\\ef6ec825ce55e423fc18908cacbca081 1.0",
            "AIDA64 Extreme v7.50          FinalWire.AIDA64.Extreme                      7.50    8.40      winget",
            "Elgato Stream Deck            Elgato.StreamDeck                             7.6.0             winget",
            "微信                          Tencent.WeChat                                3.9.0             winget",
        ];
        let rows = parse_list(&lines);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].version, "1.0");
        assert_eq!(rows[0].source, "");
        assert_eq!(rows[1].available, "8.40");
        assert_eq!(rows[2].id, "Elgato.StreamDeck");
        assert_eq!(rows[2].source, "winget");
        assert_eq!(rows[3].id, "Tencent.WeChat");
        assert_eq!(rows[3].version, "3.9.0");
    }

    #[test]
    fn priorities() {
        for (id, from, to, expected) in [
            ("Google.Chrome", "1", "2", Priority::Critical),
            ("Microsoft.DotNet.Runtime.8", "8.0.1", "8.0.2", Priority::Critical),
            ("OBSProject.OBSStudio", "32", "33", Priority::Normal),
            ("Cfx.re.FiveM", "Unknown", "2.0", Priority::Optional),
            ("TeamSpeakSystems.TeamSpeakClient", "5.0.0", "6.0.0-beta4.1", Priority::Optional),
            ("Vendor.App", "1.0", "1.1-rc2", Priority::Optional),
            ("Vendor.Source", "1.0", "1.1", Priority::Normal),
            ("chocolatey", "2.7.3", "2.7.4", Priority::Critical),
        ] {
            assert_eq!(package_priority(id, from, to), expected, "{id} {to}");
        }
    }

    #[test]
    fn package_folders() {
        assert!(app_installer_dir("Microsoft.DesktopAppInstaller_1.30.320.0_x64__8wekyb3d8bbwe"));
        assert!(!app_installer_dir("Microsoft.DesktopAppInstaller_1.0.0.0_x64__abcdefgh12345"));
        assert!(!app_installer_dir("Evil.DesktopAppInstaller_1.0_x64__8wekyb3d8bbwe"));
    }

    #[test]
    fn exit_codes() {
        for (exit, code) in [
            (0, Code::Ok),
            (-1978334967, Code::Reboot),
            (-1978334966, Code::RebootFirst),
            (-1978335189, Code::NotApplicable),
            (-1978335090, Code::TechMismatch),
            (-1978334959, Code::InUse),
            (-1978335212, Code::NotFound),
            (-1978334964, Code::Cancelled),
            (1, Code::Error),
        ] {
            assert_eq!(classify(exit), code, "{exit}");
        }
    }

    #[test]
    fn memory_lowers_priority_until_a_newer_version() {
        let rows = parse_upgrade(FIXTURE);
        let mut memory = Memory::new();
        remember(&mut memory, "Microsoft.WSL", "2.7.14", Status::Skipped, Some(Stuck::NotApplicable));
        assert_eq!(candidate(&rows[3], &memory).priority, Priority::Optional);
        let mut newer = rows[3].clone();
        newer.available = "2.8".into();
        assert_eq!(candidate(&newer, &memory).priority, Priority::Critical);
        remember(&mut memory, "Microsoft.WSL", "2.7.14", Status::Done, None);
        assert!(memory.is_empty());
    }
}
