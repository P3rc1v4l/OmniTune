//! Window state and frame: navigation, search, status bar, confirmation dialogs.
mod list;
mod onboarding;
mod pages;
mod settings;
mod shell;
mod start;
pub mod theme;
pub(crate) mod widgets;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet, VecDeque};

use eframe::egui::{self, Key, Modifiers};
use omni_core::job::Job;
use omni_core::settings::{Backup, MachineSettings, UserSettings};
use omni_core::{Action, Event, Item, Lang, Level, Module, Report, ScanResult, Severity, Status, t};
use omni_sys::dispatch::JobOutput;
use omni_sys::{history, store, system};

use crate::cache::{self, Cache};
use crate::runner::{Msg, Runner};
use theme::Palette;

/// Picks the German or English wording.
macro_rules! tr {
    ($app:expr, $de:literal, $en:literal) => {
        if $app.lang == omni_core::Lang::De { $de } else { $en }
    };
}
pub(crate) use tr;

pub const SCAN_MODULES: [Module; 7] = [
    Module::Updates,
    Module::Cleanup,
    Module::Programs,
    Module::Startup,
    Module::Optimize,
    Module::Security,
    Module::System,
];

/// Jobs that change or check something; scans and saving settings are not results of their own.
fn counts(job: &Job) -> bool {
    !matches!(job, Job::Scan { .. } | Job::SaveMachineSettings { .. })
}

#[derive(Default)]
pub struct ModuleState {
    pub result: Option<ScanResult>,
    pub scanning: bool,
    /// Number of the newest scan; results of older ones are dropped.
    pub generation: u64,
    pub selected: HashSet<String>,
    pub focused: Option<String>,
    /// The result comes from the cache of an earlier start (Unix seconds); it is only shown,
    /// nothing can be done with it until the fresh scan has arrived.
    pub stale: Option<u64>,
    /// The result is what the fast sources found; the rest is still being searched.
    pub partial: bool,
}

impl ModuleState {
    /// Part of the area could not be checked, so "nothing found" does not mean "all fine".
    pub fn incomplete(&self, module: Module) -> bool {
        let failed = |s: Severity| s == Severity::Critical || (module == Module::Updates && s == Severity::Warn);
        self.result.as_ref().is_some_and(|r| r.notes.iter().any(|(s, _)| failed(*s)))
    }

    pub fn items(&self) -> &[Item] {
        self.result.as_ref().map_or(&[], |r| &r.items)
    }

    /// Takes over a scan. The first one ticks what is recommended, later ones keep the ticks.
    fn apply(&mut self, result: ScanResult) {
        self.scanning = false;
        let first = self.result.is_none() || self.stale.take().is_some();
        let ids: HashSet<&str> = result.items.iter().map(|i| i.id.as_str()).collect();
        // Rows the fast sources did not have yet are new: tick them like on a first scan.
        if std::mem::take(&mut self.partial) && !first {
            let known: HashSet<&str> = self.items().iter().map(|i| i.id.as_str()).collect();
            let new: Vec<String> = result.items.iter().filter(|i| i.preselect && i.selectable && !known.contains(i.id.as_str())).map(|i| i.id.clone()).collect();
            self.selected.extend(new);
        }
        if first {
            self.selected = result.items.iter().filter(|i| i.preselect && i.selectable).map(|i| i.id.clone()).collect();
        } else {
            self.selected.retain(|id| ids.contains(id.as_str()));
        }
        if self.focused.as_deref().is_some_and(|f| !ids.contains(f)) {
            self.focused = None;
        }
        self.result = Some(result);
    }
}

/// Carries a change of the stored exclusions over to settings that may have unsaved edits.
fn merge_exclusions(edited: &mut Vec<String>, before: &[String], after: &[String]) {
    edited.retain(|id| after.contains(id) || !before.contains(id));
    for id in after {
        if !before.contains(id) && !edited.contains(id) {
            edited.push(id.clone());
        }
    }
}

