//! Window state and frame: navigation, search, status bar, confirmation dialogs.
mod list;
mod pages;
pub mod theme;
mod widgets;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet, VecDeque};

use eframe::egui::{self, Align, Key, Layout, Modifiers, RichText};
use egui_phosphor::regular as icon;
use omni_core::job::Job;
use omni_core::settings::{MachineSettings, UserSettings};
use omni_core::{Action, Event, Item, Lang, Level, Module, Report, ScanResult, Severity, Status, product, t};
use omni_sys::dispatch::JobOutput;
use omni_sys::{history, store, system};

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

#[derive(Default)]
pub struct ModuleState {
    pub result: Option<ScanResult>,
    pub scanning: bool,
    /// Number of the newest scan; results of older ones are dropped.
    pub generation: u64,
    pub selected: HashSet<String>,
    pub focused: Option<String>,
}

impl ModuleState {
    pub fn items(&self) -> &[Item] {
        self.result.as_ref().map_or(&[], |r| &r.items)
    }

    /// Takes over a scan. The first one ticks what is recommended, later ones keep the ticks.
    fn apply(&mut self, result: ScanResult) {
        self.scanning = false;
        let ids: HashSet<&str> = result.items.iter().map(|i| i.id.as_str()).collect();
        if self.result.is_none() {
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
    pub dry_run: bool,
    pub sampler: system::Sampler,
    pub metrics: Vec<system::Metrics>,
    pub last_sample: f64,
    pub add_startup: (String, String),
    themed: bool,
    focus_search: bool,
}

impl App {
    pub fn new(ctx: &egui::Context) -> Self {
        let user = store::user_settings();
        let lang = user.language.unwrap_or_else(store::system_language);
        let page = user.start_page;
        Self {
            runner: Runner::new(ctx.clone()),
            lang,
            page,
            user,
            machine: store::machine_settings(),
            saved_machine: store::machine_settings(),
            search: String::new(),
            modules: HashMap::new(),
            running: None,
            queue: VecDeque::new(),
            confirm: None,
            leftovers: None,
            leftover_queue: VecDeque::new(),
            last_report: None,
            log: Vec::new(),
            show_log: false,
            history: history::list(200),
            history_index: 0,
            dry_run: false,
            sampler: system::Sampler::default(),
            metrics: Vec::new(),
            last_sample: -10.0,
            add_startup: (String::new(), String::new()),
            themed: false,
            focus_search: false,
        }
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
        if let Err(e) = store::save_user_settings(&self.user) {
            self.log.push((Level::Warn, e.to_string()));
        }
    }

    pub fn run(&mut self, job: Job) {
        let dry_run = self.dry_run && !matches!(job, Job::SaveMachineSettings { .. } | Job::Scan { .. });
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
        let saving = match &job {
            Job::SaveMachineSettings { settings } => Some(settings.clone()),
            _ => None,
        };
        self.log.clear();
        self.last_report = None;
        let seq = self.runner.start(job, dry_run);
        self.running = Some(Running { seq, title, module, fraction: None, step: String::new(), dry_run, cancelling: false, uninstalling, scan_only, saving });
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
        if ids.is_empty() {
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
                    state.apply(result);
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
        if let Some((job, dry_run)) = self.queue.pop_front() {
            self.start(job, dry_run);
        }
    }

    fn nav(&mut self, ui: &mut egui::Ui, p: &Palette, module: Module, glyph: &str, label: &str) {
        let state = self.modules.get(&module);
        let busy = state.is_some_and(|s| s.scanning) || self.running.as_ref().is_some_and(|r| r.module == module);
        let badge = state.and_then(|s| pages::badge(self, module, s));
        if widgets::nav(ui, p, glyph, label, self.page == module, badge, busy).clicked() {
            self.page = module;
        }
    }

    fn sidebar(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            widgets::title(ui, p, product::NAME, 18.0);
        });
        ui.add_space(12.0);
        let entries = [
            (Module::Overview, icon::GAUGE, tr!(self, "Übersicht", "Overview")),
            (Module::Updates, icon::ARROWS_CLOCKWISE, "Updates"),
            (Module::Cleanup, icon::BROOM, tr!(self, "Bereinigung", "Cleanup")),
            (Module::Optimize, icon::SLIDERS_HORIZONTAL, tr!(self, "Optimierung", "Optimize")),
            (Module::Startup, icon::ROCKET_LAUNCH, tr!(self, "Autostart", "Startup")),
            (Module::Programs, icon::SQUARES_FOUR, tr!(self, "Programme", "Programs")),
            (Module::Security, icon::SHIELD_CHECK, tr!(self, "Sicherheit", "Security")),
            (Module::System, icon::DESKTOP_TOWER, "System"),
        ];
        for (module, glyph, label) in entries {
            self.nav(ui, p, module, glyph, label);
        }
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            let settings = tr!(self, "Einstellungen", "Settings");
            let history = tr!(self, "Verlauf", "History");
            self.nav(ui, p, Module::Settings, icon::GEAR_SIX, settings);
            self.nav(ui, p, Module::History, icon::CLOCK_COUNTER_CLOCKWISE, history);
        });
    }

    fn topbar(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.horizontal(|ui| {
            let title = match self.page {
                Module::Overview => tr!(self, "Übersicht", "Overview"),
                Module::Updates => "Updates",
                Module::Cleanup => tr!(self, "Bereinigung", "Cleanup"),
                Module::Optimize => tr!(self, "Optimierung", "Optimize"),
                Module::Startup => tr!(self, "Autostart", "Startup"),
                Module::Programs => tr!(self, "Programme", "Programs"),
                Module::Security => tr!(self, "Sicherheit", "Security"),
                Module::System => "System",
                Module::History => tr!(self, "Verlauf", "History"),
                Module::Settings => tr!(self, "Einstellungen", "Settings"),
            };
            ui.allocate_ui_with_layout(egui::vec2(200.0, 30.0), Layout::left_to_right(Align::Center), |ui| {
                widgets::title(ui, p, title, 20.0);
            });
            let hint = format!("{}  {}", icon::MAGNIFYING_GLASS, tr!(self, "Suchen (Strg+F)", "Search (Ctrl+F)"));
            let width = (ui.available_width() - 180.0).clamp(160.0, 420.0);
            let search = ui.add(egui::TextEdit::singleline(&mut self.search).hint_text(hint).desired_width(width).margin(egui::Margin::symmetric(10, 6)));
            if std::mem::take(&mut self.focus_search) {
                search.request_focus();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = tr!(self, "Probelauf", "Dry run");
                let help = tr!(
                    self,
                    "Zeigt nur, was passieren würde. Nichts wird geändert.",
                    "Only shows what would happen. Nothing is changed."
                );
                ui.label(RichText::new(label).color(if self.dry_run { p.signal } else { p.quiet }));
                if widgets::switch(ui, p, self.dry_run, true, label).on_hover_text(help).clicked() {
                    self.dry_run = !self.dry_run;
                }
            });
        });
    }

    fn statusbar(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if self.show_log && !self.log.is_empty() {
            let mut text: String = self.log.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join("\n");
            egui::ScrollArea::vertical().max_height(180.0).stick_to_bottom(true).show(ui, |ui| {
                let mut view = text.as_str();
                ui.add(egui::TextEdit::multiline(&mut view).desired_width(f32::INFINITY).font(egui::TextStyle::Small));
            });
            text.clear();
            ui.separator();
        }
        ui.horizontal(|ui| {
            let mut cancel = false;
            if let Some(r) = &self.running {
                ui.add(egui::Spinner::new().size(14.0).color(p.signal));
                let dry = if r.dry_run { tr!(self, " (Probelauf)", " (dry run)") } else { "" };
                ui.label(RichText::new(format!("{}{dry}", r.title)).font(theme::semi(13.0)));
                if let Some(f) = r.fraction {
                    ui.add(egui::ProgressBar::new(f).desired_width(160.0).fill(p.signal).show_percentage());
                }
                let step = if r.cancelling { tr!(self, "wird abgebrochen …", "cancelling …") } else { r.step.as_str() };
                ui.add(egui::Label::new(RichText::new(step).color(p.quiet)).truncate());
                cancel = !r.cancelling;
            } else if let Some((title, report)) = &self.last_report {
                let severity = pages::report_severity(report);
                let summary = pages::summary(self.lang, report);
                widgets::pill(ui, p, severity, &summary);
                ui.label(title);
                if ui.link(tr!(self, "Details im Verlauf", "Details in history")).clicked() {
                    self.page = Module::History;
                }
            } else {
                ui.label(RichText::new(tr!(self, "Bereit", "Ready")).color(p.quiet));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !self.log.is_empty() {
                    let label = if self.show_log { tr!(self, "Protokoll ausblenden", "Hide log") } else { tr!(self, "Protokoll", "Log") };
                    if ui.button(label).clicked() {
                        self.show_log = !self.show_log;
                    }
                }
                if cancel && ui.button(tr!(self, "Abbrechen", "Cancel")).clicked() {
                    self.queue.clear();
                    self.runner.cancel();
                    if let Some(r) = self.running.as_mut() {
                        r.cancelling = true;
                    }
                }
                ui.label(RichText::new(format!("v{}", product::VERSION)).color(p.quiet).small());
            });
        });
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(c) = &self.confirm else { return };
        let mut decided = None;
        let modal = egui::Modal::new(egui::Id::unique("confirm")).backdrop_color(p.veil).show(ctx, |ui| {
            ui.set_width(440.0);
            widgets::title(ui, p, &c.title, 17.0);
            ui.add_space(6.0);
            if self.dry_run {
                widgets::pill(ui, p, Severity::Good, tr!(self, "Probelauf: nichts wird geändert", "Dry run: nothing is changed"));
            }
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                for line in &c.lines {
                    ui.add(egui::Label::new(line).truncate());
                }
            });
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let ok = tr!(self, "Ausführen", "Run");
                let clicked = if c.danger && !self.dry_run {
                    ui.add(egui::Button::new(RichText::new(ok).color(p.crit)).fill(p.crit_soft)).clicked()
                } else {
                    widgets::primary(ui, p, ok, true).clicked()
                };
                if clicked {
                    decided = Some(true);
                }
                if ui.button(tr!(self, "Abbrechen", "Cancel")).clicked() {
                    decided = Some(false);
                }
            });
        });
        if modal.should_close() {
            decided.get_or_insert(false);
        }
        if let Some(yes) = decided
            && let Some(c) = self.confirm.take()
            && yes
        {
            for job in c.jobs {
                self.run(job);
            }
        }
    }

    pub fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if !self.themed {
            self.themed = true;
            theme::apply(&ctx, self.user.theme, self.user.accent);
            ctx.set_zoom_factor(f32::from(self.user.scale.clamp(80, 160)) / 100.0);
        }
        self.handle_messages();
        if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::F)) {
            self.focus_search = true;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F5)) && SCAN_MODULES.contains(&self.page) {
            self.scan(self.page);
        }
        let p = self.palette(ui);
        let margin = |x, y| egui::Margin::symmetric(x, y);
        egui::Panel::bottom("status")
            .frame(egui::Frame::new().fill(p.surface).inner_margin(margin(14, 6)))
            .show(ui, |ui| self.statusbar(ui, &p));
        egui::Panel::left("nav")
            .exact_size(212.0)
            .resizable(false)
            .frame(egui::Frame::new().fill(p.surface).inner_margin(margin(8, 8)))
            .show(ui, |ui| self.sidebar(ui, &p));
        egui::Panel::top("top")
            .frame(egui::Frame::new().fill(p.ground).inner_margin(margin(18, 12)))
            .show_separator_line(false)
            .show(ui, |ui| self.topbar(ui, &p));
        list::detail_panel(self, ui, &p);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.ground).inner_margin(margin(18, 4)))
            .show(ui, |ui| match self.page {
                Module::Overview => pages::overview(self, ui, &p),
                Module::History => pages::history(self, ui, &p),
                Module::Settings => pages::settings(self, ui, &p),
                module => list::page(self, ui, &p, module),
            });
        list::leftover_dialog(self, &ctx, &p);
        self.confirm_dialog(&ctx, &p);
        // Keep the live metrics moving only where they are visible.
        if matches!(self.page, Module::Overview | Module::System) {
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
