//! Autostart entries, with the enabled state exactly as Task Manager shows it (StartupApproved).
//! Entries are never deleted by disabling; removing keeps a backup.
mod rules;
mod sign;
mod tasks;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use omni_core::{Action, Ctx, Item, Level, Report, ScanResult, Severity, Status, Text, t};
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE, Type};

use self::rules::{Guard, Risk};
use crate::optimize::native;
use crate::paths;
use crate::programs::common::{self, lower, under};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    User,
    Machine,
}

/// A Run key or startup folder.
struct Source {
    tag: &'static str,
    label: fn() -> Text,
    scope: Scope,
    place: Place,
    /// Subkey below `StartupApproved`; `None` for RunOnce, which has no state.
    approved: Option<&'static str>,
}

enum Place {
    Key { root: &'static Key, native: &'static str, path: String },
    Folder(PathBuf),
}

/// Everything that is read and written; tests point it at throwaway places.
struct Places {
    sources: Vec<Source>,
    approved_user: (&'static Key, &'static str, String),
    approved_machine: (&'static Key, &'static str, String),
    tasks: bool,
}

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_ONCE: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
const RUN32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
const RUN_ONCE32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\RunOnce";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";
/// Id prefixes that live in the current user's profile.
const USER_TAGS: [&str; 3] = ["HKCU-Run", "HKCU-RunOnce", "UserStartup"];

impl Places {
    fn system() -> Self {
        let key = |tag, label, scope, root, native, path: &str, approved| Source {
            tag,
            label,
            scope,
            approved,
            place: Place::Key { root, native, path: path.into() },
        };
        let folder = |tag, label, scope, path| Source {
            tag,
            label,
            scope,
            place: Place::Folder(path),
            approved: Some("StartupFolder"),
        };
        use Scope::{Machine, User};
        Self {
            sources: vec![
                key(
                    "HKCU-Run",
                    || t!("Registrierung (nur du)", "Registry (just you)"),
                    User,
                    CURRENT_USER,
                    "HKCU",
                    RUN,
                    Some("Run"),
                ),
                key(
                    "HKLM-Run",
                    || t!("Registrierung (alle Benutzer)", "Registry (all users)"),
                    Machine,
                    LOCAL_MACHINE,
                    "HKLM",
                    RUN,
                    Some("Run"),
                ),
                key(
                    "HKLM-Run32",
                    || t!("Registrierung (alle Benutzer, 32 Bit)", "Registry (all users, 32 bit)"),
                    Machine,
                    LOCAL_MACHINE,
                    "HKLM",
                    RUN32,
                    Some("Run32"),
                ),
                folder(
                    "UserStartup",
                    || t!("Autostart-Ordner (nur du)", "Startup folder (just you)"),
                    User,
                    paths::user_startup(),
                ),
                folder(
                    "CommonStartup",
                    || t!("Autostart-Ordner (alle Benutzer)", "Startup folder (all users)"),
                    Machine,
                    paths::common_startup(),
                ),
                key(
                    "HKCU-RunOnce",
                    || t!("Einmalig beim nächsten Start (nur du)", "Once at next start (just you)"),
                    User,
                    CURRENT_USER,
                    "HKCU",
                    RUN_ONCE,
                    None,
                ),
                key(
                    "HKLM-RunOnce",
                    || t!("Einmalig beim nächsten Start (alle)", "Once at next start (all users)"),
                    Machine,
                    LOCAL_MACHINE,
                    "HKLM",
                    RUN_ONCE,
                    None,
                ),
                key(
                    "HKLM-RunOnce32",
                    || {
                        t!(
                            "Einmalig beim nächsten Start (alle, 32 Bit)",
                            "Once at next start (all users, 32 bit)"
                        )
                    },
                    Machine,
                    LOCAL_MACHINE,
                    "HKLM",
                    RUN_ONCE32,
                    None,
                ),
            ],
            approved_user: (CURRENT_USER, "HKCU", APPROVED.into()),
            approved_machine: (LOCAL_MACHINE, "HKLM", APPROVED.into()),
            tasks: true,
        }
    }

    /// Key that holds the enabled state of `source`: root, native hive name and path.
    fn approved(&self, source: &Source) -> Option<(&'static Key, &'static str, String)> {
        let (root, native, base) = match source.scope {
            Scope::User => &self.approved_user,
            Scope::Machine => &self.approved_machine,
        };
        source.approved.map(|leaf| (*root, *native, format!(r"{base}\{leaf}")))
    }
}

