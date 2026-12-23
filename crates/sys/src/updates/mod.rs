//! Update engine: collects candidates from all sources and installs a selection.
//!
//! Item ids are `source|id`. Nothing from an id is executed as is: every source is queried again
//! in [`apply`] and the id has to match a fresh result.
pub mod selfupdaters;
pub mod vendor;

mod choco;
mod defender;
mod http;
mod nvidia;
mod selfupdate;
mod store_office;
mod trust;
pub mod winget;
mod winsys;
mod wua;

use omni_core::job::Source;
use omni_core::settings::MachineSettings;
use omni_core::{Action, Ctx, Item, Level, Outcome, Report, ScanResult, Severity, Status, Text, t};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Priority {
    Critical,
    Important,
    Normal,
    Optional,
}

impl Priority {
    fn tag(self) -> (Severity, Text) {
        match self {
            Priority::Critical => (Severity::Critical, t!("Kritisch", "Critical")),
            Priority::Important => (Severity::Warn, t!("Wichtig", "Important")),
            Priority::Normal => (Severity::Neutral, t!("Normal", "Normal")),
            Priority::Optional => (Severity::Neutral, t!("Optional", "Optional")),
        }
    }
}

/// One update offered by a source implemented here.
#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub source: Source,
    pub id: String,
    pub title: Text,
    pub subtitle: Text,
    pub details: Vec<(Text, Text)>,
    pub from: String,
    pub to: String,
    pub priority: Priority,
    pub selectable: bool,
}

impl Candidate {
    pub fn new(source: Source, id: impl Into<String>, title: Text, priority: Priority) -> Self {
        Self {
            source,
            id: id.into(),
            title,
            subtitle: Text::default(),
            details: Vec::new(),
            from: String::new(),
            to: String::new(),
            priority,
            selectable: true,
        }
    }
}

const SOURCES: [(Source, &str); 10] = [
    (Source::Winget, "winget"),
    (Source::Chocolatey, "choco"),
    (Source::WindowsUpdate, "wu"),
    (Source::Store, "store"),
    (Source::Office, "office"),
    (Source::Defender, "defender"),
    (Source::Nvidia, "nvidia"),
    (Source::Vendor, "vendor"),
    (Source::SelfUpdater, "selfupdater"),
    (Source::OmniTune, "omnitune"),
];

fn key_of(source: Source) -> &'static str {
    SOURCES.iter().find(|(s, _)| *s == source).map_or("", |(_, k)| k)
}

/// Splits at the first `|` only: vendor ids may contain more of them.
fn parse_item_id(item: &str) -> Option<(Source, &str)> {
    if !omni_core::util::valid_item_id(item) {
        return None;
    }
    let (source, id) = item.split_once('|')?;
    let source = SOURCES.iter().find(|(_, k)| *k == source)?.0;
    (!id.is_empty()).then_some((source, id))
}

fn group_of(source: Source) -> Text {
    match source {
        Source::Winget => t!("Programme (winget)", "Programs (winget)"),
        Source::Chocolatey => t!("Programme (Chocolatey)", "Programs (Chocolatey)"),
        Source::WindowsUpdate => t!("Windows Update", "Windows Update"),
        Source::Store => t!("Microsoft Store", "Microsoft Store"),
        Source::Office => t!("Microsoft 365 / Office", "Microsoft 365 / Office"),
        Source::Defender => t!("Microsoft Defender", "Microsoft Defender"),
        Source::Nvidia => t!("Grafiktreiber", "Graphics driver"),
        Source::Vendor => t!("Gerätehersteller", "Device manufacturer"),
        Source::SelfUpdater => t!("Programme mit eigenem Updater", "Apps with their own updater"),
        Source::OmniTune => t!("OmniTune", "OmniTune"),
    }
}

/// True when the leading number of the version grows ("32.0.4" to "33.0.0").
pub(crate) fn major_jump(from: &str, to: &str) -> bool {
    fn lead(s: &str) -> Option<u64> {
        let digits: String = s.trim_start().chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    }
    matches!((lead(from), lead(to)), (Some(a), Some(b)) if b > a)
}

/// Exclusion and preselection rules shared by all sources.
fn finish_item(mut item: Item, excluded: bool) -> Item {
    if excluded {
        item.preselect = false;
        item.selectable = false;
        item.actions = vec![Action::Include];
        item.details.push((t!("Ausgeschlossen", "Excluded"), t!("Ja", "Yes")));
    } else {
        item.actions = if item.selectable {
            vec![Action::Update, Action::Exclude]
        } else {
            vec![Action::Exclude]
        };
    }
    item.preselect &= item.selectable;
    item
}

