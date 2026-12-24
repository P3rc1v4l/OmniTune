//! The start page: how the PC is doing, what to do next, and what the program has done so far.
use eframe::egui::{self, Align, Layout, RichText, Ui};
use egui_phosphor::regular as icon;
use omni_core::job::Job;
use omni_core::settings::{Frequency, Goal, Hidden};
use omni_core::util::format_bytes;
use omni_core::{Action, Item, Module, Report, Severity, Status, product};

use super::settings::Tab;
use super::theme::{Palette, semi};
use super::{App, Confirm, SCAN_MODULES, pages, shell, tr, widgets};

/// The areas the health figure counts.
pub const AREAS: [Module; 5] = [Module::Updates, Module::Cleanup, Module::Optimize, Module::Security, Module::System];

/// Below this, leftover files are not worth mentioning.
const CLEANUP_WORTH: u64 = 200 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Health {
    Good,
    Attention,
    /// Not scanned yet, or only an old result.
    Unknown,
}

/// What a hidden recommendation remembers: a newer version or a new finding is a new key.
fn key(item: &Item) -> String {
    if !item.to.is_empty() {
        return format!("{}@{}", item.id, item.to);
    }
    // Leftover data counts as new once it has about doubled.
    match item.size.filter(|b| *b > 0) {
        Some(bytes) => format!("{}@{}", item.id, bytes.ilog2()),
        None => item.id.clone(),
    }
}

fn is_hidden(app: &App, module: Module, key: &str) -> bool {
    app.user.hidden.iter().any(|h| h.module == module && h.keys.iter().any(|k| k == key))
}

fn critical(item: &Item) -> bool {
    matches!(item.tag, Some((Severity::Critical, _)))
}

fn picked(app: &App, module: Module, action: Action) -> Vec<&Item> {
    app.modules.get(&module).filter(|s| s.stale.is_none()).map_or_else(Vec::new, |s| {
        s.items()
            .iter()
            .filter(|i| i.preselect && i.actions.contains(&action) && !is_hidden(app, module, &key(i)))
            .collect()
    })
}

fn flagged(app: &App, module: Module) -> Vec<&Item> {
    app.modules.get(&module).filter(|s| s.stale.is_none()).map_or_else(Vec::new, |s| {
        s.items()
            .iter()
            .filter(|i| matches!(i.tag, Some((Severity::Warn | Severity::Critical, _))))
            // Critical findings cannot be hidden.
            .filter(|i| critical(i) || !is_hidden(app, module, &key(i)))
            .collect()
    })
}

fn size_of(items: &[&Item]) -> u64 {
    items.iter().filter_map(|i| i.size).sum()
}

pub fn health(app: &App, module: Module) -> Health {
    let Some(state) = app.modules.get(&module).filter(|s| s.result.is_some() && s.stale.is_none()) else {
        return Health::Unknown;
    };
    let open = match module {
        Module::Updates => !picked(app, module, Action::Update).is_empty(),
        Module::Cleanup => size_of(&picked(app, module, Action::Clean)) >= CLEANUP_WORTH,
        Module::Optimize => !picked(app, module, Action::Apply).is_empty(),
        _ => !flagged(app, module).is_empty(),
    };
    // What was found counts even while the rest is still being checked; "fine" needs everything.
    if open {
        Health::Attention
    } else if state.scanning || state.partial || state.incomplete(module) {
        Health::Unknown
    } else {
        Health::Good
    }
}

pub struct Recommendation {
    pub module: Module,
    pub title: String,
    /// Why it matters, in one plain sentence.
    pub why: String,
    /// What can be said about undoing it.
    pub undo: String,
    pub severity: Severity,
    /// Empty: there is only something to look at.
    pub jobs: Vec<Job>,
    pub lines: Vec<String>,
    /// What hiding it remembers.
    pub keys: Vec<String>,
}

fn lines(app: &App, action: Action, items: &[&Item]) -> Vec<String> {
    let label = super::list::action_label(app.lang, action);
    items.iter().map(|i| format!("{label} · {}", i.title.get(app.lang))).collect()
}

fn keys(items: &[&Item]) -> Vec<String> {
    items.iter().map(|i| key(i)).collect()
}