enum Kind {
    Value(usize),
    File(usize, PathBuf),
    Task(String),
}

struct Entry {
    id: String,
    kind: Kind,
    name: String,
    /// Value or file name, which is also the StartupApproved value name.
    value: String,
    command: String,
    image: String,
    publisher: String,
    signed_by: Option<String>,
    exists: bool,
    scope: Scope,
    /// `None` for entries without a state (RunOnce).
    enabled: Option<bool>,
    guard: Option<Guard>,
}

fn windows_file(path: &str) -> bool {
    common::normalize(path).is_some_and(|p| {
        under(&p, &paths::windows_dir(), true)
            && sign::signer(&p).is_some_and(|(cn, o)| rules::microsoft_signer(&cn, &o))
    })
}

#[allow(clippy::too_many_arguments)]
fn entry(
    id: String,
    kind: Kind,
    name: String,
    value: String,
    command: String,
    image: String,
    scope: Scope,
    enabled: Option<bool>,
    privileged: bool,
) -> Entry {
    let hosted = rules::host_target(&image, &command);
    let judged = common::normalize(hosted.as_deref().unwrap_or(&image));
    let publisher = judged.as_deref().map(sign::publisher).unwrap_or_default();
    let signed_by = judged.as_deref().and_then(sign::signer).map(|s| s.0);
    // Without a path (COM handler, program found through PATH) nothing can be called missing.
    // A registry value or file without any command starts nothing.
    let empty = command.trim().is_empty() && !matches!(kind, Kind::Task(_));
    let exists = !empty
        && (!image.contains(['\\', '/']) || common::normalize(&image).is_some_and(|p| p.exists()));
    let guard = rules::protection(&name, &publisher, &image, &command, privileged, &windows_file);
    Entry {
        id,
        kind,
        name,
        value,
        command,
        image,
        publisher,
        signed_by,
        exists,
        scope,
        enabled,
        guard,
    }
}

/// Program of a Run command. Bare names are looked up in System32 only.
fn image_of(command: &str) -> String {
    let (exe, _) = common::split_command(command);
    system_program(exe)
}

/// A bare program name that exists in System32 gets its full path.
fn system_program(exe: String) -> String {
    if !exe.is_empty() && !exe.contains(['\\', '/']) {
        let name = if exe.contains('.') { exe.clone() } else { format!("{exe}.exe") };
        let found = paths::system32().join(name);
        if found.is_file() {
            return found.display().to_string();
        }
    }
    exe
}

fn enabled_state(places: &Places, source: &Source, value: &str) -> Option<bool> {
    let (root, _, path) = places.approved(source)?;
    let stored = root.open(path).ok().and_then(|k| k.get_value(value).ok());
    Some(rules::approved_enabled(stored.as_deref()))
}

fn read_source(places: &Places, index: usize, source: &Source, out: &mut Vec<Entry>) {
    match &source.place {
        Place::Key { root, path, .. } => {
            let Ok(key) = root.open(path) else { return };
            let Ok(values) = key.values() else { return };
            for (value, data) in values {
                if value.is_empty() || !matches!(data.ty(), Type::String | Type::ExpandString) {
                    continue;
                }
                let command = String::try_from(data).unwrap_or_default();
                let image = image_of(&command);
                let state = enabled_state(places, source, &value);
                out.push(entry(
                    common::item_id(source.tag, &value),
                    Kind::Value(index),
                    value.clone(),
                    value,
                    command,
                    image,
                    source.scope,
                    state,
                    false,
                ));
            }
        }
        Place::Folder(folder) => {
            for file in fs::read_dir(folder).into_iter().flatten().flatten() {
                let path = file.path();
                let value = file.file_name().to_string_lossy().into_owned();
                if !path.is_file() || value.eq_ignore_ascii_case("desktop.ini") {
                    continue;
                }
                let mut command = path.display().to_string();
                let mut image = command.clone();
                if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
                    && let Some((target, args)) = common::shortcut_target(&path)
                {
                    command = format!("\"{target}\" {args}").trim().to_string();
                    image = target;
                }
                let name = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| value.clone());
                let state = enabled_state(places, source, &value);
                out.push(entry(
                    common::item_id(source.tag, &value),
                    Kind::File(index, path),
                    name,
                    value,
                    command,
                    image,
                    source.scope,
                    state,
                    false,
                ));
            }
        }
    }
}

