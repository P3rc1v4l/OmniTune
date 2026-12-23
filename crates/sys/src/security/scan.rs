//! Scans and repairs with Windows' own tools: Defender, MRT, sfc and DISM.
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use omni_core::job::ScanKind;
use omni_core::{Cancel, Ctx, Level, Status, Text, t};

use super::status::{self, DEFENDER};
use super::{parse, wmi};

const HOURS_4: Duration = Duration::from_secs(4 * 3600);

pub struct Detection {
    pub id: String,
    pub name: String,
    pub path: String,
    pub time: i64,
    pub active: bool,
}

/// Defender detections since `since` (Unix seconds); `None` when they cannot be read.
pub fn detections(since: i64) -> Option<Vec<Detection>> {
    let _com = wmi::Com::new();
    let rows = wmi::query(DEFENDER, "SELECT * FROM MSFT_MpThreatDetection").ok()?;
    if rows.is_empty() {
        return Some(Vec::new());
    }
    let threats: HashMap<i64, (String, bool)> = wmi::query(DEFENDER, "SELECT * FROM MSFT_MpThreat")
        .unwrap_or_default()
        .iter()
        .filter_map(|r| {
            let name = r.text("ThreatName").unwrap_or_default();
            Some((r.number("ThreatID")?, (name, r.flag("IsActive").unwrap_or(false))))
        })
        .collect();
    Some(
        rows.iter()
            .filter_map(|r| {
                let time = parse::cim_time(&r.text("InitialDetectionTime")?)?;
                if time < since {
                    return None;
                }
                let threat = r.number("ThreatID").unwrap_or(0);
                let (name, active) = threats.get(&threat).cloned().unwrap_or_default();
                let path: String = r.list("Resources").first().map_or_else(String::new, |p| {
                    p.split_once(":_").map_or(p.as_str(), |x| x.1).chars().take(200).collect()
                });
                Some(Detection {
                    id: r.text("DetectionID").unwrap_or_else(|| format!("{threat}|{time}|{path}")),
                    name: if name.is_empty() { format!("Threat {threat}") } else { name },
                    path,
                    time,
                    active,
                })
            })
            .collect(),
    )
}

/// What the running tool reports to the heartbeat thread.
#[derive(Default)]
struct Shared {
    percent: Mutex<Option<f32>>,
    stop: AtomicBool,
}

impl Shared {
    fn set(&self, percent: f32) {
        if let Ok(mut p) = self.percent.lock() {
            *p = Some(percent);
        }
    }
    fn get(&self) -> Option<f32> {
        self.percent.lock().ok().and_then(|p| *p)
    }
}

struct StopOnDrop<'a>(&'a Shared);
impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::SeqCst);
    }
}

