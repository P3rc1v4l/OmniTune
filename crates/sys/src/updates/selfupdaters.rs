//! Apps with their own updater (table driven). Launchers always start as the signed in user.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use omni_core::settings::MachineSettings;
use omni_core::util::compare_versions;
use omni_core::{Action, Cancel, Ctx, Item, Level, Outcome, Severity, Status, Text, t};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::core::{HSTRING, w};

use super::vendor::launch::{self, LaunchError};
use super::vendor::{inventory, trust};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum App {
    Chrome,
    Edge,
    Adobe,
    Epic,
    Discord,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Run the vendor updater elevated (Program Files only) and wait for a new version.
    Oneshot,
    /// Adobe Remote Update Manager.
    Rum,
    /// Start the launcher as the user; it updates itself.
    Start,
}

struct Updater {
    app: App,
    id: &'static str,
    name: &'static str,
    winget: &'static str,
    kind: Kind,
    args: &'static [&'static str],
    wait_min: u64,
    process: &'static str,
    /// Harmless background trigger, ticked by default.
    preselect: bool,
}

const ONESHOT: &[&str] = &["/ua", "/installsource", "scheduler"];

static UPDATERS: [Updater; 5] = [
    Updater { app: App::Chrome, id: "chrome", name: "Google Chrome", winget: "Google.Chrome", kind: Kind::Oneshot, args: ONESHOT, wait_min: 3, process: "", preselect: true },
    Updater { app: App::Edge, id: "edge", name: "Microsoft Edge", winget: "Microsoft.Edge", kind: Kind::Oneshot, args: ONESHOT, wait_min: 3, process: "", preselect: true },
    Updater { app: App::Adobe, id: "adobe", name: "Adobe Remote Update Manager", winget: "", kind: Kind::Rum, args: &[], wait_min: 0, process: "", preselect: false },
    Updater { app: App::Epic, id: "epic", name: "Epic Games Launcher", winget: "EpicGames.EpicGamesLauncher", kind: Kind::Start, args: &["-silent"], wait_min: 10, process: "EpicGamesLauncher.exe", preselect: false },
    Updater { app: App::Discord, id: "discord", name: "Discord", winget: "Discord.Discord", kind: Kind::Start, args: &["--processStart", "Discord.exe"], wait_min: 5, process: "Discord.exe", preselect: false },
];

/// winget ids of apps that update themselves: (vendor, hint). The winget source can use this to
/// drop or demote its rows; for Chrome and Edge it should drop our row instead (see [`winget_id`]).
pub fn hint_for_winget_id(id: &str) -> Option<(&'static str, Text)> {
    Some(match id {
        "Google.Chrome" => ("Google Chrome", t!("Google Chrome aktualisiert sich selbst (Google Update).", "Google Chrome updates itself (Google Update).")),
        "Microsoft.Edge" => ("Microsoft Edge", t!("Microsoft Edge aktualisiert sich selbst (Edge Update).", "Microsoft Edge updates itself (Edge Update).")),
        "EpicGames.EpicGamesLauncher" => ("Epic Games Launcher", t!("Der Epic Games Launcher aktualisiert sich beim nächsten Start selbst.", "Epic Games Launcher updates itself on its next start.")),
        "Discord.Discord" => ("Discord", t!("Discord aktualisiert sich beim nächsten Start selbst.", "Discord updates itself on its next start.")),
        "Valve.Steam" => ("Valve", t!("Steam aktualisiert sich beim nächsten Start selbst.", "Steam updates itself on its next start.")),
        "Blizzard.BattleNet" => ("Blizzard", t!("Battle.net aktualisiert sich beim nächsten Start selbst.", "Battle.net updates itself on its next start.")),
        "ElectronicArts.EADesktop" => ("Electronic Arts", t!("Die EA app aktualisiert sich beim nächsten Start selbst.", "The EA app updates itself on its next start.")),
        "Ubisoft.Connect" => ("Ubisoft", t!("Ubisoft Connect aktualisiert sich beim nächsten Start selbst.", "Ubisoft Connect updates itself on its next start.")),
        _ => return None,
    })
}

/// winget id covering the same app as the item `selfupdater|<id>`.
pub fn winget_id(id: &str) -> Option<&'static str> {
    UPDATERS.iter().find(|u| u.id == id && !u.winget.is_empty()).map(|u| u.winget)
}