/// All entries plus whether the task list could be read.
fn entries(places: &Places) -> (Vec<Entry>, bool) {
    let mut out = Vec::new();
    for (index, source) in places.sources.iter().enumerate() {
        read_source(places, index, source, &mut out);
    }
    let mut complete = true;
    if places.tasks {
        match tasks::logon_tasks() {
            Ok(list) => {
                for task in list {
                    let scope = if task.privileged { Scope::Machine } else { Scope::User };
                    out.push(entry(
                        common::item_id("Task", &task.path),
                        Kind::Task(task.path.clone()),
                        task.name,
                        String::new(),
                        task.command,
                        system_program(task.image),
                        scope,
                        Some(task.enabled),
                        task.privileged,
                    ));
                }
            }
            Err(_) => complete = false,
        }
    }
    (out, complete)
}

/// Command lines of everything that starts by itself: Run keys, startup folders and scheduled
/// tasks. `Err` when the tasks cannot be read.
pub(crate) fn commands() -> windows::core::Result<Vec<String>> {
    let mut out = tasks::all_commands()?;
    for source in &Places::system().sources {
        match &source.place {
            Place::Key { root, path, .. } => {
                let values = root.open(path).and_then(|k| k.values().map(|v| v.collect::<Vec<_>>()));
                out.extend(
                    values.unwrap_or_default().into_iter().filter_map(|(_, v)| String::try_from(v).ok()),
                );
            }
            Place::Folder(folder) => {
                for file in fs::read_dir(folder).into_iter().flatten().flatten() {
                    if let Some((target, args)) = common::shortcut_target(&file.path()) {
                        out.push(format!("\"{target}\" {args}"));
                    }
                }
            }
        }
    }
    Ok(out)
}

fn impact(image: &str) -> Text {
    let size = common::normalize(image)
        .and_then(|p| fs::metadata(p).ok())
        .filter(|m| m.is_file())
        .map(|m| m.len());
    match size {
        Some(s) if s < 3 << 20 => t!("Niedrig", "Low"),
        Some(s) if s < 40 << 20 => t!("Mittel", "Medium"),
        Some(_) => t!("Hoch", "High"),
        None => t!("Unbekannt", "Unknown"),
    }
}

impl Entry {
    fn actions(&self) -> Vec<Action> {
        let task = matches!(self.kind, Kind::Task(_));
        match (self.guard, self.enabled) {
            (Some(Guard::SystemTask), _) => Vec::new(),
            // Turning a protected entry back on is always fine.
            (Some(_), Some(false)) => vec![Action::Enable],
            (Some(_), _) => Vec::new(),
            (None, Some(true)) => vec![Action::Disable, Action::Remove],
            (None, Some(false)) => vec![Action::Enable, Action::Remove],
            (None, None) if !task => vec![Action::Remove],
            (None, None) => Vec::new(),
        }
    }