/// An administrator with another account cannot see the startup entries of the signed-in user.
/// This process can, and changes them itself, so they stay in the list.
fn keep_own_startup(shown: &[Item], scan: &mut ScanResult) {
    let missing = omni_sys::optimize::foreign_scan_text();
    if shown.is_empty() || !scan.notes.iter().any(|(_, note)| *note == missing) {
        return;
    }
    let own = |i: &&Item| !omni_sys::dispatch::needs_admin(&Job::RemoveStartup { id: i.id.clone() });
    let kept: Vec<Item> = shown.iter().filter(own).filter(|i| scan.items.iter().all(|s| s.id != i.id)).cloned().collect();
    scan.items.extend(kept);
    scan.notes.retain(|(_, note)| *note != missing);
}

/// The apps that are really gone; the report has one outcome per id, in order.
fn uninstalled(ids: Vec<String>, report: &Report) -> Vec<String> {
    ids.into_iter()
        .zip(&report.outcomes)
        .filter(|(_, o)| matches!(o.status, Status::Done | Status::DoneRebootRequired))
        .map(|(id, _)| id)
        .collect()
}

fn restart_file() -> std::path::PathBuf {
    omni_sys::paths::user_data().join("restart.json")
}

/// Stored as (planned at, due at).
fn planned_restart() -> Option<u64> {
    let (set, at) = store::read_json::<Option<(u64, u64)>>(&restart_file())?;
    let now = cache::now();
    (at > now && set >= omni_sys::restart::booted_at(now)).then_some(at)
}

pub struct Running {
    pub seq: u64,
    pub title: String,
    pub module: Module,
    pub fraction: Option<f32>,
    pub step: String,
    pub dry_run: bool,
    pub cancelling: bool,
    /// Apps being uninstalled; their leftovers are searched afterwards.
    pub uninstalling: Vec<String>,
    /// Scan with administrator rights: changes nothing.
    pub scan_only: bool,
    /// The settings this job stores.
    pub saving: Option<MachineSettings>,
    /// Belongs into the result summary.
    pub counted: bool,
}

/// What one finished job did; the jobs started together are shown together.
pub struct Done {
    pub module: Module,
    pub dry_run: bool,
    pub report: Report,
}

pub struct Confirm {
    pub title: String,
    pub lines: Vec<String>,
    pub jobs: Vec<Job>,
    pub danger: bool,
}

pub struct Leftovers {
    pub app_id: String,
    pub result: Option<ScanResult>,
    pub selected: HashSet<String>,
}

pub struct App {
    pub runner: Runner,
    pub user: UserSettings,
    pub machine: MachineSettings,
    /// What is on disk; differs while the settings page has unsaved edits.
    pub saved_machine: MachineSettings,
    pub lang: Lang,
    pub page: Module,
    pub search: String,
    pub modules: HashMap<Module, ModuleState>,
    pub running: Option<Running>,
    pub queue: VecDeque<(Job, bool)>,
    pub confirm: Option<Confirm>,
    pub leftovers: Option<Leftovers>,
    pub leftover_queue: VecDeque<String>,
    pub last_report: Option<(String, Report)>,
    pub log: Vec<(Level, String)>,
    pub show_log: bool,
    pub history: Vec<history::Entry>,
    pub history_index: usize,
    /// Results of the current or last batch of jobs; shown on the start page until dismissed.
    pub batch: Vec<Done>,
    /// The notification at sign-in is switched on.
    pub notify_on: bool,
    /// Unix seconds of a planned restart.
    pub restart_at: Option<u64>,
    pub restart_time: String,
    pub backup_path: String,
    pub backup_message: Option<(Severity, String)>,
    pub dry_run: bool,
    pub sampler: system::Sampler,
    pub metrics: Vec<system::Metrics>,
    pub last_sample: f64,
    pub add_startup: (String, String),
    /// Text in the filter field of a list page.
    pub filter: String,
    pub settings_tab: settings::Tab,
    pub settings_filter: String,
    pub wizard: Option<onboarding::Wizard>,
    cache: Cache,
    /// False in tests: nothing of the user's profile is read or written.
    persist: bool,
    /// Check every area with the first frame.
    launch_scan: bool,
    /// The window was asked to close while something is running.
    close_asked: bool,
    close_confirmed: bool,
    themed: bool,
    focus_search: bool,
}