fn to_item(c: Candidate, settings: &MachineSettings) -> Item {
    let id = format!("{}|{}", key_of(c.source), c.id);
    let major = major_jump(&c.from, &c.to);
    let mut details = c.details;
    if major {
        details.push((
            t!("Hinweis", "Note"),
            t!("Versionssprung auf eine neue Hauptversion", "Jump to a new major version"),
        ));
    }
    let excluded = settings.excluded.contains(&id);
    finish_item(
        Item {
            id,
            group: group_of(c.source),
            title: c.title,
            subtitle: c.subtitle,
            details,
            tag: Some(c.priority.tag()),
            from: c.from,
            to: c.to,
            selectable: c.selectable,
            preselect: !major && c.priority != Priority::Optional,
            ..Item::default()
        },
        excluded,
    )
}

/// Items of the modules owned by others: prefix the id and apply the shared rules.
fn foreign_item(source: Source, mut item: Item, settings: &MachineSettings) -> Item {
    item.id = format!("{}|{}", key_of(source), item.id);
    if item.group.is_empty() {
        item.group = group_of(source);
    }
    let excluded = settings.excluded.contains(&item.id);
    item.preselect &= !major_jump(&item.from, &item.to);
    finish_item(item, excluded)
}

/// Chrome and Edge are already covered by winget when it lists an update for them.
fn duplicate_of_winget(selfupdater_id: &str, winget_ids: &[&str]) -> bool {
    let has = |id: &str| winget_ids.iter().any(|w| w.eq_ignore_ascii_case(id));
    match selfupdater_id {
        "chrome" => has("Google.Chrome"),
        "edge" => has("Microsoft.Edge"),
        _ => false,
    }
}

type Scanned = Result<Vec<Candidate>, Text>;

pub fn scan(ctx: &Ctx, settings: &MachineSettings) -> ScanResult {
    scan_with(ctx, settings, &|_| {})
}

/// Windows Update alone can take far longer than all other sources together, so `early` gets
/// what the others found while it is still searching.
pub fn scan_with(ctx: &Ctx, settings: &MachineSettings, early: &dyn Fn(ScanResult)) -> ScanResult {
    let on = |s: Source| !settings.disabled_sources.contains(&s);
    ctx.progress(None, t!("Suche nach Updates …", "Checking for updates …"));

    let result = std::thread::scope(|scope| {
        let mut jobs: Vec<(Source, std::thread::ScopedJoinHandle<'_, Scanned>)> = Vec::new();
        let mut spawn = |source: Source, f: fn(&Ctx, &MachineSettings) -> Scanned| {
            if on(source) {
                jobs.push((source, scope.spawn(move || f(ctx, settings))));
            }
        };
        spawn(Source::Winget, winget::scan);
        spawn(Source::Chocolatey, choco::scan);
        spawn(Source::Store, store_office::scan_store);
        spawn(Source::Office, store_office::scan_office);
        spawn(Source::Defender, defender::scan);
        spawn(Source::Nvidia, nvidia::scan);
        spawn(Source::OmniTune, selfupdate::scan);
        // Last: the one everything else should not wait for.
        spawn(Source::WindowsUpdate, wua::scan);
        let vendor = on(Source::Vendor).then(|| scope.spawn(|| vendor::scan(ctx, settings)));
        let selfup =
            on(Source::SelfUpdater).then(|| scope.spawn(|| selfupdaters::scan(ctx, settings)));

        let mut found: Vec<(Source, Scanned)> = Vec::new();
        let total = jobs.len().max(1);
        let mut vendor = vendor;
        let mut selfup = selfup;
        let mut others: Option<(Found, Found)> = None;
        let mut collect_others = || {
            (
                vendor.take().and_then(|h| h.join().ok()).unwrap_or_default(),
                selfup.take().and_then(|h| h.join().ok()).unwrap_or_default(),
            )
        };
        for (i, (source, handle)) in jobs.into_iter().enumerate() {
            let group = group_of(source);
            let step = Text::new(
                format!("Prüfe {}", group.de),
                format!("Checking {}", group.en),
            );
            ctx.progress(i as f32 / total as f32, step);
            if source == Source::WindowsUpdate && !handle.is_finished() {
                let (vendor, selfup) = others.get_or_insert_with(&mut collect_others).clone();
                let mut first = assemble(found.clone(), vendor, selfup, settings);
                first.notes.push((
                    Severity::Neutral,
                    t!("Windows Update wird noch geprüft …", "Still checking Windows Update …"),
                ));
                early(first);
            }
            let scanned = handle.join().unwrap_or_else(|_| {
                Err(t!("Prüfung abgebrochen (interner Fehler)", "Check aborted (internal error)"))
            });
            found.push((source, scanned));
        }
        let (vendor, selfup) = others.unwrap_or_else(&mut collect_others);
        assemble(found, vendor, selfup, settings)
    });
    for (severity, note) in &result.notes {
        if *severity == Severity::Warn {
            ctx.log(Level::Warn, note.clone());
        }
    }
    ctx.progress(1.0, t!("Prüfung abgeschlossen", "Check finished"));
    result
}

type Notes = Vec<(Severity, Text)>;
/// Items and notes of a source that answers with ready made rows.
type Found = (Vec<Item>, Notes);

/// Builds the list from what the sources answered.
fn assemble(
    found: Vec<(Source, Scanned)>,
    (vendor_items, vendor_notes): (Vec<Item>, Notes),
    (self_items, self_notes): (Vec<Item>, Notes),
    settings: &MachineSettings,
) -> ScanResult {
    let mut result = ScanResult::default();
    let mut candidates = Vec::new();
    for (source, scanned) in found {
        match scanned {
            Ok(mut list) => candidates.append(&mut list),
            Err(e) => {
                let group = group_of(source);
                let note = Text::new(
                    format!("{}: {}", group.de, e.de),
                    format!("{}: {}", group.en, e.en),
                );
                result.notes.push((Severity::Warn, note));
            }
        }
    }
    let winget_ids: Vec<&str> = candidates
        .iter()
        .filter(|c| c.source == Source::Winget)
        .map(|c| c.id.as_str())
        .collect();
    let mut foreign: Vec<Item> = vendor_items
        .into_iter()
        .map(|i| foreign_item(Source::Vendor, i, settings))
        .collect();
    foreign.extend(
        self_items
            .into_iter()
            .filter(|i| !duplicate_of_winget(&i.id, &winget_ids))
            .map(|i| foreign_item(Source::SelfUpdater, i, settings)),
    );
    result.notes.extend(vendor_notes);
    result.notes.extend(self_notes);
    result.items = candidates.into_iter().map(|c| to_item(c, settings)).collect();
    result.items.append(&mut foreign);
    result
}

/// Progress over the whole selection.
pub(crate) struct Run<'a> {
    pub ctx: &'a Ctx,
    pub settings: &'a MachineSettings,
    pub report: Report,
    total: usize,
    started: usize,
}