fn ids(items: &[&Item]) -> Vec<String> {
    items.iter().map(|i| i.id.clone()).collect()
}

/// Which areas come first for someone with these goals.
fn order(goals: &[Goal]) -> Vec<Module> {
    let mut out = Vec::new();
    for goal in goals {
        out.extend(match goal {
            Goal::Gaming => [Module::Updates, Module::System, Module::Optimize].as_slice(),
            Goal::Privacy => &[Module::Optimize, Module::Security],
            Goal::Storage => &[Module::Cleanup, Module::Programs],
            Goal::Work => &[Module::Security, Module::Updates, Module::Startup],
        });
    }
    out.extend([Module::Security, Module::Updates, Module::Cleanup, Module::Optimize, Module::System, Module::Startup, Module::Settings]);
    let mut seen = Vec::new();
    out.retain(|m| !seen.contains(m) && {
        seen.push(*m);
        true
    });
    out
}

pub fn recommendations(app: &App) -> Vec<Recommendation> {
    let lang = app.lang;
    let mut out = Vec::new();

    let security = flagged(app, Module::Security);
    if !security.is_empty() {
        let urgent = security.iter().any(|i| critical(i));
        out.push(Recommendation {
            module: Module::Security,
            title: counted(security.len(), tr!(app, "Sicherheitshinweis prüfen", "security finding to check"), tr!(app, "Sicherheitshinweise prüfen", "security findings to check")),
            why: security[0].title.get(lang).to_string(),
            undo: tr!(app, "Nur ansehen", "Look only").into(),
            severity: if urgent { Severity::Critical } else { Severity::Warn },
            jobs: Vec::new(),
            lines: Vec::new(),
            keys: keys(&security),
        });
    }

    let updates = picked(app, Module::Updates, Action::Update);
    if !updates.is_empty() {
        out.push(Recommendation {
            module: Module::Updates,
            title: counted(updates.len(), tr!(app, "Update installieren", "update to install"), tr!(app, "Updates installieren", "updates to install")),
            why: tr!(app, "Schließt Sicherheitslücken und behebt Fehler in Programmen und Treibern.", "Closes security holes and fixes bugs in apps and drivers.").into(),
            undo: if app.saved_machine.restore_point {
                tr!(app, "Vorher Wiederherstellungspunkt", "Restore point first")
            } else {
                tr!(app, "Ohne Wiederherstellungspunkt (abgeschaltet)", "No restore point (switched off)")
            }
            .into(),
            severity: Severity::Warn,
            lines: lines(app, Action::Update, &updates),
            jobs: vec![Job::Update { ids: ids(&updates) }],
            keys: keys(&updates),
        });
    }

    let cleanup = picked(app, Module::Cleanup, Action::Clean);
    let bytes = size_of(&cleanup);
    if bytes >= CLEANUP_WORTH {
        out.push(Recommendation {
            module: Module::Cleanup,
            title: format!("{} {}", format_bytes(bytes, lang), tr!(app, "Speicherplatz freigeben", "of space to free")),
            why: tr!(app, "Temporäre Dateien und Zwischenspeicher, die neu angelegt werden, wenn sie gebraucht werden.", "Temporary files and caches that are rebuilt when needed.").into(),
            undo: tr!(app, "Endgültig gelöscht", "Deleted for good").into(),
            severity: Severity::Neutral,
            lines: lines(app, Action::Clean, &cleanup),
            jobs: vec![Job::Clean { ids: ids(&cleanup) }],
            keys: keys(&cleanup),
        });
    }

    let tweaks = picked(app, Module::Optimize, Action::Apply);
    if !tweaks.is_empty() {
        out.push(Recommendation {
            module: Module::Optimize,
            title: counted(tweaks.len(), tr!(app, "Windows-Einstellung verbessern", "Windows setting to improve"), tr!(app, "Windows-Einstellungen verbessern", "Windows settings to improve")),
            why: tr!(app, "Weniger Werbung und Datensammeln, weniger Ablenkung, bessere Vorgaben für Spiele und Alltag.", "Less advertising and tracking, fewer distractions, better defaults for games and daily use.").into(),
            undo: tr!(app, "Jederzeit zurücknehmbar", "Can be undone any time").into(),
            severity: Severity::Neutral,
            lines: lines(app, Action::Apply, &tweaks),
            jobs: vec![Job::ApplyTweaks { ids: ids(&tweaks) }],
            keys: keys(&tweaks),
        });
    }

    let system = flagged(app, Module::System);
    if !system.is_empty() {
        out.push(Recommendation {
            module: Module::System,
            title: counted(system.len(), tr!(app, "Punkt bremst deinen PC", "thing holds your PC back"), tr!(app, "Punkte bremsen deinen PC", "things hold your PC back")),
            why: system.iter().take(3).map(|i| i.title.get(lang)).collect::<Vec<_>>().join(" · "),
            undo: tr!(app, "Mit Anleitung", "With instructions").into(),
            severity: Severity::Warn,
            jobs: Vec::new(),
            lines: Vec::new(),
            keys: keys(&system),
        });
    }

    let enabled: Vec<&Item> = app
        .modules
        .get(&Module::Startup)
        .filter(|s| s.stale.is_none())
        .map_or_else(Vec::new, |s| s.items().iter().filter(|i| i.on == Some(true)).collect());
    let startup = enabled.len();
    // Hidden until another program adds itself.
    if startup > 8 && enabled.iter().any(|i| !is_hidden(app, Module::Startup, &key(i))) {
        out.push(Recommendation {
            module: Module::Startup,
            title: format!("{startup} {}", tr!(app, "Programme starten mit Windows", "programs start with Windows")),
            why: tr!(app, "Jedes davon verlängert den Start. Schalte ab, was du nicht sofort brauchst.", "Each one slows the start. Switch off what you do not need right away.").into(),
            undo: tr!(app, "Wieder einschaltbar", "Can be switched on again").into(),
            severity: Severity::Neutral,
            jobs: Vec::new(),
            lines: Vec::new(),
            keys: keys(&enabled),
        });
    }

    if app.saved_machine.schedule.frequency == Frequency::Off && !is_hidden(app, Module::Settings, "schedule") {
        out.push(Recommendation {
            module: Module::Settings,
            title: tr!(app, "Automatische Wartung einschalten", "Turn on scheduled maintenance").into(),
            why: tr!(app, "OmniTune installiert Updates dann von selbst. Was dabei gelöscht wird, wählst du aus.", "OmniTune then installs updates by itself. What it deletes is your choice.").into(),
            undo: tr!(app, "Jederzeit abschaltbar", "Can be turned off any time").into(),
            severity: Severity::Neutral,
            jobs: Vec::new(),
            lines: Vec::new(),
            keys: vec!["schedule".into()],
        });
    }

    let order = order(&app.user.goals);
    out.sort_by_key(|r| (r.severity != Severity::Critical, order.iter().position(|m| *m == r.module)));
    out
}