impl App {
    pub fn new(ctx: &egui::Context, persist: bool) -> Self {
        let user = if persist { store::user_settings() } else { UserSettings { onboarded: true, ..UserSettings::default() } };
        let lang = user.language.unwrap_or_else(store::system_language);
        let cache = if persist { Cache::load() } else { Cache::none() };
        let modules = cache
            .areas()
            .map(|(module, c)| {
                let state = ModuleState { result: Some(c.result.clone()), stale: Some(c.at), ..ModuleState::default() };
                (module, state)
            })
            .collect();
        Self {
            runner: Runner::new(ctx.clone(), persist),
            lang,
            page: user.start_page,
            wizard: (!user.onboarded).then(onboarding::Wizard::default),
            launch_scan: persist && (user.scan_on_start || !user.onboarded),
            user,
            machine: store::machine_settings(),
            saved_machine: store::machine_settings(),
            search: String::new(),
            modules,
            running: None,
            queue: VecDeque::new(),
            confirm: None,
            leftovers: None,
            leftover_queue: VecDeque::new(),
            last_report: None,
            log: Vec::new(),
            show_log: false,
            history: if persist { history::list(200) } else { Vec::new() },
            history_index: 0,
            batch: Vec::new(),
            notify_on: persist && omni_sys::notify::enabled(),
            restart_at: if persist { planned_restart() } else { None },
            restart_time: "22:00".into(),
            backup_path: std::env::var("USERPROFILE").map(|h| format!(r"{h}\Documents\OmniTune-Einstellungen.json")).unwrap_or_default(),
            backup_message: None,
            dry_run: false,
            sampler: system::Sampler::default(),
            metrics: Vec::new(),
            last_sample: -10.0,
            add_startup: (String::new(), String::new()),
            filter: String::new(),
            settings_tab: settings::Tab::default(),
            settings_filter: String::new(),
            cache,
            persist,
            close_asked: false,
            close_confirmed: false,
            themed: false,
            focus_search: false,
        }
    }

    /// Switches the page; what belonged to the old one is dropped.
    pub fn open(&mut self, module: Module) {
        if self.page != module {
            self.filter.clear();
        }
        self.page = module;
    }

    /// Rows from the cache cannot be acted on.
    pub fn is_stale(&self, module: Module) -> bool {
        self.modules.get(&module).is_some_and(|s| s.stale.is_some())
    }

    pub fn set_notify(&mut self, on: bool) {
        let done = if self.persist { omni_sys::notify::set_enabled(on) } else { Ok(()) };
        match done {
            Ok(()) => self.notify_on = on,
            Err(e) => self.log.push((Level::Warn, e)),
        }
    }

    pub fn plan_restart(&mut self, seconds: u32) {
        let message = tr!(self, "OmniTune: Neustart, um die Updates abzuschließen.", "OmniTune: restart to finish the updates.");
        // Tests only remember it.
        let done = if self.persist { omni_sys::restart::schedule(seconds, message) } else { Ok(()) };
        match done {
            Ok(()) => self.remember_restart(Some(cache::now() + u64::from(seconds))),
            Err(e) => {
                self.log.push((Level::Error, e));
                self.show_log = true;
            }
        }
    }

    pub fn cancel_restart(&mut self) {
        let done = if self.persist { omni_sys::restart::cancel() } else { Ok(()) };
        match done {
            Ok(()) => self.remember_restart(None),
            // The restart may still come: the banner stays.
            Err(e) => {
                self.log.push((Level::Error, e));
                self.show_log = true;
            }
        }
    }

    fn remember_restart(&mut self, at: Option<u64>) {
        self.restart_at = at;
        if self.persist
            && let Err(e) = store::write_json(&restart_file(), &at.map(|at| (cache::now(), at)))
        {
            self.log.push((Level::Warn, e.to_string()));
        }
    }

    pub fn export_settings(&mut self) {
        let backup = Backup { omnitune_backup: 1, user: self.user.clone(), machine: self.saved_machine.clone() };
        let path = std::path::PathBuf::from(self.backup_path.trim().trim_matches('"'));
        self.backup_message = Some(match store::write_json(&path, &backup) {
            Ok(()) => (Severity::Good, tr!(self, "Gespeichert.", "Saved.").into()),
            Err(e) => (Severity::Critical, e.to_string()),
        });
    }

