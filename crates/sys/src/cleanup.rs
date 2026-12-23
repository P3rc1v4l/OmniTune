//! Disk cleanup: scan with real sizes and link safe deletion (see [`walk`]).
use std::collections::HashSet;
use std::time::{Duration, Instant};

use omni_core::util::format_bytes;
use omni_core::{
    Action, Cancel, Ctx, Item, Lang, Level, Report, ScanResult, Severity, Status, Text, t,
};

use crate::optimize::native;
use crate::{paths, proc, system};

mod catalog;
#[cfg(test)]
pub(crate) mod testutil;
mod walk;
mod win;

use catalog::{Category, Kind, Roots, Withheld};
use walk::{Error, Keep, Stats, walk};

/// What the cleanup sees of the machine; tests point it into temporary folders.
struct Env {
    roots: Roots,
    processes: fn() -> Option<HashSet<String>>,
    /// What temporary folders must keep.
    needed: fn() -> Keep,
    /// This account is not the one of the signed-in user: its own folders are off limits.
    foreign: bool,
    /// Services, privileges, recycle bin and DISM of the real system.
    live: bool,
}

impl Env {
    fn system() -> Self {
        Self {
            roots: Roots::system(),
            processes: win::running_processes,
            needed: win::needed_files,
            foreign: native::foreign_account(),
            live: true,
        }
    }

    fn categories(&self) -> Vec<Category> {
        let mut all = catalog::categories(&self.roots);
        if self.foreign {
            all.iter_mut().for_each(Category::withhold);
        }
        all
    }

    fn keep(&self, category: &Category) -> Option<Keep> {
        category.places.iter().any(|p| p.rules.guarded).then(self.needed)
    }

    /// The first process of `category` that is running.
    fn blocker(&self, category: &Category) -> Option<&'static str> {
        if category.processes.is_empty() {
            return None;
        }
        // Unknown process list: treat as running rather than delete under an open app.
        let Some(running) = (self.processes)() else { return category.processes.first().copied() };
        category.processes.iter().copied().find(|p| running.contains(*p))
    }
}

fn sized(bytes: u64) -> (String, String) {
    (format_bytes(bytes, Lang::De), format_bytes(bytes, Lang::En))
}

#[derive(Default)]
struct Measure {
    stats: Stats,
    present: bool,
    /// Folders left out, by reason.
    denied: u32,
    refused: u32,
    failed: u32,
    /// The last unexpected error.
    code: u32,
}

impl Measure {
    fn record(&mut self, result: Result<Stats, Error>) {
        match result {
            Ok(s) => {
                self.present = true;
                self.stats.add(s);
            }
            Err(Error::Missing) => {}
            Err(Error::Denied) => {
                self.present = true;
                self.denied += 1;
            }
            Err(Error::Unsafe) => {
                self.present = true;
                self.refused += 1;
            }
            Err(Error::Io(code)) => {
                self.present = true;
                self.failed += 1;
                self.code = code;
            }
        }
    }
}

fn measure(env: &Env, category: &Category, cancel: &Cancel) -> Measure {
    let keep = env.keep(category);
    let mut m = Measure::default();
    for p in &category.places {
        if cancel.is_cancelled() {
            break;
        }
        m.record(walk(&p.base, &p.rel, p.rules, false, cancel, keep.as_ref(), &mut |_| {}));
    }
    m
}

fn places_text(category: &Category) -> Text {
    let mut shown: Vec<String> = category
        .places
        .iter()
        .map(|p| p.base.path.join(&p.rel))
        .filter(|p| p.is_dir())
        .map(|p| p.display().to_string())
        .collect();
    shown.truncate(12);
    Text::raw(shown.join("\n"))
}

