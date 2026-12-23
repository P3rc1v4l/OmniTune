//! Overview, history and settings.
use eframe::egui::{self, Align, Layout, RichText, Ui};
use egui_phosphor::regular as icon;
use omni_core::job::Job;
use omni_core::settings::{Accent, Frequency, NEVER_UNATTENDED, ThemeChoice};
use omni_core::util::{format_bytes, valid_time};
use omni_core::{Action, Item, Lang, Module, Report, Severity, Source, Status};

use omni_sys::system::Disk;

use super::theme::{Palette, accent_colors, semi};
use super::{App, Confirm, ModuleState, SCAN_MODULES, status_label, tr, widgets};

fn with_status(report: &Report, wanted: &[Status]) -> usize {
    report.outcomes.iter().filter(|o| wanted.contains(&o.status)).count()
}

/// Only a report in which everything asked for happened is good news.
pub fn report_severity(report: &Report) -> Severity {
    if report.failed() > 0 {
        Severity::Critical
    } else if report.reboot_required() || with_status(report, &[Status::Skipped, Status::Cancelled]) > 0 {
        Severity::Warn
    } else if with_status(report, &[Status::Planned]) > 0 {
        Severity::Neutral
    } else {
        Severity::Good
    }
}

pub fn summary(lang: Lang, report: &Report) -> String {
    let de = lang == Lang::De;
    let parts = [
        (with_status(report, &[Status::Done, Status::DoneRebootRequired]), "ok"),
        (with_status(report, &[Status::Planned]), if de { "geplant" } else { "planned" }),
        (with_status(report, &[Status::Skipped]), if de { "übersprungen" } else { "skipped" }),
        (with_status(report, &[Status::Cancelled]), if de { "abgebrochen" } else { "cancelled" }),
        (report.failed(), if de { "Fehler" } else { "failed" }),
    ];
    let shown: Vec<String> = parts.iter().filter(|(n, _)| *n > 0).map(|(n, label)| format!("{n} {label}")).collect();
    let mut s = if shown.is_empty() { "0 ok".to_string() } else { shown.join(", ") };
    if report.bytes_freed() > 0 {
        s = format!("{s} · {}", format_bytes(report.bytes_freed(), lang));
    }
    if report.reboot_required() {
        s = format!("{s} · {}", if lang == Lang::De { "Neustart nötig" } else { "restart needed" });
    }
    s
}

fn count(state: &ModuleState, f: impl Fn(&omni_core::Item) -> bool) -> usize {
    state.items().iter().filter(|i| f(i)).count()
}

/// Short figure shown next to a sidebar entry.
pub fn badge(_app: &App, module: Module, state: &ModuleState) -> Option<String> {
    let n = match module {
        Module::Updates => count(state, |i| i.actions.contains(&Action::Update)),
        Module::Optimize => count(state, |i| i.preselect && i.on == Some(false)),
        Module::Security | Module::System => count(state, |i| matches!(i.tag, Some((Severity::Warn | Severity::Critical, _)))),
        _ => 0,
    };
    (n > 0).then(|| n.to_string())
}