impl Run<'_> {
    /// Announces the next item; false (and a `Cancelled` outcome) once the user cancelled.
    pub fn begin(&mut self, title: &Text) -> bool {
        if self.ctx.cancelled() {
            self.report.push(title.clone(), Status::Cancelled, t!("abgebrochen", "cancelled"));
            return false;
        }
        let fraction = self.started as f32 / self.total.max(1) as f32;
        self.started += 1;
        self.ctx.progress(fraction.min(1.0), title.clone());
        true
    }

    pub fn finish(&mut self, title: Text, status: Status, message: Text) {
        let level = match status {
            Status::Done | Status::DoneRebootRequired => Level::Ok,
            Status::Failed => Level::Error,
            _ => Level::Warn,
        };
        let line = |t: &str, m: &str| {
            if m.is_empty() { t.to_string() } else { format!("{t}: {m}") }
        };
        self.ctx.log(
            level,
            Text::new(line(&title.de, &message.de), line(&title.en, &message.en)),
        );
        self.report.outcomes.push(Outcome::new(title, status, message));
    }

    pub fn add(&mut self, outcome: Outcome) {
        self.finish(outcome.title, outcome.status, outcome.message);
    }

    /// The id is not offered by the fresh query (which a cancel may have cut short).
    pub fn gone(&mut self, id: &str) {
        self.fail_all(
            &[id.to_string()],
            Status::Skipped,
            t!("nicht mehr verfügbar", "no longer available"),
        );
    }

    /// Ends items that were never started; after a cancel they count as cancelled.
    pub fn fail_all(&mut self, ids: &[String], status: Status, message: Text) {
        let (status, message) = if self.ctx.cancelled() {
            (Status::Cancelled, t!("abgebrochen", "cancelled"))
        } else {
            (status, message)
        };
        for id in ids {
            self.finish(Text::raw(id.as_str()), status, message.clone());
        }
    }
}

struct Selection {
    groups: Vec<(Source, Vec<String>)>,
    rejected: Vec<(Text, Status, Text)>,
}