/// "1 update", "3 updates".
fn counted(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Remembers what the recommendation is made of, so it stays away until something is new.
pub fn hide(app: &mut App, module: Module, keys: &[String]) {
    let entry = match app.user.hidden.iter().position(|h| h.module == module) {
        Some(i) => &mut app.user.hidden[i],
        None => {
            app.user.hidden.push(Hidden { module, keys: Vec::new() });
            app.user.hidden.last_mut().expect("just added")
        }
    };
    for k in keys {
        if !entry.keys.contains(k) {
            entry.keys.push(k.clone());
        }
    }
    app.save_user();
}

fn ask(app: &mut App, title: String, lines: Vec<String>, jobs: Vec<Job>) {
    let danger = jobs.iter().any(|j| matches!(j, Job::Clean { .. }));
    app.confirm = Some(Confirm { title, lines, jobs, danger });
}

fn go(app: &mut App, module: Module) {
    if module == Module::Settings {
        app.settings_tab = Tab::Maintenance;
    }
    app.open(module);
}

fn hero(app: &mut App, ui: &mut Ui, p: &Palette, found: &[Recommendation]) {
    let states: Vec<Health> = AREAS.iter().map(|m| health(app, *m)).collect();
    let good = states.iter().filter(|h| **h == Health::Good).count();
    let attention = states.iter().filter(|h| **h == Health::Attention).count();
    let scanning = SCAN_MODULES.iter().filter(|m| app.modules.get(m).is_some_and(|s| s.scanning)).count();
    let known = good + attention;
    widgets::card(p).inner_margin(egui::Margin::same(20)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let color = if attention == 0 && known == AREAS.len() { p.good } else { p.signal };
            widgets::ring(ui, p, good as f32 / AREAS.len() as f32, color, &format!("{good}/{}", AREAS.len()), 104.0);
            ui.add_space(14.0);
            ui.vertical(|ui| {
                ui.add_space(10.0);
                let headline = if scanning > 0 {
                    tr!(app, "Dein PC wird geprüft …", "Checking your PC …").to_string()
                } else if known < AREAS.len() {
                    tr!(app, "Noch nicht alles geprüft", "Not everything checked yet").to_string()
                } else if attention == 0 {
                    tr!(app, "Dein PC ist in gutem Zustand", "Your PC is in good shape").to_string()
                } else if attention == 1 {
                    tr!(app, "Ein Bereich braucht Aufmerksamkeit", "One area needs attention").to_string()
                } else {
                    format!("{attention} {}", tr!(app, "Bereiche brauchen Aufmerksamkeit", "areas need attention"))
                };
                ui.label(RichText::new(headline).font(semi(21.0)).color(p.ink));
                let note = if scanning > 0 {
                    format!("{} {} {}", SCAN_MODULES.len() - scanning, tr!(app, "von", "of"), SCAN_MODULES.len())
                        + tr!(app, " Prüfungen fertig. Du kannst schon loslegen.", " checks done. You can start already.")
                } else {
                    format!("{good} {} {} {}", tr!(app, "von", "of"), AREAS.len(), tr!(app, "Bereichen in Ordnung.", "areas are fine."))
                };
                widgets::quiet(ui, p, note);
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    let jobs: Vec<Job> = found.iter().flat_map(|r| r.jobs.clone()).collect();
                    let lines: Vec<String> = found.iter().flat_map(|r| r.lines.clone()).collect();
                    let label = format!("{}  {} ({})", icon::SPARKLE, tr!(app, "Alles Empfohlene ausführen", "Do everything recommended"), lines.len());
                    if widgets::primary(ui, p, &label, !jobs.is_empty() && app.running.is_none()).clicked() {
                        ask(app, tr!(app, "PC optimieren", "Optimise PC").into(), lines, jobs);
                    }
                    let again = format!("{}  {}", icon::ARROWS_CLOCKWISE, tr!(app, "Neu prüfen", "Check again"));
                    if widgets::button(ui, &again, scanning == 0).clicked() {
                        for m in SCAN_MODULES {
                            app.scan(m);
                        }
                    }
                });
            });
        });
    });
}