fn item(env: &Env, category: &Category, cancel: &Cancel) -> Option<Item> {
    let mut item = Item {
        id: category.id.into(),
        group: category.group.clone(),
        title: category.title.clone(),
        subtitle: category.subtitle.clone(),
        selectable: true,
        preselect: category.preselect,
        actions: vec![Action::Clean],
        ..Item::default()
    };
    match category.kind {
        Kind::Components => {}
        Kind::RecycleBin => {
            let (size, count) = if env.live { win::recycle_bin()? } else { (0, 0) };
            item.size = Some(size);
            item.details.push((t!("Elemente", "Items"), Text::raw(count.to_string())));
        }
        _ => {
            let m = measure(env, category, cancel);
            if !m.present {
                return None;
            }
            let incomplete = m.denied > 0 || m.stats.skipped > 0;
            // An emptied Windows.old folder stays behind; nothing left to offer.
            if category.kind == Kind::WindowsOld && m.stats.files == 0 && !incomplete {
                return None;
            }
            item.size = (m.denied == 0 || m.stats.files > 0).then_some(m.stats.bytes);
            item.details.push((t!("Dateien", "Files"), Text::raw(m.stats.files.to_string())));
            item.details.push((t!("Ordner", "Folders"), places_text(category)));
            if m.refused > 0 {
                item.tag = Some((
                    Severity::Warn,
                    t!("Verknüpfung – wird ausgelassen", "Link – left out"),
                ));
                item.preselect = false;
            } else if incomplete {
                item.tag = Some((
                    Severity::Neutral,
                    t!("Größe nur teilweise messbar", "Size only partly known"),
                ));
            }
        }
    }
    if env.blocker(category).is_some() {
        item.tag = Some((Severity::Warn, t!("läuft – bitte schließen", "running – please close")));
        item.preselect = false;
    }
    Some(item)
}

fn scan_in(env: &Env, ctx: &Ctx) -> ScanResult {
    let all = env.categories();
    let total = all.len().max(1);
    let mut result = ScanResult::default();
    if env.foreign {
        result.notes.push((Severity::Warn, native::foreign_scan_text()));
    }
    for (i, category) in all.iter().enumerate() {
        if ctx.cancelled() {
            result.notes.push((
                Severity::Warn,
                t!("Prüfung abgebrochen; Liste unvollständig.", "Scan cancelled; list incomplete."),
            ));
            break;
        }
        ctx.progress(i as f32 / total as f32, category.title.clone());
        if category.withheld != Withheld::All {
            result.items.extend(item(env, category, &ctx.cancel));
        }
    }
    ctx.progress(1.0, t!("Fertig", "Done"));
    result
}

pub fn scan(ctx: &Ctx) -> ScanResult {
    scan_in(&Env::system(), ctx)
}

struct Done {
    status: Status,
    message: Text,
    bytes: u64,
}

impl Done {
    fn new(status: Status, message: Text) -> Self {
        Self { status, message, bytes: 0 }
    }
}

/// The share of the whole run that belongs to one category.
#[derive(Clone, Copy)]
struct Span {
    start: f32,
    len: f32,
}

impl Span {
    fn at(self, part: f32) -> f32 {
        self.start + self.len * part.clamp(0.0, 1.0)
    }
}

fn ratio(done: u64, planned: u64) -> f32 {
    if planned == 0 { 0.0 } else { (done as f64 / planned as f64).min(1.0) as f32 }
}

fn delete_folders(env: &Env, ctx: &Ctx, category: &Category, span: Span) -> Done {
    let planned_bytes = measure(env, category, &ctx.cancel).stats.bytes;
    let keep = env.keep(category);
    let mut m = Measure::default();
    let mut last = Instant::now();
    let mut blocked = None;
    for p in &category.places {
        if ctx.cancelled() {
            m.stats.cancelled = true;
            break;
        }
        // The app may have been started meanwhile.
        blocked = env.blocker(category);
        if blocked.is_some() {
            break;
        }
        let before = m.stats.bytes;
        let mut tick = |s: &Stats| {
            if last.elapsed() >= Duration::from_millis(250) {
                last = Instant::now();
                let (de, en) = sized(before + s.bytes);
                let title = &category.title;
                ctx.progress(
                    span.at(ratio(before + s.bytes, planned_bytes)),
                    Text::new(
                        format!("{}: {de} freigegeben", title.de),
                        format!("{}: {en} freed", title.en),
                    ),
                );
            }
        };
        m.record(walk(&p.base, &p.rel, p.rules, true, &ctx.cancel, keep.as_ref(), &mut tick));
        ctx.progress(span.at(ratio(m.stats.bytes, planned_bytes)), category.title.clone());
    }
    outcome(&m, blocked, category.withheld == Withheld::Some)
}