    fn item(&self, places: &Places) -> Item {
        let group = match &self.kind {
            Kind::Value(i) | Kind::File(i, _) => {
                places.sources.get(*i).map(|s| (s.label)()).unwrap_or_default()
            }
            Kind::Task(_) => t!("Geplante Aufgaben bei der Anmeldung", "Scheduled tasks at logon"),
        };
        let hosted = rules::host_target(&self.image, &self.command).is_some();
        let (risk, why) = rules::risk(
            self.guard.is_some(),
            matches!(self.kind, Kind::Task(_)),
            self.scope == Scope::Machine,
            self.exists,
            &self.publisher,
            hosted,
        );
        let mut details = vec![(t!("Befehl", "Command"), Text::raw(self.command.clone()))];
        if !self.publisher.is_empty() {
            details.push((t!("Hersteller", "Publisher"), Text::raw(self.publisher.clone())));
        }
        let signature = match &self.signed_by {
            Some(cn) => t!("Gültig, signiert von {cn}", "Valid, signed by {cn}"),
            None => t!("Keine gültige Signatur", "No valid signature"),
        };
        details.push((t!("Signatur", "Signature"), signature));
        details.push((t!("Auswirkung (geschätzt)", "Impact (estimated)"), impact(&self.image)));
        details.push((t!("Risiko beim Abschalten", "Risk of turning off"), why));
        if let Some(guard) = self.guard {
            details.push((t!("Geschützt", "Protected"), guard.text()));
        }
        let tag = if self.guard.is_some() {
            (Severity::Neutral, t!("geschützt", "protected"))
        } else if !self.exists {
            (Severity::Warn, t!("Datei fehlt", "file missing"))
        } else {
            match risk {
                Risk::Low => (Severity::Good, t!("geringes Risiko", "low risk")),
                Risk::Medium => (Severity::Warn, t!("mittleres Risiko", "medium risk")),
                Risk::High => (Severity::Critical, t!("hohes Risiko", "high risk")),
            }
        };
        Item {
            id: self.id.clone(),
            group,
            title: Text::raw(self.name.clone()),
            subtitle: if self.command.trim().is_empty() {
                t!("Kein Befehl hinterlegt", "No command stored")
            } else {
                Text::raw(self.command.clone())
            },
            details,
            tag: Some(tag),
            on: self.enabled,
            actions: self.actions(),
            ..Item::default()
        }
    }
}

pub fn scan(ctx: &Ctx) -> ScanResult {
    ctx.progress(None, t!("Autostart wird gelesen", "Reading startup entries"));
    let places = Places::system();
    let (mut list, complete) = entries(&places);
    let foreign = native::foreign_account();
    if foreign {
        list.retain(|e| needs_admin(&e.id));
    }
    let mut result = ScanResult {
        items: list.iter().map(|e| e.item(&places)).collect(),
        ..ScanResult::default()
    };
    if foreign {
        result.notes.push((Severity::Warn, native::foreign_scan_text()));
    }
    if !complete {
        result.notes.push((
            Severity::Warn,
            t!("Geplante Aufgaben nicht lesbar", "Cannot read scheduled tasks"),
        ));
    } else if !common::is_elevated() {
        result.notes.push((
            Severity::Neutral,
            t!(
                "Ohne Administratorrechte sind nicht alle Aufgaben sichtbar.",
                "Without administrator rights not all tasks are visible."
            ),
        ));
    }
    result
}

/// False only for entries of the current user that need no extra rights.
pub fn needs_admin(id: &str) -> bool {
    !id.split_once('|').is_some_and(|(tag, _)| USER_TAGS.contains(&tag))
}

fn filetime_now() -> u64 {
    let unix = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() / 100);
    u64::try_from(unix).unwrap_or(0) + 116_444_736_000_000_000
}

fn one(title: Text, status: Status, message: Text) -> Report {
    let mut r = Report::default();
    r.push(title, status, message);
    r
}

fn gone(id: &str) -> Report {
    one(Text::raw(id), Status::Failed, t!("Eintrag nicht gefunden", "Entry not found"))
}

fn protected(e: &Entry, guard: Guard) -> Report {
    let why = guard.text();
    let message = Text::new(format!("Geschützt: {}", why.de), format!("Protected: {}", why.en));
    one(Text::raw(e.name.clone()), Status::Skipped, message)
}

/// Re-reads the entries: nothing the caller says about an entry is believed.
fn find(places: &Places, id: &str) -> Option<Entry> {
    entries(places).0.into_iter().find(|e| e.id == id)
}

fn no_source() -> Text {
    t!("Ort des Eintrags unbekannt", "Unknown location of the entry")
}

fn write_state(places: &Places, source: &Source, value: &str, enabled: bool) -> Result<(), Text> {
    let (root, _, path) = places.approved(source).ok_or_else(no_source)?;
    let key = root.create(path).map_err(|e| Text::raw(e.message()))?;
    key.set_bytes(value, Type::Bytes, &rules::approved_value(enabled, filetime_now()))
        .map_err(|e| Text::raw(e.message()))
}