    /// Appearance applies at once; what needs administrator rights waits for "Save".
    pub fn import_settings(&mut self) {
        let path = std::path::PathBuf::from(self.backup_path.trim().trim_matches('"'));
        let read = std::fs::read(&path).map_err(|e| e.to_string());
        self.backup_message = Some(match read.map(|b| Backup::parse(&b)) {
            Ok(Some(backup)) => {
                self.user = UserSettings { onboarded: true, ..backup.user };
                self.machine = backup.machine.sanitized();
                self.save_user();
                (Severity::Good, tr!(self, "Übernommen. Wartungseinstellungen noch speichern.", "Taken over. Save the maintenance settings.").into())
            }
            Ok(None) => (Severity::Critical, tr!(self, "Das ist keine Einstellungsdatei von OmniTune.", "That is not an OmniTune settings file.").into()),
            Err(e) => (Severity::Critical, e),
        });
    }

    pub fn state(&mut self, module: Module) -> &mut ModuleState {
        self.modules.entry(module).or_default()
    }

    pub fn scan(&mut self, module: Module) {
        if !self.state(module).scanning {
            self.rescan(module);
        }
    }

    /// Scans even if a scan is running: that one started before the last change.
    fn rescan(&mut self, module: Module) {
        let state = self.modules.entry(module).or_default();
        state.scanning = true;
        state.generation += 1;
        self.runner.scan(module, state.generation);
    }

    pub fn palette(&self, ui: &egui::Ui) -> Palette {
        theme::palette(ui.visuals().dark_mode, self.user.accent)
    }

    pub fn save_user(&mut self) {
        self.lang = self.user.language.unwrap_or_else(store::system_language);
        self.themed = false;
        if !self.persist {
            return;
        }
        if let Err(e) = store::save_user_settings(&self.user) {
            self.log.push((Level::Warn, e.to_string()));
        }
    }

    pub fn run(&mut self, job: Job) {
        let dry_run = self.dry_run && !matches!(job, Job::SaveMachineSettings { .. } | Job::Scan { .. });
        if self.running.is_none() && self.queue.is_empty() && counts(&job) {
            self.batch.clear();
        }
        if self.running.is_some() {
            self.queue.push_back((job, dry_run));
            return;
        }
        self.start(job, dry_run);
    }

    fn start(&mut self, job: Job, dry_run: bool) {
        let (module, title) = omni_sys::dispatch::title(&job);
        let uninstalling = match &job {
            Job::Uninstall { ids } if !dry_run => ids.clone(),
            _ => Vec::new(),
        };
        let title = title.get(self.lang).to_string();
        let scan_only = matches!(job, Job::Scan { .. });
        let counted = counts(&job);
        let saving = match &job {
            Job::SaveMachineSettings { settings } => Some(settings.clone()),
            _ => None,
        };
        // The log of a batch stays complete.
        if self.batch.is_empty() {
            self.log.clear();
        }
        self.last_report = None;
        let seq = self.runner.start(job, dry_run);
        self.running = Some(Running { seq, title, module, fraction: None, step: String::new(), dry_run, cancelling: false, uninstalling, scan_only, saving, counted });
    }

    pub fn item_title(&self, module: Module, id: &str) -> String {
        self.modules
            .get(&module)
            .and_then(|s| s.items().iter().find(|i| i.id == id))
            .map_or_else(|| id.to_string(), |i| i.title.get(self.lang).to_string())
    }

    pub fn confirm_undo_all(&mut self) {
        let lines = self.modules.get(&Module::Optimize).map_or_else(Vec::new, |s| {
            s.items().iter().filter(|i| i.changed).map(|i| i.title.get(self.lang).to_string()).collect()
        });
        self.confirm = Some(Confirm {
            title: tr!(self, "Alles zurücknehmen", "Undo all").into(),
            lines,
            jobs: vec![Job::RevertAllTweaks],
            danger: false,
        });
    }