/// Judges what a deletion achieved. "Done" needs at least one deleted file.
fn outcome(m: &Measure, blocked: Option<&str>, withheld: bool) -> Done {
    let (files, skipped, kept) = (m.stats.files, m.stats.skipped, m.stats.kept);
    let (denied, refused, failed) = (m.denied, m.refused, m.failed);
    if let (0, Some(process), false) = (files, blocked, m.stats.cancelled) {
        return Done::new(Status::Skipped, t!("{process} läuft", "{process} is running"));
    }
    let (de, en) = sized(m.stats.bytes);
    let mut message = if files > 0 {
        t!("{files} Dateien gelöscht, {de} freigegeben", "{files} files deleted, {en} freed")
    } else {
        t!("Nichts gelöscht", "Nothing deleted")
    };
    let mut add = |on: bool, more: Text| {
        if on {
            message.de.push_str(&format!("; {}", more.de));
            message.en.push_str(&format!("; {}", more.en));
        }
    };
    add(skipped > 0, t!("{skipped} in Benutzung oder gesperrt", "{skipped} in use or locked"));
    add(kept > 0, t!("{kept} werden noch gebraucht und bleiben", "{kept} are still needed and stay"));
    add(denied > 0, t!("Zugriff auf {denied} Ordner verweigert", "access to {denied} folders denied"));
    add(
        refused > 0,
        t!("{refused} Ordner sind Verknüpfungen und bleiben unangetastet", "{refused} folders are links and are left alone"),
    );
    let code = m.code;
    add(failed > 0, t!("{failed} Ordner mit Fehler {code:#010x}", "{failed} folders with error {code:#010x}"));
    if let Some(process) = blocked {
        add(true, t!("Rest ausgelassen, {process} läuft", "rest left out, {process} is running"));
    }
    add(
        withheld,
        t!("Ordner des angemeldeten Benutzers ausgelassen (anderes Konto)", "folders of the signed-in user left out (other account)"),
    );
    let status = if m.stats.cancelled {
        Status::Cancelled
    } else if files > 0 {
        Status::Done
    } else if denied > 0 || failed > 0 {
        Status::Failed
    } else {
        Status::Skipped
    };
    Done { status, message, bytes: m.stats.bytes }
}

fn clean_update_cache(env: &Env, ctx: &Ctx, category: &Category, span: Span) -> Done {
    let mut services = win::StoppedServices::default();
    if env.live {
        let busy = (env.processes)().is_none_or(|p| {
            ["tiworker.exe", "trustedinstaller.exe", "wusa.exe"].iter().any(|n| p.contains(*n))
        });
        if busy {
            return Done::new(
                Status::Skipped,
                t!("Windows installiert gerade Updates", "Windows is installing updates"),
            );
        }
        if system::pending_reboot() {
            return Done::new(
                Status::Skipped,
                t!("Zuerst neu starten: Updates warten darauf", "Restart first: updates are waiting"),
            );
        }
        for name in ["wuauserv", "bits"] {
            if let Err(e) = services.stop(name) {
                return Done::new(
                    Status::Skipped,
                    t!("Dienst ließ sich nicht anhalten ({e})", "Service did not stop ({e})"),
                );
            }
        }
    }
    delete_folders(env, ctx, category, span)
}

/// Last percentage of a DISM progress bar such as `[=====     45.0%     ]`.
fn dism_percent(line: &str) -> Option<f32> {
    let end = line.rfind('%')?;
    let head = &line[..end];
    let start = head.rfind(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',')).map_or(0, |i| {
        i + head[i..].chars().next().map_or(1, char::len_utf8)
    });
    if !line.contains('[') {
        return None;
    }
    head[start..].replace(',', ".").parse::<f32>().ok().map(|v| v.clamp(0.0, 100.0))
}

fn clean_components(env: &Env, ctx: &Ctx, category: &Category, span: Span) -> Done {
    if !env.live {
        return Done::new(Status::Skipped, t!("nicht verfügbar", "not available"));
    }
    let windows = paths::windows_dir();
    let before = win::free_space(&windows);
    let step = category.title.clone();
    // DISM restarts its bar between phases; the overall one must not go back.
    let mut highest = 0.0f32;
    // Interrupting component servicing is unsafe: no cancel, generous timeout.
    let run = proc::run(
        &paths::tool("Dism.exe"),
        &["/Online", "/Cleanup-Image", "/StartComponentCleanup", "/NoRestart"],
        Duration::from_secs(6 * 3600),
        &Cancel::default(),
        |line| {
            if let Some(p) = dism_percent(line) {
                highest = highest.max(p);
                ctx.progress(span.at(highest / 100.0), step.clone());
            }
        },
    );
    let out = match run {
        Ok(out) => out,
        Err(e) => return Done::new(Status::Failed, Text::raw(e.to_string())),
    };
    let status = match out.code {
        0 if !out.timed_out => Status::Done,
        3010 => Status::DoneRebootRequired,
        code => {
            let line = out.last_line();
            return Done::new(Status::Failed, t!("DISM {code}: {line}", "DISM {code}: {line}"));
        }
    };
    let bytes = match (before, win::free_space(&windows)) {
        (Some(a), Some(b)) => b.saturating_sub(a),
        _ => 0,
    };
    let (de, en) = sized(bytes);
    Done { status, message: Text::new(format!("{de} freigegeben"), format!("{en} freed")), bytes }
}