fn toggle(ctx: &Ctx, places: &Places, id: &str, enabled: bool) -> Report {
    let Some(e) = find(places, id) else { return gone(id) };
    let title = Text::raw(e.name.clone());
    if let Some(guard) = e.guard
        && (guard == Guard::SystemTask || !enabled)
    {
        return protected(&e, guard);
    }
    if e.enabled.is_none() {
        return one(
            title,
            Status::Skipped,
            t!(
                "Einmalige Einträge lassen sich nicht abschalten",
                "One time entries cannot be disabled"
            ),
        );
    }
    let done = if enabled { t!("aktiviert", "enabled") } else { t!("deaktiviert", "disabled") };
    if ctx.dry_run {
        return one(title, Status::Planned, done);
    }
    let result = match &e.kind {
        Kind::Task(path) => tasks::set_enabled(path, enabled).map_err(|e| Text::raw(e.message())),
        Kind::Value(i) | Kind::File(i, _) => match places.sources.get(*i) {
            Some(source) => write_state(places, source, &e.value, enabled),
            None => Err(no_source()),
        },
    };
    match result {
        Ok(()) => one(title, Status::Done, done),
        Err(m) => one(title, Status::Failed, m),
    }
}

/// Entries of "the current user" are the administrator's when that is another account.
fn wrong_account(id: &str) -> Option<Report> {
    (!needs_admin(id) && native::foreign_account())
        .then(|| one(Text::raw(id), Status::Skipped, native::foreign_text()))
}

pub fn set_enabled(ctx: &Ctx, id: &str, enabled: bool) -> Report {
    if let Some(refused) = wrong_account(id) {
        return refused;
    }
    toggle(ctx, &Places::system(), id, enabled)
}

/// Removes an entry after a backup into `backups`. Returns the backup file and, when the entry is
/// gone but its enabled state could not be cleared, why.
fn delete(places: &Places, e: &Entry, backups: &Path) -> Result<(PathBuf, Option<Text>), Text> {
    let io = |e: std::io::Error| common::text_of(&e);
    let reg = |e: windows::core::Error| Text::raw(e.message());
    fs::create_dir_all(backups).map_err(io)?;
    let label = format!("{}-{}", common::stamp(), common::file_label(&e.name));
    let (source, backup) = match &e.kind {
        Kind::Task(path) => {
            let file = backups.join(format!("{label}.xml"));
            tasks::delete(path, &file).map_err(Text::raw)?;
            return Ok((file, None));
        }
        Kind::Value(i) => {
            let source = places.sources.get(*i).ok_or_else(no_source)?;
            let Place::Key { root, native, path } = &source.place else {
                return Err(no_source());
            };
            let backup = common::export_reg(&format!(r"{native}\{path}"), backups).map_err(io)?;
            root.options()
                .read()
                .write()
                .open(path)
                .map_err(reg)?
                .remove_value(&e.value)
                .map_err(reg)?;
            (source, backup)
        }
        Kind::File(i, file) => {
            let source = places.sources.get(*i).ok_or_else(no_source)?;
            let Place::Folder(folder) = &source.place else { return Err(no_source()) };
            if !under(file, folder, true) || common::reparse_in_chain(file) {
                return Err(t!("Geschützter Ort", "Protected location"));
            }
            let extension =
                file.extension().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
            let backup = backups.join(format!("{label}.{extension}"));
            fs::copy(file, &backup).map_err(io)?;
            fs::remove_file(file).map_err(io)?;
            (source, backup)
        }
    };
    Ok((backup, clear_state(places, source, &e.value, backups).err()))
}

/// A stale state would disable a later entry of the same name.
fn clear_state(places: &Places, source: &Source, value: &str, backups: &Path) -> Result<(), Text> {
    let Some((root, native, path)) = places.approved(source) else { return Ok(()) };
    if !root.open(&path).is_ok_and(|k| k.get_value(value).is_ok()) {
        return Ok(());
    }
    common::export_reg(&format!(r"{native}\{path}"), backups).map_err(|e| common::text_of(&e))?;
    root.options()
        .read()
        .write()
        .open(&path)
        .and_then(|k| k.remove_value(value))
        .map_err(|e| Text::raw(e.message()))
}