/// Highest dotted version among the sub folders ("121.0.2.0", "app-1.0.10").
fn highest_version_dir(root: &Path, prefix: &str) -> String {
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let v = name.strip_prefix(prefix)?;
            let dotted = v.contains('.') && v.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
            dotted.then(|| v.to_string())
        })
        .max_by(|a, b| compare_versions(a, b))
        .unwrap_or_default()
}

fn file_version(path: &Path) -> String {
    let path = HSTRING::from(path.as_os_str());
    // SAFETY: the buffer has the size the first call asked for; the returned pointer lies inside it
    // and is only read while the buffer lives.
    unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        if size == 0 || size > 1 << 20 {
            return String::new();
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast()).is_err() {
            return String::new();
        }
        let mut info = std::ptr::null_mut();
        let mut len = 0u32;
        if !VerQueryValueW(data.as_ptr().cast(), w!("\\"), &mut info, &mut len).as_bool()
            || (len as usize) < size_of::<VS_FIXEDFILEINFO>()
        {
            return String::new();
        }
        let f = info.cast::<VS_FIXEDFILEINFO>().read_unaligned();
        format!(
            "{}.{}.{}.{}",
            f.dwFileVersionMS >> 16,
            f.dwFileVersionMS & 0xffff,
            f.dwFileVersionLS >> 16,
            f.dwFileVersionLS & 0xffff
        )
    }
}

struct Found {
    exe: PathBuf,
    /// What the row shows.
    version: Box<dyn Fn() -> String>,
    /// What tells us that an update happened.
    marker: Box<dyn Fn() -> String>,
}

fn simple(exe: PathBuf, version: impl Fn() -> String + Clone + 'static) -> Found {
    Found { exe, version: Box::new(version.clone()), marker: Box::new(version) }
}

fn browser(updater: &str, app: &str) -> Option<Found> {
    let exe = trust::find_program(&[updater])?;
    let dir = trust::find_program(&[app])?.parent()?.to_path_buf();
    Some(simple(exe, move || highest_version_dir(&dir, "")))
}

fn detect(app: App) -> Option<Found> {
    match app {
        App::Chrome => browser(r"Google\Update\GoogleUpdate.exe", r"Google\Chrome\Application\chrome.exe"),
        App::Edge => browser(r"Microsoft\EdgeUpdate\MicrosoftEdgeUpdate.exe", r"Microsoft\Edge\Application\msedge.exe"),
        App::Adobe => {
            let exe = trust::find_program(&[r"Common Files\Adobe\OOBE\PDApp\UWA\RemoteUpdateManager.exe"])?;
            Some(simple(exe, String::new))
        }
        App::Epic => {
            // The path is executed: take InstallLocation from HKLM only (HKCU is user writable).
            let programs = inventory::programs(false);
            let location = programs
                .iter()
                .find(|p| p.name.starts_with("Epic Games Launcher") && !p.location.is_empty())
                .map(|p| PathBuf::from(&p.location));
            let bases = [
                location,
                Some(crate::paths::program_files().join("Epic Games")),
                Some(crate::paths::program_files_x86().join("Epic Games")),
            ];
            let exe = bases.into_iter().flatten().filter(|b| b.is_absolute()).find_map(|b| {
                ["Win64", "Win32"]
                    .iter()
                    .map(|a| b.join(format!(r"Launcher\Portal\Binaries\{a}\EpicGamesLauncher.exe")))
                    .find(|p| p.is_file())
            })?;
            let registry = || inventory::program_version(&inventory::programs(true), "Epic Games Launcher");
            let (a, b) = (exe.clone(), exe.clone());
            Some(Found {
                exe,
                version: Box::new(move || {
                    let reg = registry();
                    if reg.is_empty() { file_version(&a) } else { reg }
                }),
                marker: Box::new(move || format!("{}|{}", registry(), file_version(&b))),
            })
        }
        App::Discord => {
            // Per user install: the folder of the account this process runs as.
            let root = crate::paths::local_app_data().join("Discord");
            let exe = root.join("Update.exe");
            (root.is_absolute() && exe.is_file()).then(|| simple(exe, move || highest_version_dir(&root, "app-")))
        }
    }
}

fn process_running(name: &str) -> bool {
    // SAFETY: the snapshot handle is closed below; the entry carries its size.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return false };
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut found = false;
        let mut next = Process32FirstW(snapshot, &mut entry);
        while next.is_ok() && !found {
            let len = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
            found = String::from_utf16_lossy(&entry.szExeFile[..len]).eq_ignore_ascii_case(name);
            next = Process32NextW(snapshot, &mut entry);
        }
        let _ = CloseHandle(snapshot);
        found
    }
}