fn clean_recycle_bin(env: &Env) -> Done {
    if !env.live {
        return Done::new(Status::Skipped, t!("nicht verfügbar", "not available"));
    }
    let Some((size, count)) = win::recycle_bin() else {
        return Done::new(
            Status::Failed,
            t!("Papierkorb nicht lesbar", "Recycle bin cannot be read"),
        );
    };
    // Emptying an empty bin is reported as an error by the shell.
    if count == 0 {
        return Done::new(Status::Done, t!("bereits leer", "already empty"));
    }
    match win::empty_recycle_bin() {
        Ok(()) => {
            let (de, en) = sized(size);
            Done {
                status: Status::Done,
                message: Text::new(format!("{de} freigegeben"), format!("{en} freed")),
                bytes: size,
            }
        }
        Err(e) => Done::new(Status::Failed, Text::raw(e)),
    }
}

fn planned(env: &Env, ctx: &Ctx, category: &Category) -> Done {
    if let Some(process) = env.blocker(category) {
        return Done::new(Status::Skipped, t!("{process} läuft", "{process} is running"));
    }
    let bytes = match category.kind {
        Kind::Components => None,
        Kind::RecycleBin => env.live.then(win::recycle_bin).flatten().map(|b| b.0),
        _ => Some(measure(env, category, &ctx.cancel).stats.bytes),
    };
    if ctx.cancelled() {
        return Done::new(Status::Cancelled, t!("abgebrochen", "cancelled"));
    }
    let message = match bytes {
        Some(b) => {
            let (de, en) = sized(b);
            Text::new(format!("würde {de} freigeben"), format!("would free {en}"))
        }
        None => t!("würde ausgeführt", "would run"),
    };
    Done::new(Status::Planned, message)
}

fn clean_one(env: &Env, ctx: &Ctx, category: &Category, span: Span) -> Done {
    if category.withheld == Withheld::All {
        return Done::new(Status::Skipped, native::foreign_text());
    }
    if ctx.dry_run {
        return planned(env, ctx, category);
    }
    if let Some(process) = env.blocker(category) {
        return Done::new(Status::Skipped, t!("{process} läuft", "{process} is running"));
    }
    match category.kind {
        Kind::Folders => delete_folders(env, ctx, category, span),
        Kind::UpdateCache => clean_update_cache(env, ctx, category, span),
        Kind::WindowsOld => {
            let privileges = if env.live { win::Privileges::backup_restore() } else { None };
            if env.live && privileges.is_none() {
                return Done::new(
                    Status::Failed,
                    t!("Administratorrechte fehlen", "Administrator rights missing"),
                );
            }
            delete_folders(env, ctx, category, span)
        }
        Kind::RecycleBin => clean_recycle_bin(env),
        Kind::Components => clean_components(env, ctx, category, span),
    }
}

fn clean_in(env: &Env, ctx: &Ctx, ids: &[String]) -> Report {
    let all = env.categories();
    let total = ids.len().max(1);
    let mut report = Report::default();
    for (i, id) in ids.iter().enumerate() {
        let Some(category) = all.iter().find(|c| c.id == id) else {
            report.push(Text::raw(id.clone()), Status::Skipped, t!("unbekannt", "unknown"));
            continue;
        };
        if ctx.cancelled() {
            report.push(category.title.clone(), Status::Cancelled, t!("abgebrochen", "cancelled"));
            continue;
        }
        let span = Span { start: i as f32 / total as f32, len: 1.0 / total as f32 };
        ctx.progress(span.start, category.title.clone());
        let done = clean_one(env, ctx, category, span);
        let level = match done.status {
            Status::Failed => Level::Error,
            Status::Skipped | Status::Cancelled => Level::Warn,
            _ => Level::Ok,
        };
        ctx.log(
            level,
            Text::new(
                format!("{}: {}", category.title.de, done.message.de),
                format!("{}: {}", category.title.en, done.message.en),
            ),
        );
        report.push(category.title.clone(), done.status, done.message);
        if let Some(last) = report.outcomes.last_mut() {
            last.bytes_freed = done.bytes;
        }
    }
    ctx.progress(1.0, t!("Fertig", "Done"));
    report
}

pub fn clean(ctx: &Ctx, ids: &[String]) -> Report {
    clean_in(&Env::system(), ctx, ids)
}

#[cfg(test)]
#[path = "cleanup/tests.rs"]
mod tests;