fn discard(
    ctx: &Ctx,
    places: &Places,
    id: &str,
    backups: &dyn Fn() -> std::io::Result<PathBuf>,
) -> Report {
    let Some(e) = find(places, id) else { return gone(id) };
    let title = Text::raw(e.name.clone());
    if let Some(guard) = e.guard {
        return protected(&e, guard);
    }
    if ctx.dry_run {
        return one(title, Status::Planned, t!("würde entfernt", "would be removed"));
    }
    let result =
        backups().map_err(|e| common::text_of(&e)).and_then(|dir| delete(places, &e, &dir));
    match result {
        Ok((file, warning)) => {
            let file = file.display();
            let mut message = t!("entfernt, Sicherung: {file}", "removed, backup: {file}");
            if let Some(why) = warning {
                message.de.push_str(&format!(" (alter Ein/Aus-Zustand blieb zurück: {})", why.de));
                message.en.push_str(&format!(" (old on/off state was left behind: {})", why.en));
                ctx.log(Level::Warn, message.clone());
            }
            one(title, Status::Done, message)
        }
        Err(m) => one(title, Status::Failed, m),
    }
}

pub fn remove(ctx: &Ctx, id: &str) -> Report {
    if let Some(refused) = wrong_account(id) {
        return refused;
    }
    discard(ctx, &Places::system(), id, &|| common::backup_dir(common::is_elevated()))
}

/// The quoted command for an own entry, or why the input is not acceptable.
fn own_command(name: &str, path: &str) -> Result<String, Text> {
    if name.trim().is_empty()
        || name.chars().count() > 100
        || name.chars().any(|c| c.is_control() || c == '"' || c == '\\')
    {
        return Err(t!("Ungültiger Name", "Invalid name"));
    }
    let missing = || t!("Datei nicht gefunden", "File not found");
    let file = common::normalize(path)
        .filter(|p| p.is_file() && !lower(p).starts_with(r"\\"))
        .ok_or_else(missing)?;
    let extension =
        file.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let (program, args) = match extension.as_str() {
        "exe" => (file, String::new()),
        // Run keys cannot start shortcuts, so their target is entered.
        "lnk" => {
            let (target, args) = common::shortcut_target(&file).ok_or_else(missing)?;
            let target = common::normalize(&target)
                .filter(|p| {
                    p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                })
                .ok_or_else(|| {
                    t!(
                        "Die Verknüpfung zeigt auf kein Programm",
                        "The shortcut does not point to a program"
                    )
                })?;
            (target, args)
        }
        _ => return Err(t!("Nur .exe oder .lnk", "Only .exe or .lnk")),
    };
    Ok(format!("\"{}\" {args}", program.display()).trim().to_string())
}

fn insert(ctx: &Ctx, places: &Places, name: &str, path: &str) -> Report {
    let title = Text::raw(name);
    let command = match own_command(name, path) {
        Ok(c) => c,
        Err(why) => return one(title, Status::Failed, why),
    };
    // The first source is the current user's Run key.
    let Some(source) = places.sources.first() else { return gone(name) };
    let Place::Key { root, path: run, .. } = &source.place else { return gone(name) };
    if root.open(run).is_ok_and(|k| k.get_value(name).is_ok()) {
        return one(
            title,
            Status::Failed,
            t!(
                "Ein Eintrag mit diesem Namen existiert schon",
                "An entry with this name already exists"
            ),
        );
    }
    if ctx.dry_run {
        return one(title, Status::Planned, Text::raw(command));
    }
    let written = root
        .create(run)
        .and_then(|k| k.set_string(name, &command))
        .map_err(|e| Text::raw(e.message()))
        .and_then(|()| {
            // A leftover "disabled" state of an old entry with this name must not apply.
            let stale = places
                .approved(source)
                .is_some_and(|(r, _, p)| r.open(p).is_ok_and(|k| k.get_value(name).is_ok()));
            if stale { write_state(places, source, name, true) } else { Ok(()) }
        });
    match written {
        Ok(()) => one(title, Status::Done, t!("hinzugefügt", "added")),
        Err(m) => one(title, Status::Failed, m),
    }
}

