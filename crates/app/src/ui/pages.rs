//! History and what several pages show: summaries, findings and live figures.
use eframe::egui::{self, RichText, Ui};
use egui_phosphor::regular as icon;
use omni_core::util::format_bytes;
use omni_core::{Action, Lang, Module, Report, Severity, Status};

use omni_sys::system::Disk;

use super::theme::{Palette, semi};
use super::{App, ModuleState, status_label, tr, widgets};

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
pub fn badge(module: Module, state: &ModuleState) -> Option<String> {
    let n = match module {
        Module::Updates => count(state, |i| i.actions.contains(&Action::Update)),
        Module::Optimize => count(state, |i| i.preselect && i.on == Some(false)),
        Module::Security | Module::System => count(state, |i| matches!(i.tag, Some((Severity::Warn | Severity::Critical, _)))),
        _ => 0,
    };
    (n > 0).then(|| n.to_string())
}

/// One line per module: what the last scan found.
pub fn finding(app: &App, module: Module, state: &ModuleState) -> (String, Severity) {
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

pub fn metrics_row(app: &App, ui: &mut Ui, p: &Palette) {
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
    widgets::title(ui, p, tr!(app, "Verlauf", "History"), 21.0);
    widgets::quiet(ui, p, tr!(app, "Alles, was OmniTune getan hat, mit Ergebnis und Protokoll.", "Everything OmniTune has done, with result and log."));
    let hint = tr!(app, "Verlauf filtern", "Filter history");
    ui.add(egui::TextEdit::singleline(&mut app.filter).hint_text(hint).desired_width(260.0));
    ui.add_space(6.0);
    let needle = app.filter.trim().to_lowercase();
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
}
