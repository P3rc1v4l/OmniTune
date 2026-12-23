//! OEM driver sources: ASUS support API, Dell Command | Update, Lenovo System Update and HP Image
//! Assistant. BIOS and firmware are shown but never installed.
pub(crate) mod inventory;
pub(crate) mod launch;
pub(crate) mod trust;

mod asus;
mod asus_install;
mod tools;
mod web;

use std::path::{Path, PathBuf};
use std::time::Duration;

use omni_core::settings::MachineSettings;
use omni_core::{Action, Cancel, Ctx, Item, Level, Outcome, Severity, Status, Text, t};

use inventory::Machine;
use launch::LaunchError;
use tools::{Entry, Exit};
use trust::WorkDir;

const DRIVERHUB_URL: &str = "https://driverhub.asus.com";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vendor {
    Dell,
    Lenovo,
    Hp,
    Asus,
    Other,
}

fn vendor_of_name(text: &str) -> Vendor {
    let t = text.trim().to_lowercase();
    let words: Vec<&str> = t.split(|c: char| !c.is_alphanumeric()).collect();
    if words.contains(&"dell") || t.contains("alienware") {
        Vendor::Dell
    } else if t.contains("lenovo") {
        Vendor::Lenovo
    } else if words.first() == Some(&"hp") || t.contains("hewlett") || t.contains("hp inc") {
        Vendor::Hp
    } else if t.contains("asus") {
        Vendor::Asus
    } else {
        Vendor::Other
    }
}

/// Computer manufacturer first, baseboard as fallback (custom built PCs).
fn vendor_of(m: &Machine) -> Vendor {
    match vendor_of_name(&m.manufacturer) {
        Vendor::Other => vendor_of_name(&m.board_manufacturer),
        v => v,
    }
}

type Notes = Vec<(Severity, Text)>;

fn firmware_text() -> Text {
    t!(
        "BIOS/Firmware: wird nie automatisch installiert. Bitte manuell mit Netzteil und ohne Unterbrechung installieren.",
        "BIOS/firmware: never installed automatically. Install manually on AC power without interruption."
    )
}

/// A row; `installable` rows offer Update and can be ticked, all others can only be excluded.
fn item(id: &str, vendor: &str, title: String, from: String, to: String, installable: bool) -> Item {
    Item {
        id: id.into(),
        group: t!("Treiber und Hersteller ({vendor})", "Drivers and manufacturer ({vendor})"),
        title: Text::raw(title),
        from,
        to,
        selectable: installable,
        actions: if installable { vec![Action::Update, Action::Exclude] } else { vec![Action::Exclude] },
        ..Item::default()
    }
}

fn manual_item(id: &str, vendor: &str, title: String, from: String, to: String, bios: bool) -> Item {
    let mut i = item(id, vendor, title, from, to, false);
    i.tag = Some(if bios {
        (Severity::Critical, t!("Nur manuell", "Manual only"))
    } else {
        (Severity::Warn, t!("Nur manuell", "Manual only"))
    });
    if bios {
        i.subtitle = firmware_text();
    }
    i
}