/// Polls until the version differs from `from`, the time is up or the user cancels.
fn wait_change(ctx: &Ctx, get: &dyn Fn() -> String, from: &str, limit: Duration, poll: Duration) -> Option<String> {
    let started = Instant::now();
    loop {
        let now = get();
        if !now.is_empty() && now != from {
            return Some(now);
        }
        if started.elapsed() >= limit || ctx.cancelled() {
            return None;
        }
        std::thread::sleep(poll);
    }
}

fn row(u: &Updater, version: String, excluded: bool) -> Item {
    let mut i = Item {
        id: u.id.into(),
        group: t!("Programme mit eigenem Updater", "Apps with their own updater"),
        title: Text::raw(u.name),
        from: version,
        selectable: true,
        preselect: u.preselect && !excluded,
        actions: vec![Action::Update, Action::Exclude],
        ..Item::default()
    };
    i.subtitle = match u.kind {
        Kind::Oneshot => t!("Update-Prüfung des Herstellers anstoßen", "Trigger the vendor's update check"),
        Kind::Rum => t!("Installiert alle verfügbaren Adobe-Updates", "Installs all available Adobe updates"),
        Kind::Start => t!("Startet das Programm, damit es sich aktualisiert", "Starts the program so it can update itself"),
    };
    i
}

/// Items of this source (`id` = the part after `source|`) and notes.
pub fn scan(_ctx: &Ctx, settings: &MachineSettings) -> (Vec<Item>, Vec<(Severity, Text)>) {
    let items = UPDATERS
        .iter()
        .filter_map(|u| {
            let found = detect(u.app)?;
            let excluded = settings.excluded.contains(&format!("selfupdater|{}", u.id));
            Some(row(u, (found.version)(), excluded))
        })
        .collect();
    (items, Vec::new())
}