fn recommendation(app: &mut App, ui: &mut Ui, p: &Palette, r: &Recommendation) {
    widgets::card(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let (color, back) = match r.severity {
                Severity::Neutral => (p.signal, p.signal_soft),
                s => p.severity(s),
            };
            let (rect, _) = ui.allocate_exact_size(egui::vec2(40.0, 40.0), egui::Sense::hover());
            ui.painter().rect_filled(rect, egui::CornerRadius::same(10), back);
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, shell::module_icon(r.module), egui::FontId::proportional(21.0), color);
            ui.add_space(6.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !r.jobs.is_empty() && widgets::primary(ui, p, tr!(app, "Ausführen", "Run"), app.running.is_none()).clicked() {
                    ask(app, r.title.clone(), r.lines.clone(), r.jobs.clone());
                }
                if ui.button(tr!(app, "Ansehen", "Look")).clicked() {
                    go(app, r.module);
                }
                let help = tr!(app, "Ausblenden, bis etwas Neues dazukommt", "Hide until something new turns up");
                if r.severity != Severity::Critical && ui.button(icon::EYE_SLASH).on_hover_text(help).clicked() {
                    hide(app, r.module, &r.keys);
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add(egui::Label::new(RichText::new(&r.title).font(semi(14.5)).color(p.ink)).truncate());
                    ui.add(egui::Label::new(RichText::new(&r.why).color(p.ink2)).wrap());
                    ui.label(RichText::new(&r.undo).small().color(p.quiet));
                });
            });
        });
    });
}