/// Runs a vendor tool from Program Files. Elevated processes start nothing from elsewhere; the
/// path comes from [`trust::find_program`] and is checked again with links resolved.
fn run_tool(ctx: &Ctx, tool: &Path, args: &[String], minutes: u64, cancel: &Cancel) -> Result<i32, Status> {
    if trust::is_elevated() && !trust::is_trusted(tool) {
        return Err(Status::Skipped);
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = crate::proc::run(tool, &args, Duration::from_secs(minutes * 60), cancel, |line| {
        ctx.log(Level::Info, Text::raw(line));
    })
    .map_err(|_| Status::Failed)?;
    match (out.cancelled, out.timed_out) {
        (true, _) => Err(Status::Cancelled),
        (_, true) => Err(Status::Failed),
        _ => Ok(out.code),
    }
}

fn dell_cli() -> Option<PathBuf> {
    trust::find_program(&[r"Dell\CommandUpdate\dcu-cli.exe", r"Dell\Dell Command Update\dcu-cli.exe"])
}
fn lenovo_cli() -> Option<PathBuf> {
    trust::find_program(&[r"Lenovo\System Update\tvsu.exe"])
}
fn hpia() -> Option<PathBuf> {
    trust::find_program(&[r"HP\HP Image Assistant\HPImageAssistant.exe", r"HP\HPImageAssistant\HPImageAssistant.exe"])
}

/// One row that runs the whole tool, plus non installable rows for BIOS and firmware: the tools
/// apply their updates as a batch, so single updates cannot be ticked.
fn batch_rows(prefix: &str, vendor: &str, tool_name: &str, entries: &[Entry]) -> Vec<Item> {
    let mut out = Vec::new();
    let (firmware, normal): (Vec<&Entry>, Vec<&Entry>) =
        entries.iter().partition(|e| tools::is_firmware(&e.category, &e.name));
    if !normal.is_empty() {
        let n = normal.len();
        let mut all = item(&format!("{prefix}|all"), vendor, tool_name.into(), String::new(), String::new(), true);
        all.subtitle = t!("{n} Treiber-Updates, werden zusammen installiert", "{n} driver updates, installed together");
        all.details = normal.iter().map(|e| (Text::raw(&e.name), Text::raw(&e.version))).collect();
        out.push(all);
    }
    for e in firmware {
        out.push(manual_item(
            &format!("{prefix}|{}", e.id),
            vendor,
            e.name.clone(),
            String::new(),
            e.version.clone(),
            true,
        ));
    }
    out
}

fn check_row(prefix: &str, vendor: &str, tool_name: &str, why: Text) -> Item {
    let mut i = item(&format!("{prefix}|all"), vendor, tool_name.into(), String::new(), String::new(), true);
    i.subtitle = why;
    i
}

fn read_report(path: Option<PathBuf>) -> String {
    path.and_then(|p| std::fs::read(p).ok()).map(|b| crate::proc::decode(&b)).unwrap_or_default()
}

/// Scan of a report writing tool (Dell, HP).
fn report_scan(
    ctx: &Ctx,
    prefix: &str,
    vendor: &str,
    tool_name: &str,
    tool: &Path,
    hp: bool,
    notes: &mut Notes,
) -> Vec<Item> {
    let unelevated = || {
        check_row(
            prefix,
            vendor,
            tool_name,
            t!(
                "Suche und Installation brauchen Administratorrechte",
                "Checking and installing need administrator rights"
            ),
        )
    };
    if !trust::is_elevated() {
        return vec![unelevated()];
    }
    let failed = |notes: &mut Notes| {
        notes.push((
            Severity::Warn,
            t!("Suche fehlgeschlagen ({tool_name})", "Scan failed ({tool_name})"),
        ));
    };
    let Ok(dir) = WorkDir::new() else {
        failed(notes);
        return Vec::new();
    };
    let args = if hp { tools::hp_args(&dir.path, false) } else { tools::dell_scan_args(&dir.path) };
    let exit = match run_tool(ctx, tool, &args, if hp { 15 } else { 10 }, &ctx.cancel) {
        Ok(code) if hp => tools::hp_exit(code),
        Ok(code) => tools::dell_exit(code),
        Err(_) => {
            failed(notes);
            return Vec::new();
        }
    };
    match exit {
        Exit::NoUpdates => Vec::new(),
        Exit::Ok | Exit::Reboot => {
            let entries = if hp {
                let json = tools::find_report(&dir.path, &["json"], "");
                let file = json.or_else(|| tools::find_report(&dir.path, &["xml"], ""));
                tools::parse_hp(&read_report(file))
            } else {
                tools::parse_dell(&read_report(tools::find_report(&dir.path, &["xml"], "applicable")))
            };
            // HP installs the driver category only, so nothing else is counted.
            let entries: Vec<Entry> = entries.into_iter().filter(|e| !hp || tools::hp_batch_entry(e)).collect();
            batch_rows(prefix, vendor, tool_name, &entries)
        }
        _ => {
            failed(notes);
            Vec::new()
        }
    }
}

struct AsusTools {
    hub: Option<PathBuf>,
    hub_version: String,
    any: bool,
}

fn asus_tools() -> AsusTools {
    let hub = trust::find_program(&[r"ASUS\AsusDriverHub\ASUS DriverHub.exe"]);
    let programs = inventory::programs(false);
    let hub_version = inventory::program_version(&programs, "ASUS DriverHub");
    let any = hub.is_some()
        || !hub_version.is_empty()
        || trust::find_program(&[r"ASUS\AsusDriverHub\ADU.exe"]).is_some()
        || inventory::store_app("ArmouryCrate")
        || inventory::store_app("ASUSPCAssistant");
    AsusTools { hub, hub_version, any }
}

fn records_path() -> PathBuf {
    crate::paths::machine_data().join("asus-installed.json")
}

fn records() -> asus::Records {
    crate::store::read_json(&records_path())
}

fn asus_candidates(m: &Machine) -> Option<Vec<asus::Candidate>> {
    let board_is_asus = vendor_of_name(&m.board_manufacturer) == Vendor::Asus;
    let (files, bios) =
        asus::support_data(&asus::model_names(m, board_is_asus), inventory::windows_build(), web::get_text)?;
    Some(asus::analyze(&files, &bios, m, &inventory::drivers(), &inventory::programs(true), &records()))
}

fn asus_item(c: &asus::Candidate) -> Item {
    use asus::{Class, Install};
    let title = asus::short_title(&c.file.title, &format!("{} {}", c.file.category, c.file.version));
    let id = format!("asus|{}", c.id);
    let (from, to) = (c.from.clone(), c.file.version.clone());
    let mut i = match c.class {
        Class::Bios => manual_item(&id, "ASUS", title, from, to, true),
        Class::Utility => {
            let mut i = manual_item(&id, "ASUS", title, from, to, false);
            i.subtitle = t!(
                "ASUS-Hilfsprogramm: wird nicht automatisch installiert. Bei Bedarf manuell installieren.",
                "ASUS utility: not installed automatically. Install it manually if you need it."
            );
            i
        }
        Class::Unsure => {
            let mut i = item(&id, "ASUS", title, from, to, false);
            i.tag = Some((Severity::Neutral, t!("Unsicher", "Unsure")));
            i.subtitle = t!(
                "ASUS listet ein möglicherweise neueres Paket, die Version lässt sich aber nicht sicher mit dem installierten Treiber vergleichen. Bitte im ASUS DriverHub prüfen.",
                "ASUS lists a possibly newer package, but its version cannot be compared reliably with the installed driver. Please check in ASUS DriverHub."
            );
            i
        }
        Class::Driver(Install::Inf) => {
            let mut i = item(&id, "ASUS", title, from, to, true);
            i.preselect = true;
            i.subtitle = t!(
                "Signiertes ASUS-Treiberpaket: wird nach SHA-256- und Signaturprüfung automatisch über pnputil installiert.",
                "Signed ASUS driver package: installed automatically via pnputil after SHA-256 and signature checks."
            );
            i
        }
        Class::Driver(Install::Installer) => {
            let mut i = item(&id, "ASUS", title, from, to, true);
            i.subtitle = t!(
                "ASUS-Paket mit eigenem Installationsprogramm: wird geladen und geprüft, danach öffnet sich das Setup zum Abschließen.",
                "ASUS package with its own installer: downloaded and verified, then the setup opens for you to finish."
            );
            i
        }
    };
    if let Some((y, mo, d)) = c.file.date {
        i.details.push((t!("Veröffentlicht", "Released"), Text::raw(format!("{y:04}-{mo:02}-{d:02}"))));
    }
    i
}

fn driverhub_item(tools: &AsusTools) -> Item {
    let mut i = item(
        "asus|driverhub",
        "ASUS",
        "ASUS DriverHub / MyASUS".into(),
        tools.hub_version.clone(),
        String::new(),
        true,
    );
    i.subtitle = t!(
        "ASUS bietet keine Befehlszeile. Treiber im ASUS DriverHub bzw. MyASUS prüfen und dort installieren.",
        "ASUS offers no command line. Check and install drivers in ASUS DriverHub or MyASUS."
    );
    i
}

fn scan_rows(ctx: &Ctx, m: &Machine, notes: &mut Notes) -> Vec<Item> {
    match vendor_of(m) {
        Vendor::Dell => dell_cli().map_or_else(Vec::new, |cli| {
            report_scan(ctx, "dell", "Dell", "Dell Command | Update", &cli, false, notes)
        }),
        Vendor::Hp => {
            if let Some(cli) = hpia() {
                return report_scan(ctx, "hp", "HP", "HP Image Assistant", &cli, true, notes);
            }
            let outside = [r"C:\SWSetup\HPImageAssistant", r"C:\HPIA"]
                .iter()
                .any(|d| Path::new(d).join("HPImageAssistant.exe").is_file());
            if outside {
                notes.push((
                    Severity::Warn,
                    t!(
                        "HP Image Assistant liegt in einem ungeschützten Ordner und wird nicht ausgeführt. Bitte unter „Programme“ (Program Files) installieren.",
                        "HP Image Assistant is in an unprotected folder and is not run. Please install it under Program Files."
                    ),
                ));
            }
            Vec::new()
        }
        Vendor::Lenovo => lenovo_cli().map_or_else(Vec::new, |_| {
            vec![check_row(
                "lenovo",
                "Lenovo",
                "Lenovo System Update",
                t!("Prüft und installiert Treiber in einem Schritt", "Checks and installs drivers in one step"),
            )]
        }),
        Vendor::Asus => {
            if let Some(list) = asus_candidates(m) {
                list.iter().map(asus_item).collect()
            } else {
                notes.push((
                    Severity::Warn,
                    t!(
                        "ASUS-Treiberliste nicht erreichbar oder Modell unbekannt",
                        "ASUS driver list not reachable or model unknown"
                    ),
                ));
                let t = asus_tools();
                if t.any { vec![driverhub_item(&t)] } else { Vec::new() }
            }
        }
        Vendor::Other => Vec::new(),
    }
}

/// Items of this source (`id` = the part after `source|`) and notes.
pub fn scan(ctx: &Ctx, settings: &MachineSettings) -> (Vec<Item>, Vec<(Severity, Text)>) {
    let mut notes = Vec::new();
    let mut items = scan_rows(ctx, &inventory::machine(), &mut notes);
    for i in &mut items {
        if settings.excluded.contains(&format!("vendor|{}", i.id)) {
            i.preselect = false;
        }
    }
    (items, notes)
}

fn out(title: &str, status: Status, message: Text) -> Outcome {
    Outcome::new(Text::raw(title), status, message)
}

fn not_installed(title: &str) -> Outcome {
    out(title, Status::Skipped, t!("Hersteller-Tool nicht installiert", "Vendor tool not installed"))
}

fn dry_run(title: &str) -> Outcome {
    out(title, Status::Planned, t!("Testlauf: nichts ausgeführt", "Dry run: nothing executed"))
}

fn needs_admin(title: &str) -> Outcome {
    out(title, Status::Failed, t!("Administratorrechte erforderlich", "Administrator rights required"))
}

fn tool_outcome(title: &str, result: Result<Exit, Status>) -> Outcome {
    match result {
        Ok(Exit::Ok) => out(title, Status::Done, t!("installiert", "installed")),
        Ok(Exit::Reboot) => out(title, Status::DoneRebootRequired, t!("Neustart erforderlich", "Restart required")),
        Ok(Exit::NoUpdates) => out(title, Status::Skipped, t!("Keine Updates gefunden", "No updates found")),
        Ok(Exit::NoAdmin) => needs_admin(title),
        Ok(Exit::Busy) => {
            out(title, Status::Failed, t!("Das Tool läuft bereits", "The tool is already running"))
        }
        Ok(Exit::Failed(c)) => out(title, Status::Failed, t!("Fehlercode {c}", "Exit code {c}")),
        Err(Status::Cancelled) => out(title, Status::Cancelled, t!("abgebrochen", "cancelled")),
        Err(s) => out(
            title,
            s,
            t!("Tool nicht ausführbar oder Zeitüberschreitung", "Tool could not run or timed out"),
        ),
    }
}

/// Dell / Lenovo / HP: the whole batch (the tools cannot leave out a single update). Excluding the
/// batch row `vendor|<prefix>|all` blocks it.
fn apply_batch(ctx: &Ctx, prefix: &str, settings: &MachineSettings) -> Outcome {
    let (title, cli) = match prefix {
        "dell" => ("Dell Command | Update", dell_cli()),
        "lenovo" => ("Lenovo System Update", lenovo_cli()),
        _ => ("HP Image Assistant", hpia()),
    };
    let Some(cli) = cli else { return not_installed(title) };
    let excluded = format!("vendor|{prefix}|all");
    if settings.excluded.contains(&excluded) {
        return out(title, Status::Skipped, t!("ausgeschlossen", "excluded"));
    }
    if ctx.dry_run {
        return dry_run(title);
    }
    if !trust::is_elevated() {
        return needs_admin(title);
    }
    let Ok(dir) = WorkDir::new() else {
        return out(title, Status::Failed, t!("Arbeitsordner nicht anlegbar", "Cannot create the work folder"));
    };
    ctx.progress(None, t!("{title} installiert Treiber", "{title} is installing drivers"));
    let (args, exit): (Vec<String>, fn(i32) -> Exit) = match prefix {
        "dell" => (tools::dell_apply_args(&dir.path), tools::dell_exit),
        "lenovo" => (tools::lenovo_apply_args(), tools::lenovo_exit),
        _ => (tools::hp_args(&dir.path, true), tools::hp_exit),
    };
    // A fresh token: a driver installation is never killed half way.
    tool_outcome(title, run_tool(ctx, &cli, &args, 60, &Cancel::default()).map(exit))
}

fn open_driverhub(ctx: &Ctx) -> Outcome {
    let title = "ASUS DriverHub / MyASUS";
    if ctx.dry_run {
        return dry_run(title);
    }
    // GUI: always as the signed in user (a browser must not run as administrator).
    let started = match asus_tools().hub {
        Some(hub) => launch::start_as_user(&hub, &[]),
        None => launch::start_as_user(&crate::paths::windows_dir().join("explorer.exe"), &[DRIVERHUB_URL]),
    };
    match started {
        Ok(()) => out(
            title,
            Status::Done,
            t!(
                "Hersteller-Oberfläche geöffnet, Updates dort anwenden",
                "Vendor app opened, apply the updates there"
            ),
        ),
        Err(LaunchError::NoUser) => out(
            title,
            Status::Skipped,
            t!(
                "Kein angemeldeter Benutzer, für den das Programm gestartet werden kann",
                "No signed-in user to start the program for"
            ),
        ),
        Err(LaunchError::Failed(e)) => out(title, Status::Failed, Text::raw(e)),
    }
}

fn apply_asus(ctx: &Ctx, group: &str) -> Outcome {
    let manual = |title: &str| {
        out(
            title,
            Status::Skipped,
            t!(
                "Wird nicht automatisch installiert, bitte manuell installieren",
                "Not installed automatically, please install manually"
            ),
        )
    };
    match group {
        "driverhub" => return open_driverhub(ctx),
        "bios" => return out("ASUS BIOS", Status::Skipped, firmware_text()),
        g if g.starts_with("util-") => return manual(g),
        _ => {}
    }
    let Some(profile) = asus::profile_by_id(group) else {
        return out(group, Status::Skipped, t!("Unbekannter Eintrag", "Unknown entry"));
    };
    // Re-resolve: URL and hash always come fresh from ASUS, never from the caller.
    let found = asus_candidates(&inventory::machine()).and_then(|l| l.into_iter().find(|c| c.id == profile.id));
    let Some(c) = found else {
        return out(
            group,
            Status::Skipped,
            t!("Eintrag wird von ASUS nicht mehr angeboten", "Entry is no longer offered by ASUS"),
        );
    };
    let title = asus::short_title(&c.file.title, group);
    let asus::Class::Driver(mode) = c.class else { return manual(&title) };
    if tools::is_firmware(&c.file.category, &c.file.title) {
        return out(&title, Status::Skipped, firmware_text());
    }
    if ctx.dry_run {
        return dry_run(&title);
    }
    if !trust::is_elevated() {
        return needs_admin(&title);
    }
    let Ok(mut dir) = WorkDir::new() else {
        return out(&title, Status::Failed, t!("Arbeitsordner nicht anlegbar", "Cannot create the work folder"));
    };
    let io = asus_install::Io {
        download: &web::download,
        verify: &trust::verify_signature,
        pnputil: &asus_install::run_pnputil,
        launch: &|exe| launch::start_as_user(exe, &[]),
    };
    let request = asus_install::Request { url: &c.file.url, sha256: &c.file.sha256, mode };
    let done = asus_install::install(ctx, &request, &dir.path, &io);
    if done.keep_files {
        dir.keep();
    }
    if done.installed {
        let mut pnp: Vec<String> =
            asus::pnp_matches(profile, &inventory::drivers()).iter().map(|d| d.version.clone()).collect();
        pnp.dedup();
        let mut map = records();
        map.insert(profile.id.into(), asus::Record { version: c.file.version.clone(), pnp });
        if let Err(e) = crate::store::write_json(&records_path(), &map) {
            ctx.log(Level::Warn, Text::raw(e.to_string()));
        }
    }
    out(&title, done.status, done.message)
}

pub fn apply(ctx: &Ctx, id: &str, settings: &MachineSettings) -> Outcome {
    if ctx.cancelled() {
        return out(id, Status::Cancelled, t!("abgebrochen", "cancelled"));
    }
    match id.split_once('|') {
        Some((prefix @ ("dell" | "lenovo" | "hp"), "all")) => apply_batch(ctx, prefix, settings),
        Some(("dell" | "hp" | "lenovo", _)) => out(id, Status::Skipped, firmware_text()),
        Some(("asus", group)) => apply_asus(ctx, group),
        _ => out(id, Status::Skipped, t!("Unbekannter Eintrag", "Unknown entry")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendor_names() {
        assert_eq!(vendor_of_name("Dell Inc."), Vendor::Dell);
        assert_eq!(vendor_of_name("Alienware"), Vendor::Dell);
        assert_eq!(vendor_of_name("LENOVO"), Vendor::Lenovo);
        assert_eq!(vendor_of_name("HP"), Vendor::Hp);
        assert_eq!(vendor_of_name("Hewlett-Packard"), Vendor::Hp);
        assert_eq!(vendor_of_name("ASUSTeK COMPUTER INC."), Vendor::Asus);
        for other in ["Acme", "", "Dellingr", "Micro-Star"] {
            assert_eq!(vendor_of_name(other), Vendor::Other, "{other}");
        }
        let custom = Machine {
            manufacturer: "System manufacturer".into(),
            board_manufacturer: "ASUSTeK COMPUTER INC.".into(),
            ..Default::default()
        };
        assert_eq!(vendor_of(&custom), Vendor::Asus);
    }

    #[test]
    fn batch_rows_keep_bios_manual() {
        let entries = tools::parse_hp(
            r#"[{"SoftPaqId":"sp1","Name":"Audio Driver","Version":"6","Category":"Driver"},{"SoftPaqId":"sp2","Name":"System BIOS","Version":"2","Category":"BIOS"}]"#,
        );
        let rows = batch_rows("hp", "HP", "HP Image Assistant", &entries);
        assert_eq!(rows.len(), 2);
        assert!(rows[0].id == "hp|all" && rows[0].selectable && !rows[0].preselect);
        assert!(rows[1].id == "hp|sp2" && !rows[1].selectable && rows[1].actions == [Action::Exclude]);
    }

    #[test]
    fn manual_entries_and_junk_are_refused() {
        let ctx = Ctx::new(|_| {}, Default::default(), true);
        let s = MachineSettings::default();
        for id in ["asus|bios", "asus|util-x", "asus|nope", "dell|XYZ99", "hp|sp2", "garbage", "nobody|1", ""] {
            assert_eq!(apply(&ctx, id, &s).status, Status::Skipped, "{id}");
        }
        assert_eq!(apply(&ctx, "asus|driverhub", &s).status, Status::Planned);
    }

    #[test]
    fn asus_rows() {
        let c = |class| asus::Candidate {
            id: "x".into(),
            class,
            file: asus::File { title: "T".into(), version: "2".into(), ..Default::default() },
            from: "1".into(),
        };
        let inf = asus_item(&c(asus::Class::Driver(asus::Install::Inf)));
        assert!(inf.selectable && inf.preselect && inf.id == "asus|x");
        assert!(!asus_item(&c(asus::Class::Driver(asus::Install::Installer))).preselect);
        for class in [asus::Class::Bios, asus::Class::Utility, asus::Class::Unsure] {
            let i = asus_item(&c(class));
            assert!(!i.selectable && !i.preselect && i.actions == [Action::Exclude]);
        }
    }

    /// Read only: web requests and registry. `cargo test -p omni-sys updates -- --ignored --nocapture`
    #[test]
    #[ignore = "needs network"]
    fn live_scan() {
        let m = inventory::machine();
        println!("{:?} {m:?}", vendor_of(&m));
        for d in inventory::drivers() {
            if ["NET", "MEDIA", "DISPLAY", "BLUETOOTH", "USB", "UCM"].contains(&d.class.as_str()) {
                println!("{} | {} | {} | {} {:?}", d.class, d.provider, d.device, d.version, d.date);
            }
        }
        let (items, notes) = scan(&Ctx::silent(), &MachineSettings::default());
        for i in items {
            println!("{} | {} | {} -> {} | pre={}", i.id, i.title.de, i.from, i.to, i.preselect);
        }
        println!("{notes:?}");
        let shell = crate::paths::windows_dir().join("explorer.exe");
        println!("signature explorer.exe: {:?}", trust::verify_signature(&shell));
        // Third party driver catalogs and ASUS programs, as the install path sees them.
        let store = crate::paths::system32().join(r"DriverStore\FileRepository");
        let cats = std::fs::read_dir(store).into_iter().flatten().flatten().filter(|d| {
            let n = d.file_name().to_string_lossy().to_lowercase();
            n.starts_with("rt") || n.starts_with("mtk")
        });
        let cats = cats.filter_map(|d| {
            std::fs::read_dir(d.path())
                .ok()?
                .flatten()
                .map(|f| f.path())
                .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("cat")))
        });
        let asus = trust::find_program(&[r"ASUS\AsusDriverHub\ADU.exe"]);
        for file in cats.take(12).chain(asus) {
            let r = trust::verify_signature(&file);
            let ok = r.as_ref().is_ok_and(trust::is_driver_signer);
            println!("sig {ok} {} {r:?}", file.file_name().unwrap_or_default().to_string_lossy());
        }
    }
}