/// One line per module: what the last scan found.
fn finding(app: &App, module: Module, state: &ModuleState) -> (String, Severity) {
    let lang = app.lang;
    match module {
        Module::Updates => {
            let n = count(state, |i| i.actions.contains(&Action::Update));
            if n == 0 {
                (tr!(app, "Alles aktuell", "Everything up to date").into(), Severity::Good)
            } else {
                (format!("{n} {}", tr!(app, "Updates verfügbar", "updates available")), Severity::Warn)
            }
        }
        Module::Cleanup => {
            let bytes: u64 = state.items().iter().filter_map(|i| i.size).sum();
            (format!("{} {}", format_bytes(bytes, lang), tr!(app, "bereinigbar", "can be freed")), Severity::Neutral)
        }
        Module::Optimize => {
            let open = count(state, |i| i.preselect && i.on == Some(false));
            let on = count(state, |i| i.on == Some(true));
            (
                format!("{on} {} · {open} {}", tr!(app, "aktiv", "active"), tr!(app, "empfohlen offen", "recommended open")),
                if open > 0 { Severity::Warn } else { Severity::Good },
            )
        }
        Module::Startup => {
            let on = count(state, |i| i.on == Some(true));
            (format!("{on} {}", tr!(app, "Einträge aktiv", "entries enabled")), Severity::Neutral)
        }
        Module::Programs => (format!("{} {}", state.items().len(), tr!(app, "installiert", "installed")), Severity::Neutral),
        Module::Security => {
            let crit = count(state, |i| matches!(i.tag, Some((Severity::Critical, _))));
            let warn = count(state, |i| matches!(i.tag, Some((Severity::Warn, _))));
            if crit > 0 {
                (format!("{crit} {}", tr!(app, "kritische Punkte", "critical findings")), Severity::Critical)
            } else if warn > 0 {
                (format!("{warn} {}", tr!(app, "Hinweise", "warnings")), Severity::Warn)
            } else {
                (tr!(app, "Keine Auffälligkeiten", "No findings").into(), Severity::Good)
            }
        }
        _ => {
            let warn = count(state, |i| matches!(i.tag, Some((Severity::Warn | Severity::Critical, _))));
            if warn > 0 {
                (format!("{warn} {}", tr!(app, "Hinweise", "warnings")), Severity::Warn)
            } else {
                (tr!(app, "Zustand in Ordnung", "In good shape").into(), Severity::Good)
            }
        }
    }
}

fn metric(ui: &mut Ui, p: &Palette, label: &str, value: String, note: String, series: &[f32], max: f32) {
    widgets::card(p).show(ui, |ui| {
        ui.label(RichText::new(label).small().color(p.quiet));
        ui.label(RichText::new(value).font(semi(22.0)).color(p.ink));
        ui.add(egui::Label::new(RichText::new(note).small().color(p.quiet)).truncate());
        widgets::sparkline(ui, p, series, max, 34.0);
    });
}

/// The disk Windows is on; it need not be the first one.
fn system_disk<'a>(disks: &'a [Disk], windows: &std::path::Path) -> Option<&'a Disk> {
    let windows = windows.to_string_lossy();
    disks.iter().find(|d| windows.get(..2).is_some_and(|drive| d.name.eq_ignore_ascii_case(drive)))
}

/// Id and label of what the schedule may clean: the offered categories plus every stored id, so
/// that one missing from the scan can still be taken out.
fn schedule_choices(offered: &[Item], stored: &[String], lang: Lang) -> Vec<(String, String)> {
    let missing = if lang == Lang::De { "zurzeit nicht vorhanden" } else { "currently not present" };
    let mut out: Vec<(String, String)> = offered
        .iter()
        .filter(|i| !NEVER_UNATTENDED.contains(&i.id.as_str()))
        .map(|i| (i.id.clone(), i.title.get(lang).to_string()))
        .collect();
    for id in stored {
        if !out.iter().any(|(known, _)| known == id) {
            let label = if offered.is_empty() { id.clone() } else { format!("{id} ({missing})") };
            out.push((id.clone(), label));
        }
    }
    out
}