/// Adds to the current user's Run key only.
pub fn add(ctx: &Ctx, name: &str, path: &str) -> Report {
    if native::foreign_account() {
        return one(Text::raw(name), Status::Skipped, native::foreign_text());
    }
    insert(ctx, &Places::system(), name, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::programs::common::testutil::Sandbox;

    fn places(s: &Sandbox) -> Places {
        let run = Source {
            tag: "HKCU-Run",
            label: || Text::raw("run"),
            scope: Scope::User,
            place: Place::Key {
                root: CURRENT_USER,
                native: "HKCU",
                path: format!(r"{}\Run", s.key),
            },
            approved: Some("Run"),
        };
        let folder = Source {
            tag: "UserStartup",
            label: || Text::raw("folder"),
            scope: Scope::User,
            place: Place::Folder(s.dir.join("startup")),
            approved: Some("StartupFolder"),
        };
        let approved = (CURRENT_USER, "HKCU", format!(r"{}\Approved", s.key));
        Places {
            sources: vec![run, folder],
            approved_user: approved.clone(),
            approved_machine: approved,
            tasks: false,
        }
    }

    fn tool(s: &Sandbox, name: &str) -> String {
        let p = s.dir.join(name);
        fs::write(&p, b"x").unwrap();
        p.display().to_string()
    }

    fn status(r: Report) -> Status {
        r.outcomes[0].status
    }

    fn approved(s: &Sandbox, value: &str) -> Option<Vec<u8>> {
        CURRENT_USER
            .open(format!(r"{}\Approved\Run", s.key))
            .ok()?
            .get_value(value)
            .ok()
            .map(|v| v.to_vec())
    }

    #[test]
    fn bare_program_names() {
        assert!(image_of("cmd /c x").to_lowercase().ends_with(r"system32\cmd.exe"));
        assert_eq!(system_program("no-such-tool.exe".into()), "no-such-tool.exe");
    }

    #[test]
    fn admin_rule() {
        for id in ["HKCU-Run|x", "HKCU-RunOnce|x", "UserStartup|x.lnk"] {
            assert!(!needs_admin(id), "{id}");
        }
        for id in [
            "HKLM-Run|x",
            "HKLM-Run32|x",
            "CommonStartup|x",
            "Task|\\x",
            "",
            "nonsense",
            "HKCU-Runx|y",
        ] {
            assert!(needs_admin(id), "{id}");
        }
    }

    #[test]
    fn add_disable_enable_remove() {
        let s = Sandbox::new("su");
        let p = places(&s);
        let exe = tool(&s, "testapp.exe");
        let ctx = Ctx::silent();
        assert_eq!(status(insert(&ctx, &p, "TestApp", &exe)), Status::Done);
        assert_eq!(status(insert(&ctx, &p, "TestApp", &exe)), Status::Failed);
        let e = find(&p, "HKCU-Run|TestApp").unwrap();
        assert_eq!(e.command, format!("\"{exe}\""));
        assert!(e.exists && e.enabled == Some(true) && e.guard.is_none());

        let dry = Ctx::new(|_| {}, Default::default(), true);
        assert_eq!(status(toggle(&dry, &p, &e.id, false)), Status::Planned);
        assert_eq!(approved(&s, "TestApp"), None);

        assert_eq!(status(toggle(&ctx, &p, &e.id, false)), Status::Done);
        let bytes = approved(&s, "TestApp").unwrap();
        assert!(bytes.len() == 12 && bytes[0] == 3 && bytes[4..].iter().any(|b| *b != 0));
        assert_eq!(find(&p, &e.id).unwrap().enabled, Some(false));
        assert_eq!(find(&p, &e.id).unwrap().command, e.command);
        assert_eq!(status(toggle(&ctx, &p, &e.id, true)), Status::Done);
        assert_eq!(approved(&s, "TestApp").unwrap(), rules::approved_value(true, 0));

        let backups = s.dir.join("backups");
        let dir = || Ok(backups.clone());
        assert_eq!(status(discard(&dry, &p, &e.id, &dir)), Status::Planned);
        assert!(find(&p, &e.id).is_some());
        assert_eq!(status(discard(&ctx, &p, &e.id, &dir)), Status::Done);
        assert!(find(&p, &e.id).is_none() && approved(&s, "TestApp").is_none());
        // Run key and state key were both exported.
        assert_eq!(fs::read_dir(&backups).unwrap().count(), 2);
        assert_eq!(status(toggle(&ctx, &p, &e.id, true)), Status::Failed);
    }

    #[test]
    fn an_uncleared_state_is_only_a_warning() {
        let s = Sandbox::new("state");
        let mut p = places(&s);
        let exe = tool(&s, "app.exe");
        assert_eq!(status(insert(&Ctx::silent(), &p, "App", &exe)), Status::Done);
        assert_eq!(status(toggle(&Ctx::silent(), &p, "HKCU-Run|App", false)), Status::Done);
        // The export of the state key fails: no such native key.
        p.approved_user.1 = "HKXX";
        let backups = s.dir.join("backups");
        let r = discard(&Ctx::silent(), &p, "HKCU-Run|App", &|| Ok(backups.clone()));
        assert_eq!(r.outcomes[0].status, Status::Done);
        assert!(r.outcomes[0].message.de.contains("Sicherung: ") && r.outcomes[0].message.de.contains("Zustand"));
        assert!(find(&p, "HKCU-Run|App").is_none());
    }

    #[test]
    fn protected_entries_can_only_be_enabled() {
        let s = Sandbox::new("prot");
        let p = places(&s);
        CURRENT_USER
            .create(format!(r"{}\Run", s.key))
            .unwrap()
            .set_expand_string("SecurityHealth", r"%windir%\system32\SecurityHealthSystray.exe")
            .unwrap();
        let id = "HKCU-Run|SecurityHealth";
        assert_eq!(find(&p, id).unwrap().guard, Some(Guard::Security));
        assert_eq!(status(toggle(&Ctx::silent(), &p, id, false)), Status::Skipped);
        assert_eq!(
            status(discard(&Ctx::silent(), &p, id, &|| panic!("no backup"))),
            Status::Skipped
        );
        assert_eq!(approved(&s, "SecurityHealth"), None);
        assert_eq!(status(toggle(&Ctx::silent(), &p, id, true)), Status::Done);
    }

    #[test]
    fn startup_folder_files() {
        let s = Sandbox::new("dir");
        let p = places(&s);
        let exe = tool(&s, "thing.exe");
        fs::create_dir_all(s.dir.join("startup")).unwrap();
        let lnk = s.dir.join(r"startup\Thing.lnk");
        common::create_shortcut(&lnk, Path::new(&exe), "--min").unwrap();
        let id = "UserStartup|Thing.lnk";
        let e = find(&p, id).unwrap();
        assert_eq!((e.name.as_str(), e.command.clone()), ("Thing", format!("\"{exe}\" --min")));
        assert_eq!(status(toggle(&Ctx::silent(), &p, id, false)), Status::Done);
        assert_eq!(find(&p, id).unwrap().enabled, Some(false));
        let backups = s.dir.join("backups");
        assert_eq!(status(discard(&Ctx::silent(), &p, id, &|| Ok(backups.clone()))), Status::Done);
        assert!(!lnk.exists());
        assert!(
            fs::read_dir(&backups)
                .unwrap()
                .flatten()
                .any(|f| f.path().extension().is_some_and(|x| x == "lnk"))
        );
    }

    #[test]
    fn own_entry_validation() {
        let s = Sandbox::new("add");
        let exe = tool(&s, "a b.exe");
        assert_eq!(own_command("x", &exe).unwrap(), format!("\"{exe}\""));
        let lnk = s.dir.join("l.lnk");
        common::create_shortcut(&lnk, Path::new(&exe), "/q").unwrap();
        assert_eq!(own_command("x", &lnk.display().to_string()).unwrap(), format!("\"{exe}\" /q"));
        let bat = tool(&s, "run.bat");
        for (name, path) in [
            ("x", bat.as_str()),
            ("x", "nope.exe"),
            ("x", r"C:\nope.exe"),
            ("", &exe),
            ("a\"b", &exe),
            ("x", r"\\server\a.exe"),
        ] {
            assert!(own_command(name, path).is_err(), "{name} {path}");
        }
        let dry = Ctx::new(|_| {}, Default::default(), true);
        assert_eq!(status(insert(&dry, &places(&s), "Dry", &exe)), Status::Planned);
        assert!(find(&places(&s), "HKCU-Run|Dry").is_none());
    }

    /// Read only scan of the real machine.
    #[test]
    fn real_scan_is_consistent() {
        let result = scan(&Ctx::silent());
        let mut ids = std::collections::HashSet::new();
        for i in &result.items {
            assert!(omni_core::util::valid_item_id(&i.id) && ids.insert(i.id.clone()), "{}", i.id);
            println!(
                "  [{}] {} | on={:?} | {} | {}",
                i.group.de,
                i.title.de,
                i.on,
                i.tag.as_ref().map_or("", |t| t.1.de.as_str()),
                i.actions.len()
            );
        }
        println!("{} entries, notes {:?}", result.items.len(), result.notes);
    }
}