    /// Turns a row or toolbar action into a job, asking first when something gets removed or changed.
    pub fn act(&mut self, module: Module, action: Action, ids: Vec<String>) {
        if ids.is_empty() || self.is_stale(module) {
            return;
        }
        let names: Vec<String> = ids.iter().map(|id| self.item_title(module, id)).collect();
        let n = ids.len();
        let first = ids[0].clone();
        let ask = |app: &mut Self, title: String, jobs: Vec<Job>, danger: bool| {
            app.confirm = Some(Confirm { title, lines: names.clone(), jobs, danger });
        };
        match action {
            Action::Update => ask(self, format!("{} ({n})", tr!(self, "Updates installieren", "Install updates")), vec![Job::Update { ids }], false),
            Action::Clean => ask(self, format!("{} ({n})", tr!(self, "Endgültig löschen", "Delete permanently")), vec![Job::Clean { ids }], true),
            Action::Uninstall => ask(self, format!("{} ({n})", tr!(self, "Deinstallieren", "Uninstall")), vec![Job::Uninstall { ids }], true),
            Action::Apply => ask(self, format!("{} ({n})", tr!(self, "Einstellungen ändern", "Change settings")), vec![Job::ApplyTweaks { ids }], false),
            Action::Revert => ask(self, format!("{} ({n})", tr!(self, "Zurücknehmen", "Revert")), vec![Job::RevertTweaks { ids }], false),
            Action::Remove => ask(self, tr!(self, "Autostart-Eintrag entfernen", "Remove startup entry").to_string(), vec![Job::RemoveStartup { id: first }], true),
            Action::Reinstall => ask(self, tr!(self, "Neu installieren", "Reinstall").to_string(), vec![Job::Reinstall { id: first }], false),
            Action::Enable | Action::Disable => {
                self.run(Job::SetStartup { id: first, enabled: action == Action::Enable })
            }
            Action::Exclude | Action::Include => {
                // Not from `self.machine`: unsaved edits on the settings page are not part of this.
                let mut settings = self.pending_machine();
                settings.excluded.retain(|e| !ids.contains(e));
                if action == Action::Exclude {
                    settings.excluded.extend(ids);
                }
                self.run(Job::SaveMachineSettings { settings });
            }
        }
    }

    /// Looks for leftovers of the next uninstalled app; the dialog opens only if there are some.
    pub fn next_leftovers(&mut self) {
        if self.leftovers.is_none()
            && let Some(app_id) = self.leftover_queue.pop_front()
        {
            self.leftovers = Some(Leftovers { app_id: app_id.clone(), result: None, selected: HashSet::new() });
            self.runner.leftovers(app_id);
        }
    }

    /// The settings as they will be stored once every job already started or waiting is done.
    fn pending_machine(&self) -> MachineSettings {
        let waiting = self.queue.iter().rev().find_map(|(job, _)| match job {
            Job::SaveMachineSettings { settings } => Some(settings),
            _ => None,
        });
        let running = self.running.as_ref().and_then(|r| r.saving.as_ref());
        waiting.or(running).unwrap_or(&self.saved_machine).clone()
    }

    pub fn save_machine(&mut self, mut settings: MachineSettings) {
        // An exclusion that is still being saved must survive this.
        let pending = self.pending_machine();
        merge_exclusions(&mut settings.excluded, &self.saved_machine.excluded, &pending.excluded);
        self.machine = settings.clone().sanitized();
        self.confirm = None;
        self.run(Job::SaveMachineSettings { settings });
    }