/// Runs `work` while a second thread reports elapsed time and progress. `expected` gives an
/// estimate for tools without percentages; `poll` is called every five seconds.
fn with_heartbeat<T>(
    ctx: &Ctx,
    label: &Text,
    expected: Option<u64>,
    mut poll: impl FnMut() + Send,
    work: impl FnOnce(&Shared) -> T,
) -> T {
    let shared = Shared::default();
    std::thread::scope(|scope| {
        let shared = &shared;
        scope.spawn(move || {
            let start = Instant::now();
            let (mut next_poll, mut next_log) = (5, 30);
            while !shared.stop.load(Ordering::SeqCst) {
                let secs = start.elapsed().as_secs();
                let clock = parse::clock(secs);
                let (fraction, suffix) = match (shared.get(), expected) {
                    (Some(p), _) => (Some(p / 100.0), Text::raw(format!("{p:.0} %"))),
                    (None, Some(e)) if secs < e => {
                        let left = (e - secs).div_ceil(60);
                        (
                            Some((secs as f32 / e as f32).min(0.95)),
                            t!("noch etwa {left} min (geschätzt)", "about {left} min left (estimate)"),
                        )
                    }
                    (None, Some(_)) => (Some(0.95), t!("dauert länger als üblich", "taking longer than usual")),
                    (None, None) => (None, t!("läuft", "running")),
                };
                let line = Text::new(
                    format!("{} · {clock} · {}", label.de, suffix.de),
                    format!("{} · {clock} · {}", label.en, suffix.en),
                );
                ctx.progress(fraction, line.clone());
                if secs >= next_log {
                    next_log = secs + 30;
                    ctx.log(Level::Info, line);
                }
                if secs >= next_poll {
                    next_poll = secs + 5;
                    poll();
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        });
        let _stop = StopOnDrop(shared);
        work(shared)
    })
}

/// Result of one scan.
struct Done {
    status: Status,
    message: Text,
}

fn done(status: Status, message: Text) -> Done {
    Done { status, message }
}

fn cancelled() -> Done {
    done(Status::Cancelled, t!("Abgebrochen", "Cancelled"))
}

fn start_failed(e: std::io::Error) -> Done {
    let e = e.to_string();
    done(Status::Failed, t!("Start fehlgeschlagen: {e}", "Could not start: {e}"))
}

fn timed_out() -> Done {
    done(Status::Failed, t!("Zeitüberschreitung", "Timed out"))
}

/// Duration of Defender's previous scan of this type, else a typical value.
fn expected_seconds(full: bool) -> u64 {
    let _com = wmi::Com::new();
    let prefix = if full { "FullScan" } else { "QuickScan" };
    wmi::query(DEFENDER, "SELECT * FROM MSFT_MpComputerStatus")
        .ok()
        .and_then(|rows| {
            let row = rows.first()?;
            let start = parse::cim_time(&row.text(&format!("{prefix}StartTime"))?)?;
            let end = parse::cim_time(&row.text(&format!("{prefix}EndTime"))?)?;
            u64::try_from(end - start).ok().filter(|d| (10..=86_400).contains(d))
        })
        .unwrap_or(if full { 3600 } else { 240 })
}

fn log_new(ctx: &Ctx, since: i64, seen: &mut HashSet<String>) {
    for d in detections(since).unwrap_or_default() {
        if seen.insert(d.id) {
            let (name, path) = (d.name, d.path);
            ctx.log(Level::Warn, t!("Fund: {name} ({path})", "Detected: {name} ({path})"));
        }
    }
}

fn defender(ctx: &Ctx, full: bool, label: &Text) -> Done {
    if status::defender_passive() {
        return done(
            Status::Skipped,
            t!("Ein anderer Virenschutz ist aktiv; Defender prüft nicht.", "Another antivirus is active; Defender does not scan."),
        );
    }
    let tool = crate::paths::program_files().join(r"Windows Defender\MpCmdRun.exe");
    let since = parse::now() - 5;
    let expected = expected_seconds(full);
    let mut seen = HashSet::new();
    let result = with_heartbeat(
        ctx,
        label,
        Some(expected),
        || log_new(ctx, since, &mut seen),
        |_| {
            let kind = if full { "2" } else { "1" };
            let timeout = Duration::from_secs(12 * 3600);
            crate::proc::run(&tool, &["-Scan", "-ScanType", kind], timeout, &ctx.cancel, |l| {
                ctx.log(Level::Info, Text::raw(l.trim()));
            })
        },
    );
    let out = match result {
        Ok(o) => o,
        Err(e) => return start_failed(e),
    };
    if out.cancelled || out.timed_out {
        // Killing the command line tool does not stop the scan inside the service.
        let _ = crate::proc::run(&tool, &["-Scan", "-Cancel"], Duration::from_secs(60), &Cancel::default(), |_| {});
        return if out.cancelled { cancelled() } else { timed_out() };
    }
    let found = detections(since);
    log_new(ctx, since, &mut seen);
    match found {
        Some(list) if !list.is_empty() => {
            let active = list.iter().any(|d| d.active);
            let mut names: Vec<String> = list.into_iter().map(|d| d.name).collect();
            names.sort();
            names.dedup();
            let names = names.join(", ");
            if active {
                done(Status::Failed, t!("Aktive Bedrohungen, bitte in Windows-Sicherheit handeln: {names}", "Active threats, act in Windows Security: {names}"))
            } else {
                done(Status::Done, t!("Bedrohungen gefunden und behandelt: {names}", "Threats found and handled: {names}"))
            }
        }
        _ if out.code != 0 => {
            let code = out.code;
            done(Status::Failed, t!("Defender meldet Fehlercode {code}", "Defender returned error code {code}"))
        }
        Some(_) => done(Status::Done, t!("Keine Bedrohungen gefunden", "No threats found")),
        None => done(Status::Done, t!("Prüfung beendet; Funde nicht lesbar", "Scan finished; detections not readable")),
    }
}

/// The part of `path` written after `offset` (from the start when the file was rotated).
fn read_new(path: &Path, offset: u64) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let from = if len < offset { 0 } else { offset };
    // Never read more than the last 2 MiB; stay on a UTF-16 boundary.
    let from = from.max(len.saturating_sub(2 << 20)) & !1;
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut bytes = Vec::new();
    file.take(2 << 20).read_to_end(&mut bytes).ok()?;
    Some(crate::proc::decode(&bytes))
}

fn mrt(ctx: &Ctx, label: &Text) -> Done {
    let tool = crate::paths::tool("MRT.exe");
    if !tool.is_file() {
        return done(Status::Skipped, t!("Das Tool zum Entfernen bösartiger Software ist nicht vorhanden", "The Malicious Software Removal Tool is not present"));
    }
    let log = crate::paths::windows_dir().join(r"debug\mrt.log");
    let offset = std::fs::metadata(&log).map(|m| m.len()).unwrap_or(0);
    let result = with_heartbeat(ctx, label, Some(300), || {}, |_| {
        crate::proc::run(&tool, &["/Q"], Duration::from_secs(3600), &ctx.cancel, |_| {})
    });
    let out = match result {
        Ok(o) => o,
        Err(e) => return start_failed(e),
    };
    if out.cancelled {
        return cancelled();
    }
    if out.timed_out {
        return timed_out();
    }
    let text = read_new(&log, offset).unwrap_or_default();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()).take(12) {
        ctx.log(Level::Info, Text::raw(line.chars().take(160).collect::<String>()));
    }
    let parsed = parse::mrt_log(&text);
    let names = parsed.threats.join(", ");
    if parsed.infected && parsed.removed {
        done(Status::Done, t!("Bedrohungen entfernt: {names}", "Threats removed: {names}"))
    } else if parsed.infected {
        done(Status::Failed, t!("Bedrohungen gefunden: {names}", "Threats found: {names}"))
    } else if parsed.clean || out.code == 0 || parsed.return_code == Some(0) {
        done(Status::Done, t!("Keine Bedrohungen gefunden", "No threats found"))
    } else {
        let code = out.code;
        done(Status::Failed, t!("Fehlercode {code}", "Error code {code}"))
    }
}