fn area(app: &mut App, ui: &mut Ui, p: &Palette, module: Module) {
    let response = widgets::card(p)
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(shell::module_icon(module)).size(18.0).color(p.signal));
                ui.add(egui::Label::new(RichText::new(shell::module_label(app, module)).font(semi(13.5)).color(p.ink)).truncate().selectable(false));
            });
            match app.modules.get(&module) {
                Some(s) if s.scanning && (s.result.is_none() || s.stale.is_some()) => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(12.0).color(p.signal));
                        widgets::quiet(ui, p, tr!(app, "wird geprüft …", "checking …"));
                    });
                }
                Some(s) if s.stale.is_some() => {
                    let at = s.stale.unwrap_or(0);
                    widgets::quiet(ui, p, format!("{} {}", tr!(app, "Stand", "As of"), app.age(at)));
                }
                Some(s) if s.partial && health(app, module) != Health::Attention => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(12.0).color(p.signal));
                        widgets::quiet(ui, p, tr!(app, "wird geprüft …", "checking …"));
                    });
                }
                Some(s) if s.incomplete(module) && health(app, module) != Health::Attention => {
                    widgets::pill(ui, p, Severity::Warn, tr!(app, "nicht vollständig geprüft", "not fully checked"));
                }
                Some(s) if s.result.is_some() => {
                    let (text, severity) = pages::finding(app, module, s);
                    widgets::pill(ui, p, severity, &text);
                }
                _ => widgets::quiet(ui, p, tr!(app, "noch nicht geprüft", "not checked yet")),
            }
        })
        .response;
    let click = ui.interact(response.rect, ui.scope_id().with(("area", module)), egui::Sense::click());
    click.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, shell::module_label(app, module)));
    if click.hovered() || click.has_focus() {
        ui.painter().rect_stroke(response.rect, egui::CornerRadius::same(14), egui::Stroke::new(1.0, p.signal), egui::StrokeKind::Inside);
    }
    if click.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        go(app, module);
    }
}