fn metrics_row(app: &App, ui: &mut Ui, p: &Palette) {
    let lang = app.lang;
    let Some(now) = app.metrics.last() else { return };
    let cpu: Vec<f32> = app.metrics.iter().map(|m| m.cpu).collect();
    let mem: Vec<f32> = app.metrics.iter().map(|m| if m.mem_total > 0 { m.mem_used as f32 / m.mem_total as f32 } else { 0.0 }).collect();
    let net: Vec<f32> = app.metrics.iter().map(|m| (m.net_down + m.net_up) as f32).collect();
    let system_disk = system_disk(&now.disks, &omni_sys::paths::windows_dir());
    ui.columns(4, |c| {
        metric(&mut c[0], p, "CPU", format!("{:.0} %", now.cpu), format!("{} {}", now.processes, tr!(app, "Prozesse", "processes")), &cpu, 100.0);
        metric(
            &mut c[1],
            p,
            tr!(app, "Arbeitsspeicher", "Memory"),
            format!("{:.0} %", mem.last().copied().unwrap_or(0.0) * 100.0),
            format!("{} / {}", format_bytes(now.mem_used, lang), format_bytes(now.mem_total, lang)),
            &mem,
            1.0,
        );
        let (value, note, used) = system_disk.map_or_else(
            || ("–".to_string(), String::new(), 0.0),
            |d| {
                let used = if d.total > 0 { 1.0 - d.free as f32 / d.total as f32 } else { 0.0 };
                (
                    format!("{:.0} %", used * 100.0),
                    format!("{} {} {}", d.name, format_bytes(d.free, lang), tr!(app, "frei", "free")),
                    used,
                )
            },
        );
        widgets::card(p).show(&mut c[2], |ui| {
            ui.label(RichText::new(tr!(app, "Systemlaufwerk", "System drive")).small().color(p.quiet));
            ui.label(RichText::new(value).font(semi(22.0)).color(p.ink));
            ui.label(RichText::new(note).small().color(p.quiet));
            ui.add_space(14.0);
            widgets::meter(ui, p, used, if used > 0.9 { p.crit } else { p.signal });
            ui.add_space(14.0);
        });
        let top = net.iter().copied().fold(64.0 * 1024.0, f32::max);
        metric(
            &mut c[3],
            p,
            tr!(app, "Netzwerk", "Network"),
            format!("{}/s", format_bytes(now.net_down, lang)),
            format!("{} {}/s", tr!(app, "hoch", "up"), format_bytes(now.net_up, lang)),
            &net,
            top,
        );
    });
}

/// Everything that is preselected across modules, for the one click "optimise" button.
fn recommended(app: &App) -> (Vec<String>, Vec<Job>) {
    let mut lines = Vec::new();
    let mut jobs = Vec::new();
    let lang = app.lang;
    let mut add = |module: Module, action: Action, make: fn(Vec<String>) -> Job| {
        let Some(state) = app.modules.get(&module) else { return };
        let picked: Vec<&omni_core::Item> = state
            .items()
            .iter()
            .filter(|i| i.preselect && i.actions.contains(&action))
            .collect();
        if picked.is_empty() {
            return;
        }
        for i in &picked {
            lines.push(format!("{} · {}", super::list::action_label(lang, action), i.title.get(lang)));
        }
        jobs.push(make(picked.iter().map(|i| i.id.clone()).collect()));
    };
    add(Module::Updates, Action::Update, |ids| Job::Update { ids });
    add(Module::Cleanup, Action::Clean, |ids| Job::Clean { ids });
    add(Module::Optimize, Action::Apply, |ids| Job::ApplyTweaks { ids });
    (lines, jobs)
}