/// Sorts the ids into groups in installation order; drops duplicates, excluded and invalid ones.
fn select(ids: &[String], settings: &MachineSettings) -> Selection {
    // Package managers first, Windows Update and drivers late, the app itself last.
    const ORDER: [Source; 10] = [
        Source::Winget,
        Source::Chocolatey,
        Source::Defender,
        Source::Store,
        Source::Office,
        Source::Vendor,
        Source::SelfUpdater,
        Source::WindowsUpdate,
        Source::Nvidia,
        Source::OmniTune,
    ];
    let mut groups: Vec<(Source, Vec<String>)> =
        ORDER.iter().map(|s| (*s, Vec::new())).collect();
    let mut rejected = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for item in ids {
        if !seen.insert(item.as_str()) {
            continue;
        }
        let Some((source, id)) = parse_item_id(item) else {
            let shown: String = item.chars().filter(|c| !c.is_control()).take(80).collect();
            rejected.push((
                Text::raw(shown),
                Status::Failed,
                t!("ungültige Kennung", "invalid id"),
            ));
            continue;
        };
        if settings.excluded.contains(item) {
            rejected.push((Text::raw(id), Status::Skipped, t!("ausgeschlossen", "excluded")));
        } else if settings.disabled_sources.contains(&source) {
            rejected.push((
                Text::raw(id),
                Status::Skipped,
                t!("Quelle ist abgeschaltet", "source is switched off"),
            ));
        } else if let Some((_, list)) = groups.iter_mut().find(|(s, _)| *s == source) {
            list.push(id.to_string());
        }
    }
    groups.retain(|(_, list)| !list.is_empty());
    Selection { groups, rejected }
}