/// What the jobs just started have done, in numbers.
fn result_card(app: &mut App, ui: &mut Ui, p: &Palette) {
    if app.running.is_some() || !app.queue.is_empty() || app.batch.is_empty() {
        return;
    }
    let done = |s: Status| matches!(s, Status::Done | Status::DoneRebootRequired);
    let count = |module: Module| app.batch.iter().filter(|b| b.module == module).flat_map(|b| &b.report.outcomes).filter(|o| done(o.status)).count();
    let failed: Vec<String> = app
        .batch
        .iter()
        .flat_map(|b| &b.report.outcomes)
        .filter(|o| o.status == Status::Failed)
        .map(|o| format!("{}: {}", o.title.get(app.lang), o.message.get(app.lang)))
        .collect();
    let bytes: u64 = app.batch.iter().map(|b| b.report.bytes_freed()).sum();
    let reboot = app.batch.iter().any(|b| b.report.reboot_required());
    let mut all = Report::default();
    app.batch.iter().for_each(|b| all.outcomes.extend(b.report.outcomes.iter().cloned()));
    let severity = pages::report_severity(&all);
    let skipped = all.outcomes.iter().filter(|o| o.status == Status::Skipped).count();
    let cancelled = all.outcomes.iter().filter(|o| o.status == Status::Cancelled).count();
    let dry = app.batch.iter().all(|b| b.dry_run);
    let mut facts = Vec::new();
    for (n, label) in [
        (count(Module::Updates), tr!(app, "Updates installiert", "Updates installed")),
        (count(Module::Optimize), tr!(app, "Einstellungen geändert", "Settings changed")),
        (count(Module::Programs), tr!(app, "Programme bearbeitet", "Apps processed")),
        (count(Module::Startup), tr!(app, "Autostart geändert", "Startup changed")),
    ] {
        if n > 0 {
            facts.push(format!("{label}: {n}"));
        }
    }
    if bytes > 0 {
        facts.push(format!("{} {}", format_bytes(bytes, app.lang), tr!(app, "freigeräumt", "freed")));
    }
    if reboot {
        facts.push(tr!(app, "Neustart nötig", "restart needed").to_string());
    }
    for (n, label) in [(skipped, tr!(app, "Übersprungen", "Skipped")), (cancelled, tr!(app, "Abgebrochen", "Cancelled"))] {
        if n > 0 {
            facts.push(format!("{label}: {n}"));
        }
    }
    let mut dismiss = false;
    let color = match severity {
        Severity::Critical => p.crit,
        Severity::Warn => p.warn,
        _ => p.good,
    };
    widgets::card(p).stroke(egui::Stroke::new(1.0, color)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let title = if dry {
            tr!(app, "Probelauf fertig, nichts wurde geändert", "Dry run done, nothing was changed").to_string()
        } else if !failed.is_empty() {
            format!("{}: {}", tr!(app, "Fehlgeschlagen", "Failed"), failed.len())
        } else if skipped + cancelled > 0 {
            tr!(app, "Nicht alles erledigt", "Not everything was done").to_string()
        } else {
            tr!(app, "Fertig", "Done").to_string()
        };
        widgets::title(ui, p, &title, 17.0);
        if !facts.is_empty() {
            ui.add(egui::Label::new(RichText::new(facts.join("  ·  ")).color(p.ink)).wrap());
        }
        for line in failed.iter().take(5) {
            ui.add(egui::Label::new(RichText::new(line).color(p.crit)).wrap());
        }
        if reboot && !dry && app.restart_at.is_none() {
            ui.horizontal_wrapped(|ui| {
                if ui.button(tr!(app, "Jetzt neu starten", "Restart now")).clicked() {
                    app.plan_restart(60);
                }
                ui.label(tr!(app, "oder um", "or at"));
                ui.add(egui::TextEdit::singleline(&mut app.restart_time).desired_width(60.0).char_limit(5));
                let seconds = omni_sys::restart::seconds_until_today(&app.restart_time);
                if widgets::button(ui, tr!(app, "Neustart planen", "Plan restart"), seconds.is_some()).clicked()
                    && let Some(seconds) = seconds
                {
                    app.plan_restart(seconds);
                }
            });
            widgets::quiet(ui, p, tr!(app, "Vorher nicht gespeicherte Arbeit sichern.", "Save unsaved work first."));
        }
        ui.horizontal(|ui| {
            if ui.button(tr!(app, "Details im Verlauf", "Details in history")).clicked() {
                app.open(Module::History);
            }
            dismiss = ui.button(tr!(app, "Ausblenden", "Dismiss")).clicked();
        });
    });
    if dismiss {
        app.batch.clear();
    }
    ui.add_space(10.0);
}

/// A planned restart stays visible, also after the program was closed and opened again.
fn restart_card(app: &mut App, ui: &mut Ui, p: &Palette) {
    let Some(at) = app.restart_at else { return };
    let left = at.saturating_sub(crate::cache::now());
    if left == 0 {
        return;
    }
    widgets::card(p).fill(p.signal_soft).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            let minutes = left.div_ceil(60);
            let span = match (minutes / 60, minutes % 60) {
                (0, m) => format!("{m} min"),
                (h, m) => format!("{h} h {m} min"),
            };
            let text = if app.lang == omni_core::Lang::De {
                format!("Neustart in {span} geplant.")
            } else {
                format!("Restart planned in {span}.")
            };
            ui.label(RichText::new(text).font(semi(14.0)).color(p.ink));
            if ui.button(tr!(app, "Neustart abbrechen", "Cancel restart")).clicked() {
                app.cancel_restart();
            }
        });
    });
    ui.add_space(10.0);
}