pub fn overview(app: &mut App, ui: &mut Ui, p: &Palette) {
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        metrics_row(app, ui, p);
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            let scanning = app.modules.values().any(|m| m.scanning);
            let all = format!("{}  {}", icon::MAGNIFYING_GLASS, tr!(app, "Alles prüfen", "Scan everything"));
            if widgets::primary(ui, p, &all, !scanning).clicked() {
                for m in SCAN_MODULES {
                    app.scan(m);
                }
            }
            let (lines, jobs) = recommended(app);
            let label = format!("{} ({})", tr!(app, "Empfohlenes ausführen", "Run recommended"), lines.len());
            if widgets::button(ui, &label, !jobs.is_empty() && !scanning && app.running.is_none()).clicked() {
                app.confirm = Some(Confirm {
                    title: tr!(app, "System optimieren", "Optimise system").into(),
                    lines,
                    jobs,
                    danger: true,
                });
            }
        });
        ui.add_space(10.0);
        let modules = [
            (Module::Updates, icon::ARROWS_CLOCKWISE, "Updates"),
            (Module::Cleanup, icon::BROOM, tr!(app, "Bereinigung", "Cleanup")),
            (Module::Optimize, icon::SLIDERS_HORIZONTAL, tr!(app, "Windows-Einstellungen", "Windows settings")),
            (Module::Security, icon::SHIELD_CHECK, tr!(app, "Sicherheit", "Security")),
            (Module::Startup, icon::ROCKET_LAUNCH, tr!(app, "Autostart", "Startup")),
            (Module::Programs, icon::SQUARES_FOUR, tr!(app, "Programme", "Programs")),
            (Module::System, icon::DESKTOP_TOWER, "System"),
        ];
        for (module, glyph, label) in modules {
            widgets::card(p).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(glyph).size(20.0).color(p.signal));
                    ui.allocate_ui_with_layout(egui::vec2(190.0, 22.0), Layout::left_to_right(Align::Center), |ui| {
                        ui.set_min_width(190.0);
                        ui.label(RichText::new(label).font(semi(14.0)).color(p.ink));
                    });
                    match app.modules.get(&module) {
                        Some(s) if s.scanning => {
                            ui.add(egui::Spinner::new().size(14.0).color(p.signal));
                            widgets::quiet(ui, p, tr!(app, "wird geprüft …", "scanning …"));
                        }
                        Some(s) if s.result.is_some() => {
                            let (text, severity) = finding(app, module, s);
                            widgets::pill(ui, p, severity, &text);
                        }
                        _ => widgets::quiet(ui, p, tr!(app, "noch nicht geprüft", "not scanned yet")),
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button(tr!(app, "Öffnen", "Open")).clicked() {
                            app.page = module;
                        }
                    });
                });
            });
        }
        if let Some(last) = app.history.first() {
            ui.add_space(8.0);
            let text = format!("{}: {} · {}", tr!(app, "Zuletzt", "Last run"), last.title.get(app.lang), last.when);
            widgets::quiet(ui, p, text);
        }
    });
}

fn entry_text(app: &App, e: &omni_sys::history::Entry) -> String {
    let lang = app.lang;
    let mut out = format!("{} · {}{}\n\n", e.when, e.title.get(lang), if e.dry_run { " (Probelauf / dry run)" } else { "" });
    for o in &e.report.outcomes {
        out.push_str(&format!("[{}] {}: {}\n", status_label(lang, o.status).0, o.title.get(lang), o.message.get(lang)));
    }
    if !e.log.is_empty() {
        out.push('\n');
        for (level, text) in &e.log {
            out.push_str(&format!("{level:?}  {}\n", text.get(lang)));
        }
    }
    out
}

pub fn history(app: &mut App, ui: &mut Ui, p: &Palette) {
    if app.history.is_empty() {
        widgets::quiet(ui, p, tr!(app, "Noch keine Vorgänge.", "No operations yet."));
        return;
    }
    let needle = app.search.trim().to_lowercase();
    let lang = app.lang;
    egui::Panel::left("history-list").default_size(260.0).show(ui, |ui| {
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for (i, e) in app.history.iter().enumerate() {
                if !needle.is_empty() && !entry_text(app, e).to_lowercase().contains(&needle) {
                    continue;
                }
                let severity = report_severity(&e.report);
                let text = format!("{}\n{}", e.title.get(lang), e.when);
                let text = RichText::new(text).color(match severity {
                    Severity::Critical | Severity::Warn => p.severity(severity).0,
                    _ => p.ink,
                });
                if ui.selectable_label(app.history_index == i, text).clicked() {
                    app.history_index = i;
                }
            }
        });
    });
    let Some(entry) = app.history.get(app.history_index) else { return };
    let text = entry_text(app, entry);
    egui::CentralPanel::default().show(ui, |ui| {
        if ui.button(format!("{}  {}", icon::COPY, tr!(app, "Alles kopieren", "Copy all"))).clicked() {
            ui.ctx().copy_text(text.clone());
        }
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let mut view = text.as_str();
            ui.add(egui::TextEdit::multiline(&mut view).desired_width(f32::INFINITY));
        });
    });
}

fn section(ui: &mut Ui, p: &Palette, title: &str, body: impl FnOnce(&mut Ui)) {
    widgets::card(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        widgets::title(ui, p, title, 15.0);
        ui.add_space(4.0);
        body(ui);
    });
    ui.add_space(6.0);
}