/// Runs a repair tool, turning its percentages into progress and keeping the other lines.
fn repair_tool(
    ctx: &Ctx,
    label: &Text,
    tool: &str,
    args: &[&str],
    cancel: &Cancel,
    percent: fn(&str) -> Option<f32>,
) -> std::io::Result<(crate::proc::Output, String)> {
    with_heartbeat(ctx, label, None, || {}, |shared| {
        let mut text = String::new();
        let mut logged = 0.0;
        let out = crate::proc::run(&crate::paths::tool(tool), args, HOURS_4, cancel, |line| {
            let line = parse::clean(line);
            if let Some(p) = percent(&line) {
                shared.set(p);
                if p >= logged + 10.0 {
                    logged = (p / 10.0).floor() * 10.0;
                    ctx.log(Level::Info, Text::raw(format!("{tool} {logged:.0} %")));
                }
            } else if !line.trim().is_empty() && text.len() < 100_000 {
                ctx.log(Level::Info, Text::raw(line.trim()));
                text.push_str(line.trim());
                text.push('\n');
            }
        })?;
        Ok((out, text))
    })
}

fn cbs_log() -> String {
    crate::paths::windows_dir().join(r"Logs\CBS\CBS.log").to_string_lossy().into_owned()
}

fn sfc(ctx: &Ctx, label: &Text) -> Done {
    let (out, text) = match repair_tool(ctx, label, "sfc.exe", &["/scannow"], &ctx.cancel, parse::sfc_percent) {
        Ok(r) => r,
        Err(e) => return start_failed(e),
    };
    if out.cancelled {
        return cancelled();
    }
    if out.timed_out {
        return timed_out();
    }
    let log = cbs_log();
    match parse::sfc_result(&text) {
        parse::Sfc::Clean => done(Status::Done, t!("Keine Integritätsverletzungen", "No integrity violations")),
        parse::Sfc::Repaired => done(Status::DoneRebootRequired, t!("Beschädigte Dateien repariert; bitte neu starten", "Corrupt files repaired; please restart")),
        parse::Sfc::Unfixed => done(Status::Failed, t!("Nicht alles reparierbar. Zuerst „DISM reparieren“, danach SFC erneut ausführen. Details: {log}", "Not everything could be repaired. Run \"DISM repair\" first, then SFC again. Details: {log}")),
        parse::Sfc::PendingReboot => done(Status::Failed, t!("Eine Reparatur steht aus; bitte neu starten und erneut prüfen", "A repair is pending; restart and scan again")),
        parse::Sfc::Unknown => {
            let code = out.code;
            done(Status::Failed, t!("Ergebnis unklar (Code {code}). Details: {log}", "Unclear result (code {code}). Details: {log}"))
        }
    }
}