pub fn apply(ctx: &Ctx, id: &str, _settings: &MachineSettings) -> Outcome {
    let Some(u) = UPDATERS.iter().find(|u| u.id == id) else {
        return Outcome::new(Text::raw(id), Status::Skipped, t!("Unbekannter Eintrag", "Unknown entry"));
    };
    let out = |status, message| Outcome::new(Text::raw(u.name), status, message);
    if ctx.cancelled() {
        return out(Status::Cancelled, t!("abgebrochen", "cancelled"));
    }
    let Some(found) = detect(u.app) else {
        return out(Status::Skipped, t!("Programm nicht installiert", "Program not installed"));
    };
    if u.kind == Kind::Start && process_running(u.process) {
        // A running launcher updates itself; a second instance would be pointless.
        return out(
            Status::Skipped,
            t!("Programm läuft bereits und aktualisiert sich selbst", "Program is already running and updates itself"),
        );
    }
    if ctx.dry_run {
        return out(Status::Planned, t!("Testlauf: nichts ausgeführt", "Dry run: nothing executed"));
    }
    let from = (found.marker)();
    ctx.progress(None, Text::new(format!("{}: Update läuft", u.name), format!("{}: updating", u.name)));
    ctx.log(Level::Info, Text::raw(format!("{} {}", found.exe.display(), u.args.join(" "))));
    let left_running = || {
        t!(
            "Programm gestartet und läuft weiter, damit es sich aktualisieren kann",
            "Program started and left running so it can update itself"
        )
    };
    let updated = || {
        let to = (found.version)();
        out(Status::Done, t!("aktualisiert auf {to}", "updated to {to}"))
    };
    let wait = |ctx: &Ctx| {
        wait_change(ctx, &*found.marker, &from, Duration::from_secs(u.wait_min * 60), Duration::from_secs(5))
    };
    match u.kind {
        Kind::Oneshot | Kind::Rum => {
            if trust::is_elevated() && !trust::is_trusted(&found.exe) {
                return out(Status::Skipped, t!("Updater liegt in einem ungeschützten Ordner", "Updater is in an unprotected folder"));
            }
            let minutes = if u.kind == Kind::Rum { 30 } else { 10 };
            // A fresh token: an installation is never killed half way.
            let result = crate::proc::run(&found.exe, u.args, Duration::from_secs(minutes * 60), &Cancel::default(), |line| {
                ctx.log(Level::Info, Text::raw(line));
            });
            let result = match result {
                Ok(r) if r.timed_out => return out(Status::Failed, t!("Zeitüberschreitung", "Timed out")),
                Ok(r) => r,
                Err(e) => return out(Status::Failed, Text::raw(e.to_string())),
            };
            if u.kind == Kind::Rum {
                let c = result.code;
                return if c == 0 {
                    out(Status::Done, t!("Adobe Remote Update Manager ausgeführt", "Adobe Remote Update Manager ran"))
                } else {
                    out(Status::Failed, t!("Fehlercode {c}", "Exit code {c}"))
                };
            }
            match wait(ctx) {
                Some(_) => updated(),
                None => out(
                    Status::Done,
                    t!(
                        "Update-Prüfung angestoßen, läuft im Hintergrund",
                        "Update check triggered, running in the background"
                    ),
                ),
            }
        }
        Kind::Start => match launch::start_as_user(&found.exe, u.args) {
            Err(LaunchError::NoUser) => out(
                Status::Skipped,
                t!(
                    "Kein angemeldeter Benutzer, für den das Programm gestartet werden kann",
                    "No signed-in user to start the program for"
                ),
            ),
            Err(LaunchError::Failed(e)) => out(Status::Failed, Text::raw(e)),
            Ok(()) => match wait(ctx) {
                Some(_) => updated(),
                None => out(Status::Done, left_running()),
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updates::vendor::trust::WorkDir;

    /// Read only (dry run). `cargo test -p omni-sys updates -- --ignored --nocapture`
    #[test]
    #[ignore = "reads this PC"]
    fn live_scan() {
        let ctx = Ctx::new(|_| {}, Default::default(), true);
        let s = MachineSettings::default();
        for i in scan(&ctx, &s).0 {
            let o = apply(&ctx, &i.id, &s);
            println!("self {} | {} | pre={} | {:?} {}", i.id, i.from, i.preselect, o.status, o.message.de);
        }
    }

    #[test]
    fn highest_version_is_numeric() {
        let dir = WorkDir::at(&std::env::temp_dir()).unwrap();
        for d in ["app-1.0.5", "app-1.0.10", "packages", "120.0.1.0", "121.0.2.0", "SetupMetrics"] {
            std::fs::create_dir(dir.path.join(d)).unwrap();
        }
        assert_eq!(highest_version_dir(&dir.path, "app-"), "1.0.10");
        assert_eq!(highest_version_dir(&dir.path, ""), "121.0.2.0");
        assert_eq!(highest_version_dir(Path::new(r"C:\does\not\exist"), ""), "");
    }

    #[test]
    fn hints_cover_the_old_map() {
        for id in [
            "EpicGames.EpicGamesLauncher", "Valve.Steam", "Blizzard.BattleNet", "ElectronicArts.EADesktop",
            "Ubisoft.Connect", "Discord.Discord", "Google.Chrome", "Microsoft.Edge",
        ] {
            let (vendor, hint) = hint_for_winget_id(id).unwrap();
            assert!(!vendor.is_empty() && !hint.de.is_empty() && !hint.en.is_empty(), "{id}");
        }
        assert!(hint_for_winget_id("Other.App").is_none());
        assert_eq!(winget_id("chrome"), Some("Google.Chrome"));
        assert_eq!(winget_id("adobe"), None);
    }

    #[test]
    fn only_browser_triggers_are_preselected() {
        let pre: Vec<&str> = UPDATERS.iter().filter(|u| row(u, String::new(), false).preselect).map(|u| u.id).collect();
        assert_eq!(pre, ["chrome", "edge"]);
        assert!(!row(&UPDATERS[0], String::new(), true).preselect);
    }

    #[test]
    fn launchers_are_never_run_as_updater_processes() {
        for u in &UPDATERS {
            assert_eq!(u.kind == Kind::Start, matches!(u.app, App::Epic | App::Discord));
        }
        assert_eq!(apply(&Ctx::silent(), "Valve.Steam", &MachineSettings::default()).status, Status::Skipped);
    }

    #[test]
    fn waits_until_the_version_changes() {
        let n = std::cell::Cell::new(0);
        let get = || {
            n.set(n.get() + 1);
            if n.get() >= 2 { "2".to_string() } else { "1".to_string() }
        };
        let ms = Duration::from_millis;
        assert_eq!(wait_change(&Ctx::silent(), &get, "1", ms(1000), ms(1)).as_deref(), Some("2"));
        assert_eq!(wait_change(&Ctx::silent(), &|| "1".into(), "1", ms(5), ms(1)), None);
    }

    #[test]
    fn own_process_is_found_and_versions_read() {
        let me = std::env::current_exe().unwrap();
        assert!(process_running(&me.file_name().unwrap().to_string_lossy()));
        assert!(!file_version(&crate::paths::windows_dir().join("explorer.exe")).is_empty());
    }
}