pub fn apply(ctx: &Ctx, ids: &[String], settings: &MachineSettings) -> Report {
    let selection = select(ids, settings);
    let total = selection.groups.iter().map(|(_, l)| l.len()).sum();
    let mut run = Run { ctx, settings, report: Report::default(), total, started: 0 };
    for (title, status, message) in selection.rejected {
        run.finish(title, status, message);
    }
    if selection.groups.is_empty() {
        return run.report;
    }
    let all = |run: &mut Run<'_>, status: Status, message: Text| {
        for (source, list) in &selection.groups {
            for id in list {
                let title = Text::raw(format!("{}|{id}", key_of(*source)));
                run.finish(title, status, message.clone());
            }
        }
    };
    if ctx.cancelled() {
        all(&mut run, Status::Cancelled, t!("abgebrochen", "cancelled"));
        return run.report;
    }
    if ctx.dry_run {
        all(&mut run, Status::Planned, t!("würde installiert", "would be installed"));
        return run.report;
    }
    if let Some(problem) = winsys::preflight(ctx, settings) {
        all(&mut run, Status::Skipped, problem);
        return run.report;
    }
    if settings.restore_point {
        ctx.progress(None, t!("Wiederherstellungspunkt wird erstellt", "Creating restore point"));
        let outcome = winsys::restore_point();
        run.add(outcome);
    }
    if !settings.disabled_sources.contains(&Source::WindowsUpdate) {
        wua::register_microsoft_update(ctx);
    }
    for (source, list) in &selection.groups {
        if ctx.cancelled() {
            run.fail_all(list, Status::Cancelled, t!("abgebrochen", "cancelled"));
            continue;
        }
        match source {
            Source::Winget => winget::apply(&mut run, list),
            Source::Chocolatey => choco::apply(&mut run, list),
            Source::WindowsUpdate => wua::apply(&mut run, list),
            Source::Store => store_office::apply_store(&mut run, list),
            Source::Office => store_office::apply_office(&mut run, list),
            Source::Defender => defender::apply(&mut run, list),
            Source::Nvidia => nvidia::apply(&mut run, list),
            Source::OmniTune => selfupdate::apply(&mut run, list),
            Source::Vendor | Source::SelfUpdater => {
                for id in list {
                    if !run.begin(&Text::raw(id.as_str())) {
                        continue;
                    }
                    let outcome = if *source == Source::Vendor {
                        vendor::apply(ctx, id, settings)
                    } else {
                        selfupdaters::apply(ctx, id, settings)
                    };
                    run.add(outcome);
                }
            }
        }
    }
    ctx.progress(1.0, t!("Fertig", "Done"));
    run.report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dry() -> Ctx {
        Ctx::new(|_| {}, omni_core::Cancel::default(), true)
    }

    #[test]
    fn ids_split_at_first_pipe_only() {
        assert_eq!(parse_item_id("vendor|asus|driverhub"), Some((Source::Vendor, "asus|driverhub")));
        assert_eq!(parse_item_id("winget|Git.Git"), Some((Source::Winget, "Git.Git")));
        for bad in ["", "winget", "winget|", "nope|x", "winget|a\"b", "winget|a\nb"] {
            assert_eq!(parse_item_id(bad), None, "{bad}");
        }
    }

    #[test]
    fn major_jumps() {
        assert!(major_jump("32.0.4", "33.0.0"));
        assert!(!major_jump("8.0.23", "8.0.32"));
        assert!(!major_jump("Unknown", "1.0"));
        assert!(!major_jump("< 3.14.7", "4.0"));
    }

    #[test]
    fn preselect_rules() {
        let mut settings = MachineSettings::default();
        let candidate = |from: &str, to: &str, priority| {
            let mut c =
                Candidate::new(Source::Winget, "A.B", Text::raw("A"), priority);
            c.from = from.into();
            c.to = to.into();
            c
        };
        let normal = to_item(candidate("1.0", "1.1", Priority::Normal), &settings);
        assert!(normal.preselect && normal.selectable);
        assert_eq!(normal.actions, [Action::Update, Action::Exclude]);
        assert!(!to_item(candidate("1.0", "2.0", Priority::Critical), &settings).preselect);
        assert!(!to_item(candidate("1.0", "1.1", Priority::Optional), &settings).preselect);
        settings.excluded.push("winget|A.B".into());
        let excluded = to_item(candidate("1.0", "1.1", Priority::Normal), &settings);
        assert!(!excluded.preselect && !excluded.selectable);
        assert_eq!(excluded.actions, [Action::Include]);
    }

    #[test]
    fn chrome_and_edge_are_not_listed_twice() {
        assert!(duplicate_of_winget("chrome", &["Google.Chrome"]));
        assert!(!duplicate_of_winget("edge", &["Google.Chrome"]));
        assert!(!duplicate_of_winget("discord", &["Discord.Discord"]));
    }

    #[test]
    fn selection_order_and_rejects() {
        let settings = MachineSettings {
            excluded: vec!["winget|No.Thanks".into()],
            ..Default::default()
        };
        let ids: Vec<String> = [
            "omnitune|self",
            "wu|abc",
            "winget|Git.Git",
            "winget|Git.Git",
            "winget|No.Thanks",
            "garbage",
        ]
        .map(String::from)
        .to_vec();
        let s = select(&ids, &settings);
        let order: Vec<Source> = s.groups.iter().map(|g| g.0).collect();
        assert_eq!(order, [Source::Winget, Source::WindowsUpdate, Source::OmniTune]);
        assert_eq!(s.groups[0].1, ["Git.Git"]);
        assert_eq!(s.rejected.len(), 2);
    }

    /// Read only queries of the real sources: `cargo test updates -- --ignored --nocapture`.
    #[test]
    #[ignore = "asks winget, Windows Update, NVIDIA and GitHub"]
    fn live_scan() {
        let result = scan(&Ctx::silent(), &MachineSettings::default());
        for item in &result.items {
            let tag = item.tag.as_ref().map_or("", |t| t.1.de.as_str());
            println!(
                "{} | {} | {} -> {} | {tag} preselect={}",
                item.id, item.title.de, item.from, item.to, item.preselect
            );
        }
        for note in &result.notes {
            println!("NOTE {}", note.1.de);
        }
    }

    #[test]
    fn missing_items_count_as_cancelled_after_a_cancel() {
        let (ctx, settings) = (Ctx::silent(), MachineSettings::default());
        let mut run = Run { ctx: &ctx, settings: &settings, report: Report::default(), total: 2, started: 0 };
        run.gone("a");
        ctx.cancel.cancel();
        run.gone("b");
        run.fail_all(&["c".to_string()], Status::Failed, Text::raw("x"));
        let status: Vec<Status> = run.report.outcomes.iter().map(|o| o.status).collect();
        assert_eq!(status, [Status::Skipped, Status::Cancelled, Status::Cancelled]);
    }

    #[test]
    fn dry_run_and_cancel_change_nothing() {
        let settings = MachineSettings::default();
        let ids = vec!["winget|Git.Git".to_string(), "defender|signatures".to_string()];
        let planned = apply(&dry(), &ids, &settings);
        assert_eq!(planned.outcomes.len(), 2);
        assert!(planned.outcomes.iter().all(|o| o.status == Status::Planned));
        let ctx = Ctx::silent();
        ctx.cancel.cancel();
        let cancelled = apply(&ctx, &ids, &settings);
        assert!(cancelled.outcomes.iter().all(|o| o.status == Status::Cancelled));
    }
}