/// Shown once after an update.
const NEWS: [(&str, &str); 4] = [
    ("Empfehlungen lassen sich ausblenden, bis etwas Neues dazukommt.", "Recommendations can be hidden until something new turns up."),
    ("Neustart nach Updates sofort oder zur Wunschzeit.", "Restart after updates now or at a time of your choice."),
    ("Auf Wunsch ein Hinweis beim Anmelden, wenn Updates da sind (Einstellungen, Wartung).", "If you like, a note at sign-in when updates are waiting (Settings, Maintenance)."),
    ("Einstellungen sichern und wieder einlesen (Einstellungen, Daten).", "Export and import settings (Settings, Data)."),
];

fn news_card(app: &mut App, ui: &mut Ui, p: &Palette) {
    if app.user.seen_version == product::VERSION {
        return;
    }
    widgets::card(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        widgets::title(ui, p, &format!("{} {}", tr!(app, "Neu in Version", "New in version"), product::VERSION), 15.0);
        for (de, en) in NEWS {
            let line = if app.lang == omni_core::Lang::De { de } else { en };
            ui.add(egui::Label::new(RichText::new(format!("•  {line}")).color(p.ink2)).wrap());
        }
        if ui.button(tr!(app, "Verstanden", "Got it")).clicked() {
            app.user.seen_version = product::VERSION.into();
            app.save_user();
        }
    });
    ui.add_space(10.0);
}

/// What the program has done for this PC, from the history.
fn totals(app: &App) -> (u64, usize) {
    let done = |s: Status| matches!(s, Status::Done | Status::DoneRebootRequired);
    let real = app.history.iter().filter(|e| !e.dry_run);
    let bytes = real.clone().map(|e| e.report.bytes_freed()).sum();
    let actions = real.map(|e| e.report.outcomes.iter().filter(|o| done(o.status)).count()).sum();
    (bytes, actions)
}

pub fn page(app: &mut App, ui: &mut Ui, p: &Palette) {
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.set_max_width(ui.available_width().min(1000.0));
        restart_card(app, ui, p);
        result_card(app, ui, p);
        news_card(app, ui, p);
        let found = recommendations(app);
        hero(app, ui, p, &found);
        ui.add_space(14.0);
        widgets::title(ui, p, tr!(app, "Deine nächsten Schritte", "Your next steps"), 15.0);
        ui.add_space(4.0);
        if found.is_empty() {
            let checking = AREAS.iter().any(|m| health(app, *m) == Health::Unknown);
            let text = if checking {
                tr!(app, "Die Empfehlungen erscheinen, sobald die Prüfungen fertig sind.", "Recommendations appear as soon as the checks are done.")
            } else {
                tr!(app, "Nichts zu tun. Alles Empfohlene ist erledigt.", "Nothing to do. Everything recommended is done.")
            };
            widgets::quiet(ui, p, text);
        }
        for r in &found {
            recommendation(app, ui, p, r);
        }
        ui.add_space(14.0);
        widgets::title(ui, p, tr!(app, "Bereiche", "Areas"), 15.0);
        ui.add_space(4.0);
        let modules = [Module::Updates, Module::Cleanup, Module::Optimize, Module::Startup, Module::Security, Module::System];
        for row in modules.chunks(3) {
            ui.columns(3, |columns| {
                for (column, module) in columns.iter_mut().zip(row) {
                    area(app, column, p, *module);
                }
            });
        }
        ui.add_space(14.0);
        widgets::title(ui, p, tr!(app, "Gerade jetzt", "Right now"), 15.0);
        ui.add_space(4.0);
        pages::metrics_row(app, ui, p);
        let (bytes, actions) = totals(app);
        if actions > 0 {
            ui.add_space(8.0);
            let text = if app.lang == omni_core::Lang::De {
                format!("Bisher für dich erledigt: {actions} Aktionen, {} freigeräumt.", format_bytes(bytes, app.lang))
            } else {
                format!("Done for you so far: {actions} actions, {} freed.", format_bytes(bytes, app.lang))
            };
            widgets::quiet(ui, p, text);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goals_move_their_areas_to_the_front() {
        assert_eq!(order(&[Goal::Storage])[..2], [Module::Cleanup, Module::Programs]);
        assert_eq!(order(&[])[0], Module::Security);
        let all = order(&[Goal::Gaming, Goal::Privacy]);
        assert_eq!(all.iter().filter(|m| **m == Module::Optimize).count(), 1);
    }
}