fn source_name(s: Source) -> &'static str {
    match s {
        Source::Winget => "winget",
        Source::Chocolatey => "Chocolatey",
        Source::WindowsUpdate => "Windows Update",
        Source::Store => "Microsoft Store",
        Source::Office => "Microsoft 365",
        Source::Defender => "Defender",
        Source::Nvidia => "NVIDIA",
        Source::Vendor => "ASUS / Dell / HP / Lenovo",
        Source::SelfUpdater => "App-Updater",
        Source::OmniTune => "OmniTune",
    }
}

pub fn settings(app: &mut App, ui: &mut Ui, p: &Palette) {
    let changed = serde_json::to_string(&app.machine).ok() != serde_json::to_string(&app.saved_machine).ok();
    if changed {
        ui.horizontal(|ui| {
            if widgets::primary(ui, p, tr!(app, "Speichern", "Save"), app.running.is_none()).clicked() {
                app.save_machine(app.machine.clone());
            }
            if ui.button(tr!(app, "Verwerfen", "Discard")).clicked() {
                app.machine = app.saved_machine.clone();
            }
            widgets::quiet(ui, p, tr!(app, "Ungespeicherte Änderungen (Administratorrechte nötig).", "Unsaved changes (needs administrator rights)."));
        });
    }
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let mut user = app.user.clone();
        let mut machine = app.machine.clone();
        section(ui, p, tr!(app, "Darstellung", "Appearance"), |ui| {
            ui.horizontal(|ui| {
                ui.label(tr!(app, "Design", "Theme"));
                for (choice, label) in [
                    (ThemeChoice::System, tr!(app, "System", "System")),
                    (ThemeChoice::Light, tr!(app, "Hell", "Light")),
                    (ThemeChoice::Dark, tr!(app, "Dunkel", "Dark")),
                ] {
                    ui.selectable_value(&mut user.theme, choice, label);
                }
            });
            ui.horizontal(|ui| {
                ui.label(tr!(app, "Akzentfarbe", "Accent colour"));
                for accent in [Accent::Jade, Accent::Blue, Accent::Violet, Accent::Amber, Accent::Rose] {
                    let color = accent_colors(accent, p.dark).0;
                    let (rect, r) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
                    let name = format!("{accent:?}");
                    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, user.accent == accent, &name));
                    ui.painter().circle_filled(rect.center(), 9.0, color);
                    if user.accent == accent || r.has_focus() {
                        ui.painter().circle_stroke(rect.center(), 11.5, egui::Stroke::new(2.0, p.ink));
                    }
                    if r.on_hover_text(name.clone()).clicked() {
                        user.accent = accent;
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label(tr!(app, "Sprache", "Language"));
                ui.selectable_value(&mut user.language, None, tr!(app, "wie Windows", "as Windows"));
                ui.selectable_value(&mut user.language, Some(Lang::De), "Deutsch");
                ui.selectable_value(&mut user.language, Some(Lang::En), "English");
            });
            ui.horizontal(|ui| {
                ui.label(tr!(app, "Größe", "Scale"));
                for scale in [90u16, 100, 115, 130, 150] {
                    ui.selectable_value(&mut user.scale, scale, format!("{scale} %"));
                }
            });
        });
        section(ui, p, tr!(app, "Update-Quellen", "Update sources"), |ui| {
            ui.horizontal_wrapped(|ui| {
                for s in [
                    Source::Winget, Source::Chocolatey, Source::WindowsUpdate, Source::Store, Source::Office,
                    Source::Defender, Source::Nvidia, Source::Vendor, Source::SelfUpdater, Source::OmniTune,
                ] {
                    let mut on = !machine.disabled_sources.contains(&s);
                    if ui.checkbox(&mut on, source_name(s)).changed() {
                        machine.disabled_sources.retain(|x| *x != s);
                        if !on {
                            machine.disabled_sources.push(s);
                        }
                    }
                }
            });
            ui.checkbox(&mut machine.winget_include_unknown, tr!(app, "winget: auch Programme mit unbekannter Version", "winget: include apps with unknown version"));
            ui.checkbox(&mut machine.nvidia_studio, tr!(app, "NVIDIA Studio-Treiber statt Game Ready", "NVIDIA Studio driver instead of Game Ready"));
        });
        section(ui, p, tr!(app, "Absicherung vor Updates", "Safety before updates"), |ui| {
            ui.checkbox(&mut machine.restore_point, tr!(app, "Wiederherstellungspunkt vor Updates und Einstellungen", "Restore point before updates and settings"));
            ui.checkbox(&mut machine.backup_drivers, tr!(app, "Grafiktreiber vorher sichern", "Back up the graphics driver first"));
            ui.horizontal(|ui| {
                ui.label(tr!(app, "Kein Update unter Akku", "No updates below battery"));
                ui.add(egui::DragValue::new(&mut machine.min_battery_percent).range(0..=100).suffix(" %"));
                ui.label(tr!(app, "oder freiem Speicher unter", "or free space below"));
                ui.add(egui::DragValue::new(&mut machine.min_free_space_gb).range(0..=1000).suffix(" GB"));
            });
        });
        section(ui, p, tr!(app, "Geplante Wartung", "Scheduled maintenance"), |ui| {
            let s = &mut machine.schedule;
            ui.horizontal(|ui| {
                for (f, label) in [
                    (Frequency::Off, tr!(app, "Aus", "Off")),
                    (Frequency::Daily, tr!(app, "Täglich", "Daily")),
                    (Frequency::Weekly, tr!(app, "Wöchentlich", "Weekly")),
                    (Frequency::Monthly, tr!(app, "Monatlich", "Monthly")),
                ] {
                    ui.selectable_value(&mut s.frequency, f, label);
                }
            });
            if s.frequency != Frequency::Off {
                ui.horizontal(|ui| {
                    ui.label(tr!(app, "Uhrzeit", "Time"));
                    ui.add(egui::TextEdit::singleline(&mut s.time).desired_width(60.0).char_limit(5));
                    if !valid_time(&s.time) {
                        widgets::pill(ui, p, Severity::Warn, "HH:MM");
                    }
                    if s.frequency == Frequency::Weekly {
                        let days = if app.lang == Lang::De { ["Mo", "Di", "Mi", "Do", "Fr", "Sa", "So"] } else { ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"] };
                        for (i, d) in days.iter().enumerate() {
                            ui.selectable_value(&mut s.weekday, i as u8, *d);
                        }
                    }
                    if s.frequency == Frequency::Monthly {
                        ui.label(tr!(app, "am Tag", "on day"));
                        ui.add(egui::DragValue::new(&mut s.day_of_month).range(1..=28));
                    }
                });
                ui.checkbox(&mut s.install_updates, tr!(app, "Updates installieren", "Install updates"));
                ui.checkbox(&mut s.wake, tr!(app, "PC dafür aufwecken", "Wake the PC for it"));
                ui.label(tr!(app, "Dabei bereinigen:", "Also clean:"));
                let scanned = app.modules.get(&Module::Cleanup).and_then(|m| m.result.as_ref());
                let offered = scanned.map_or(&[][..], |r| &r.items);
                ui.horizontal_wrapped(|ui| {
                    for (id, label) in schedule_choices(offered, &s.cleanup, app.lang) {
                        let mut on = s.cleanup.contains(&id);
                        if ui.checkbox(&mut on, label).changed() {
                            s.cleanup.retain(|x| *x != id);
                            if on {
                                s.cleanup.push(id);
                            }
                        }
                    }
                });
                widgets::quiet(ui, p, tr!(app, "Papierkorb und Windows.old werden nie unbeaufsichtigt gelöscht.", "The recycle bin and Windows.old are never deleted unattended."));
                if scanned.is_none() && ui.button(tr!(app, "Kategorien laden", "Load categories")).clicked() {
                    app.scan(Module::Cleanup);
                }
            }
        });
        section(ui, p, tr!(app, "Verlauf", "History"), |ui| {
            ui.horizontal(|ui| {
                ui.label(tr!(app, "Einträge aufbewahren", "Keep entries for"));
                ui.add(egui::DragValue::new(&mut machine.log_retention_days).range(7..=3650).suffix(tr!(app, " Tage", " days")));
            });
        });
        if !app.machine.excluded.is_empty() {
            section(ui, p, tr!(app, "Ausgeschlossene Updates", "Excluded updates"), |ui| {
                for id in &app.machine.excluded {
                    ui.horizontal(|ui| {
                        if ui.button(icon::X).on_hover_text(tr!(app, "Wieder anbieten", "Include again")).clicked() {
                            machine.excluded.retain(|x| x != id);
                        }
                        ui.label(id);
                    });
                }
            });
        }
        section(ui, p, tr!(app, "Start und Info", "Start and about"), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(tr!(app, "Startseite", "Start page"));
                for (m, label) in [
                    (Module::Overview, tr!(app, "Übersicht", "Overview")),
                    (Module::Updates, "Updates"),
                    (Module::Cleanup, tr!(app, "Bereinigung", "Cleanup")),
                    (Module::Optimize, tr!(app, "Optimierung", "Optimize")),
                ] {
                    ui.selectable_value(&mut user.start_page, m, label);
                }
            });
            widgets::quiet(ui, p, format!("{} {} · © Luka Kalinka, ALERION Studios", omni_core::product::NAME, omni_core::product::VERSION));
            ui.hyperlink_to(tr!(app, "Quelltext und Hilfe auf GitHub", "Source and help on GitHub"), format!("https://github.com/{}", omni_core::product::REPO));
        });

        if user.theme != app.user.theme
            || user.accent != app.user.accent
            || user.language != app.user.language
            || user.scale != app.user.scale
            || user.start_page != app.user.start_page
        {
            app.user = user;
            app.save_user();
        }
        // Machine settings need administrator rights: change locally, save explicitly.
        app.machine = machine;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use omni_core::Text;

    fn report(states: &[Status]) -> Report {
        let mut r = Report::default();
        states.iter().for_each(|s| r.push(Text::raw("x"), *s, Text::default()));
        r
    }

    #[test]
    fn skipped_cancelled_and_planned_are_not_ok() {
        use Status::{Cancelled, Done, Failed, Planned, Skipped};
        let r = report(&[Done, Skipped, Cancelled, Planned, Failed]);
        assert_eq!(summary(Lang::De, &r), "1 ok, 1 geplant, 1 übersprungen, 1 abgebrochen, 1 Fehler");
        assert_eq!(report_severity(&r), Severity::Critical);
        assert_eq!(summary(Lang::En, &report(&[Skipped])), "1 skipped");
        assert_eq!(report_severity(&report(&[Done, Skipped])), Severity::Warn);
        assert_eq!(report_severity(&report(&[Cancelled])), Severity::Warn);
        assert_eq!(report_severity(&report(&[Planned])), Severity::Neutral);
        assert_eq!(report_severity(&report(&[Done])), Severity::Good);
    }

    #[test]
    fn system_disk_is_the_one_with_windows() {
        let disk = |name: &str| Disk { name: name.into(), total: 1, free: 0 };
        let disks = [disk("C:"), disk("E:")];
        let find = |p: &str| system_disk(&disks, std::path::Path::new(p)).map(|d| d.name.as_str());
        assert_eq!(find(r"e:\Windows"), Some("E:"));
        assert_eq!(find(r"X:\Windows"), None);
    }

    #[test]
    fn stored_schedule_ids_stay_visible() {
        let item = |id: &str| Item { id: id.into(), title: Text::raw(id.to_uppercase()), ..Item::default() };
        let ids = |offered: &[Item], stored: &[&str]| -> Vec<String> {
            let stored: Vec<String> = stored.iter().map(|s| s.to_string()).collect();
            schedule_choices(offered, &stored, Lang::En).into_iter().map(|c| c.0).collect()
        };
        assert_eq!(ids(&[item("a"), item("windows-old"), item("recycle-bin")], &["a", "gone"]), ["a", "gone"]);
        assert_eq!(ids(&[], &["gone"]), ["gone"]);
    }
}