    fn handle_messages(&mut self) {
        for msg in self.runner.messages() {
            self.handle(msg);
        }
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Scanned { module, generation, result } => {
                let state = self.modules.entry(module).or_default();
                if state.generation == generation {
                    // Keep "nothing to do", but never a scan that failed.
                    let failed = result.notes.iter().any(|(s, _)| *s == Severity::Critical || (result.items.is_empty() && *s == Severity::Warn));
                    if !failed {
                        self.cache.put(module, &result);
                    }
                    state.apply(result);
                }
            }
            Msg::Early { module, generation, result } => {
                let state = self.modules.entry(module).or_default();
                // A complete earlier list stays until the new one is complete too.
                if state.generation == generation && (state.result.is_none() || state.stale.is_some()) {
                    state.apply(result);
                    state.scanning = true;
                    state.partial = true;
                }
            }
            Msg::Leftovers { app_id, result } => {
                if let Some(l) = self.leftovers.as_mut().filter(|l| l.app_id == app_id) {
                    l.selected = result.items.iter().filter(|i| i.preselect).map(|i| i.id.clone()).collect();
                    if result.items.is_empty() && result.notes.is_empty() {
                        // Nothing left behind: no dialog needed.
                        self.leftovers = None;
                        self.next_leftovers();
                    } else {
                        l.result = Some(result);
                    }
                }
            }
            Msg::Event { seq, event } => {
                let lang = self.lang;
                let Some(r) = self.running.as_mut().filter(|r| r.seq == seq) else { return };
                match event {
                    Event::Progress { fraction, step } => {
                        r.fraction = fraction;
                        r.step = step.get(lang).to_string();
                    }
                    Event::Log { level, text } => {
                        self.log.push((level, text.get(lang).to_string()));
                        if self.log.len() > 3000 {
                            self.log.drain(..500);
                        }
                    }
                }
            }
            Msg::Done { seq, output, not_started } => {
                if let Some(r) = self.running.take_if(|r| r.seq == seq) {
                    self.finish(r, output, not_started);
                }
            }
        }
    }

    /// `prune`: a job was recorded. The administrator process only tidies its own history folder,
    /// this one tidies the user's.
    fn reload_history(&mut self, prune: bool) {
        if prune {
            history::prune(self.saved_machine.log_retention_days);
        }
        self.history = history::list(200);
        self.history_index = 0;
    }

    fn finish(&mut self, r: Running, output: JobOutput, not_started: bool) {
        let mut report = output.report;
        if let Some(mut scan) = output.scan {
            // The administrator saw more than a new scan of this process would.
            let state = self.state(r.module);
            state.generation += 1;
            if r.module == Module::Startup {
                keep_own_startup(state.items(), &mut scan);
            }
            state.apply(scan);
        } else if r.module == Module::Settings {
            if matches!(pages::report_severity(&report), Severity::Warn | Severity::Critical) {
                self.last_report = Some((r.title, report.clone()));
            }
            // Also after an error: the file may be written and only the task may have failed.
            let stored = store::machine_settings();
            merge_exclusions(&mut self.machine.excluded, &self.saved_machine.excluded, &stored.excluded);
            self.saved_machine = stored;
            // Exclusions change what the update list shows.
            if !not_started && self.modules.contains_key(&Module::Updates) {
                self.rescan(Module::Updates);
            }
            self.reload_history(!r.dry_run && !not_started);
        } else if not_started || r.scan_only {
            self.last_report = Some((r.title, report.clone()));
        } else {
            self.last_report = Some((r.title, report.clone()));
            if SCAN_MODULES.contains(&r.module) {
                let state = self.state(r.module);
                state.selected.clear();
                // Re-preselect from the new state.
                state.result = None;
                self.rescan(r.module);
            }
            self.reload_history(!r.dry_run && !not_started);
        }
        if not_started || r.scan_only {
            // The history does not have these, so the reason goes to the log.
            let lines = report.outcomes.iter().map(|o| (Level::Warn, format!("{}: {}", o.title.get(self.lang), o.message.get(self.lang))));
            self.log.extend(lines);
        }
        if not_started && !self.queue.is_empty() {
            // Asking for the password again for every waiting job helps nobody.
            for (job, _) in self.queue.drain(..) {
                let (_, title) = omni_sys::dispatch::title(&job);
                report.push(title, Status::Skipped, t!("nicht gestartet", "not started"));
            }
            if let Some((_, shown)) = &mut self.last_report {
                *shown = report.clone();
            }
        }
        self.leftover_queue.extend(uninstalled(r.uninstalling, &report));
        self.next_leftovers();
        if r.counted {
            self.batch.push(Done { module: r.module, dry_run: r.dry_run, report: report.clone() });
        }
        if let Some((job, dry_run)) = self.queue.pop_front() {
            self.start(job, dry_run);
        }
    }

    pub fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if !self.themed {
            self.themed = true;
            theme::apply(&ctx, &self.user);
            ctx.set_zoom_factor(f32::from(self.user.scale.clamp(80, 160)) / 100.0);
        }
        if std::mem::take(&mut self.launch_scan) {
            for module in SCAN_MODULES {
                self.scan(module);
            }
        }
        self.handle_messages();
        if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::F)) {
            self.focus_search = true;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F5)) {
            if SCAN_MODULES.contains(&self.page) {
                self.scan(self.page);
            } else if self.page == Module::Overview {
                for module in SCAN_MODULES {
                    self.scan(module);
                }
            }
        }
        // Closing kills a running job, so ask first.
        if ctx.input(|i| i.viewport().close_requested()) && self.running.is_some() && !self.close_confirmed {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_asked = true;
        }
        let p = self.palette(ui);
        shell::title_bar(self, ui, &p);
        if self.wizard.is_some() {
            onboarding::page(self, ui, &p);
        } else {
            shell::status_bar(self, ui, &p);
            shell::sidebar(self, ui, &p);
            list::detail_panel(self, ui, &p);
            let frame = egui::Frame::new().fill(p.ground).inner_margin(egui::Margin::symmetric(14, 8));
            egui::CentralPanel::default().frame(frame).show(ui, |ui| match self.page {
                Module::Overview => start::page(self, ui, &p),
                Module::History => {
                    ui.horizontal(|ui| shell::tabs(self, ui, &p));
                    pages::history(self, ui, &p);
                }
                Module::Settings => settings::page(self, ui, &p),
                module => list::page(self, ui, &p, module),
            });
        }
        shell::search_results(self, &ctx, &p);
        list::leftover_dialog(self, &ctx, &p);
        shell::confirm_dialog(self, &ctx, &p);
        shell::close_dialog(self, &ctx, &p);
        // A dialog covers everything; the window itself stays usable.
        if self.confirm.is_some() || self.close_asked || self.leftovers.as_ref().is_some_and(|l| l.result.is_some()) {
            shell::title_over_dialog(self, &ctx, &p);
        }
        shell::window_edges(&ctx);
        // Keep the live metrics moving only where they are visible.
        if self.wizard.is_none() && matches!(self.page, Module::Overview | Module::System) {
            let now = ui.input(|i| i.time);
            if now - self.last_sample >= 1.0 {
                self.last_sample = now;
                self.metrics.push(self.sampler.sample());
                if self.metrics.len() > 60 {
                    self.metrics.remove(0);
                }
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(1000));
        }
    }

    /// How long ago a cached scan was made, in words.
    pub fn age(&self, at: u64) -> String {
        let minutes = cache::now().saturating_sub(at) / 60;
        let de = self.lang == Lang::De;
        match minutes {
            0..=1 => (if de { "gerade eben" } else { "just now" }).to_string(),
            2..=119 => if de { format!("vor {minutes} Minuten") } else { format!("{minutes} minutes ago") },
            120..=2879 => if de { format!("vor {} Stunden", minutes / 60) } else { format!("{} hours ago", minutes / 60) },
            _ => if de { format!("vor {} Tagen", minutes / 1440) } else { format!("{} days ago", minutes / 1440) },
        }
    }

    /// Ids of rows that can be acted on in bulk and are ticked.
    pub fn ticked(&self, module: Module, action: Action) -> Vec<String> {
        self.modules.get(&module).map_or_else(Vec::new, |s| {
            s.items()
                .iter()
                .filter(|i| s.selected.contains(&i.id) && i.actions.contains(&action))
                .map(|i| i.id.clone())
                .collect()
        })
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }
}

pub fn status_label(lang: Lang, s: Status) -> (&'static str, Severity) {
    let de = lang == Lang::De;
    match s {
        Status::Done => (if de { "erledigt" } else { "done" }, Severity::Good),
        Status::DoneRebootRequired => (if de { "Neustart nötig" } else { "restart needed" }, Severity::Warn),
        Status::Skipped => (if de { "übersprungen" } else { "skipped" }, Severity::Neutral),
        Status::Failed => (if de { "fehlgeschlagen" } else { "failed" }, Severity::Critical),
        Status::Cancelled => (if de { "abgebrochen" } else { "cancelled" }, Severity::Warn),
        Status::Planned => (if de { "geplant" } else { "planned" }, Severity::Neutral),
    }
}