fn dism(ctx: &Ctx, repair: bool, label: &Text) -> Done {
    let action = if repair { "/RestoreHealth" } else { "/CheckHealth" };
    let args = ["/Online", "/English", "/Cleanup-Image", action];
    // Interrupting a component store repair can leave the store inconsistent.
    let cancel = if repair { Cancel::default() } else { ctx.cancel.clone() };
    if repair {
        ctx.log(Level::Warn, t!("Die Reparatur kann nach dem Start nicht abgebrochen werden.", "The repair cannot be cancelled once started."));
    }
    let (out, text) = match repair_tool(ctx, label, "Dism.exe", &args, &cancel, parse::dism_percent) {
        Ok(r) => r,
        Err(e) => return start_failed(e),
    };
    if out.cancelled {
        return cancelled();
    }
    if out.timed_out {
        return timed_out();
    }
    // 3010: success, restart required.
    if out.code != 0 && out.code != 3010 {
        let code = format!("{:#010X}", out.code);
        let log = cbs_log();
        return done(Status::Failed, t!("DISM meldet Fehlercode {code}. Details: {log}", "DISM returned error code {code}. Details: {log}"));
    }
    let ok = if out.code == 3010 { Status::DoneRebootRequired } else { Status::Done };
    match parse::dism_result(&text) {
        parse::Dism::Healthy => done(ok, t!("Komponentenspeicher ist in Ordnung", "Component store is healthy")),
        parse::Dism::Repairable => done(ok, t!("Komponentenspeicher ist beschädigt, aber reparierbar: „DISM reparieren“ ausführen", "Component store is damaged but repairable: run \"DISM repair\"")),
        parse::Dism::Unrepairable => done(Status::Failed, t!("Komponentenspeicher lässt sich nicht reparieren", "The component store cannot be repaired")),
        parse::Dism::Repaired => done(ok, t!("Reparatur abgeschlossen", "Repair completed")),
        parse::Dism::Unknown => done(ok, t!("Beendet", "Finished")),
    }
}

pub fn title(kind: ScanKind) -> Text {
    match kind {
        ScanKind::DefenderQuick => t!("Defender-Schnellprüfung", "Defender quick scan"),
        ScanKind::DefenderFull => t!("Vollständige Defender-Prüfung", "Defender full scan"),
        ScanKind::Mrt => t!("Entfernungstool für bösartige Software", "Malicious Software Removal Tool"),
        ScanKind::Sfc => t!("Systemdateien prüfen (SFC)", "Check system files (SFC)"),
        ScanKind::DismCheck => t!("Komponentenspeicher prüfen (DISM)", "Check component store (DISM)"),
        ScanKind::DismRepair => t!("Komponentenspeicher reparieren (DISM)", "Repair component store (DISM)"),
    }
}

/// Returns status and message with the elapsed time appended.
pub fn execute(ctx: &Ctx, kind: ScanKind) -> (Status, Text) {
    if ctx.dry_run {
        return (Status::Planned, t!("Würde ausgeführt", "Would be run"));
    }
    if !crate::optimize::native::is_elevated() {
        return (Status::Skipped, t!("Benötigt Administratorrechte", "Requires administrator rights"));
    }
    if ctx.cancelled() {
        let c = cancelled();
        return (c.status, c.message);
    }
    let start = Instant::now();
    let label = title(kind);
    ctx.log(Level::Info, label.clone());
    ctx.progress(None, label.clone());
    let result = match kind {
        ScanKind::DefenderQuick => defender(ctx, false, &label),
        ScanKind::DefenderFull => defender(ctx, true, &label),
        ScanKind::Mrt => mrt(ctx, &label),
        ScanKind::Sfc => sfc(ctx, &label),
        ScanKind::DismCheck => dism(ctx, false, &label),
        ScanKind::DismRepair => dism(ctx, true, &label),
    };
    let clock = parse::clock(start.elapsed().as_secs());
    let message = Text::new(
        format!("{} (Dauer {clock})", result.message.de),
        format!("{} (took {clock})", result.message.en),
    );
    let level = if result.status == Status::Failed { Level::Error } else { Level::Ok };
    ctx.log(level, message.clone());
    ctx.progress(1.0, t!("Fertig", "Done"));
    (result.status, message)
}
