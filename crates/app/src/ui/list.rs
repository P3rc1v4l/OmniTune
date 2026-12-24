//! The list page every module shares, its detail column and the leftover dialog.
use eframe::egui::{self, Align, CornerRadius, Layout, RichText, Sense, Ui, vec2};
use egui_phosphor::regular as icon;
use omni_core::job::{Job, Maintenance, ScanKind};
use omni_core::settings::Density;
use omni_core::util::format_bytes;
use omni_core::{Action, Item, Lang, Module};

use super::theme::{Palette, semi};
use super::{App, shell, tr, widgets};

fn row_height(app: &App) -> f32 {
    if app.user.density == Density::Compact { 28.0 } else { 34.0 }
}

pub fn action_label(lang: Lang, a: Action) -> &'static str {
    let de = lang == Lang::De;
    match a {
        Action::Update => "Update",
        Action::Exclude => if de { "Ausschließen" } else { "Exclude" },
        Action::Include => if de { "Wieder anbieten" } else { "Include again" },
        Action::Clean => if de { "Bereinigen" } else { "Clean" },
        Action::Uninstall => if de { "Deinstallieren" } else { "Uninstall" },
        Action::Reinstall => if de { "Neu installieren" } else { "Reinstall" },
        Action::Remove => if de { "Entfernen" } else { "Remove" },
        Action::Enable => if de { "Aktivieren" } else { "Enable" },
        Action::Disable => if de { "Deaktivieren" } else { "Disable" },
        Action::Apply => if de { "Anwenden" } else { "Apply" },
        Action::Revert => if de { "Zurücknehmen" } else { "Revert" },
    }
}

/// The batch action of a module, if rows can be ticked there.
fn bulk(module: Module) -> Option<Action> {
    match module {
        Module::Updates => Some(Action::Update),
        Module::Cleanup => Some(Action::Clean),
        Module::Programs => Some(Action::Uninstall),
        Module::Optimize => Some(Action::Apply),
        _ => None,
    }
}

fn matches(item: &Item, lang: Lang, needle: &str) -> bool {
    needle.is_empty()
        || [&item.title, &item.subtitle, &item.group].iter().any(|t| t.get(lang).to_lowercase().contains(needle))
        || item.id.to_lowercase().contains(needle)
}

/// What this page does for the user, in one sentence.
fn purpose(app: &App, module: Module) -> &'static str {
    match module {
        Module::Updates => tr!(app, "Hält Programme, Windows und Treiber aktuell. Angehakt ist, was wir empfehlen.", "Keeps apps, Windows and drivers current. What we recommend is ticked."),
        Module::Cleanup => tr!(app, "Gibt Speicherplatz frei. Gelöscht wird nur, was du angehakt hast.", "Frees disk space. Only what you tick is deleted."),
        Module::Optimize => tr!(app, "Stellt Windows auf Datenschutz, Ruhe und Tempo ein. Alles lässt sich zurücknehmen.", "Sets Windows up for privacy, calm and speed. Everything can be undone."),
        Module::Startup => tr!(app, "Bestimmt, was mit Windows startet. Weniger Einträge, schnellerer Start.", "Decides what starts with Windows. Fewer entries, faster start."),
        Module::Programs => tr!(app, "Alle installierten Programme: entfernen, neu installieren, Reste beseitigen.", "All installed apps: remove, reinstall, clear leftovers."),
        Module::Security => tr!(app, "Prüft den Schutz dieses PCs und startet Virensuche und Reparatur.", "Checks how this PC is protected and runs scans and repairs."),
        _ => tr!(app, "Zeigt, was deinen PC bremst, und pflegt Laufwerk und Netzwerk.", "Shows what slows your PC down and looks after drive and network."),
    }
}

/// Tabs or the page name on the left, the filter on the right: one row for both.
fn header(app: &mut App, ui: &mut Ui, p: &Palette, module: Module) {
    ui.horizontal(|ui| {
        if !shell::tabs(app, ui, p) {
            let title = ui.label(RichText::new(shell::module_label(app, module)).font(semi(16.0)).color(p.ink));
            title.on_hover_text(purpose(app, module));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if !app.filter.is_empty() && ui.button(icon::X).on_hover_text(tr!(app, "Filter leeren", "Clear filter")).clicked() {
                app.filter.clear();
            }
            let hint = format!("{}  {}", icon::FUNNEL_SIMPLE, tr!(app, "Diese Liste filtern", "Filter this list"));
            ui.add(egui::TextEdit::singleline(&mut app.filter).hint_text(hint).desired_width(200.0));
        });
    });
    ui.add_space(4.0);
}

/// The width of the name column: from the row alone, so every description starts at the same place.
fn name_width(row: f32) -> f32 {
    (row * 0.32).clamp(140.0, 320.0)
}

enum Row {
    Group(String, usize),
    Item(usize),
}

fn rows(items: &[Item], lang: Lang, needle: &str) -> Vec<Row> {
    let mut groups: Vec<(&str, Vec<usize>)> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        if !matches(item, lang, needle) {
            continue;
        }
        let group = item.group.get(lang);
        match groups.iter_mut().find(|g| g.0 == group) {
            Some(g) => g.1.push(i),
            None => groups.push((group, vec![i])),
        }
    }
    let mut out = Vec::new();
    for (name, members) in groups {
        if !name.is_empty() {
            out.push(Row::Group(name.to_string(), members.len()));
        }
        out.extend(members.into_iter().map(Row::Item));
    }
    out
}

fn toolbar(app: &mut App, ui: &mut Ui, p: &Palette, module: Module) {
    let busy = app.running.is_some();
    let stale = app.is_stale(module);
    let expert = app.user.expert;
    let scanning = app.state(module).scanning;
    ui.horizontal_wrapped(|ui| {
        let scan = format!("{}  {}", icon::ARROWS_CLOCKWISE, tr!(app, "Prüfen", "Scan"));
        if widgets::button(ui, &scan, !scanning).clicked() {
            app.scan(module);
        }
        // Without administrator rights these three only see a part.
        if matches!(module, Module::Security | Module::Startup | Module::Cleanup) && !app.runner.elevated() {
            let label = format!("{}  {}", icon::SHIELD, tr!(app, "Als Administrator prüfen", "Scan as administrator"));
            let help = tr!(app, "Zeigt auch, was nur ein Administrator lesen darf. Ändert nichts.", "Also shows what only an administrator may read. Changes nothing.");
            if widgets::button(ui, &label, !busy).on_hover_text(help).clicked() {
                app.run(Job::Scan { module });
            }
        }
        if let Some(action) = bulk(module).filter(|_| !stale) {
            let ids = app.ticked(module, action);
            let size: u64 = app
                .modules
                .get(&module)
                .map_or(0, |s| s.items().iter().filter(|i| ids.contains(&i.id)).filter_map(|i| i.size).sum());
            let mut label = format!("{} ({})", action_label(app.lang, action), ids.len());
            if module == Module::Cleanup && size > 0 {
                label = format!("{label} · {}", format_bytes(size, app.lang));
            }
            if widgets::primary(ui, p, &label, !ids.is_empty()).clicked() {
                app.act(module, action, ids.clone());
            }
            if module == Module::Optimize {
                let revert = app.ticked(module, Action::Revert);
                let label = format!("{} ({})", action_label(app.lang, Action::Revert), revert.len());
                if widgets::button(ui, &label, !revert.is_empty()).clicked() {
                    app.act(module, Action::Revert, revert);
                }
            }
            if module == Module::Optimize {
                let changed = app.state(module).items().iter().any(|i| i.changed);
                let help = tr!(app, "Stellt alles wieder her, was OmniTune geändert hat.", "Restores everything OmniTune has changed.");
                if widgets::button(ui, tr!(app, "Alles zurücknehmen", "Undo all"), changed && !busy).on_hover_text(help).clicked() {
                    app.confirm_undo_all();
                }
            }
            if ui.button(tr!(app, "Empfohlene", "Recommended")).clicked() {
                let state = app.state(module);
                state.selected = state.items().iter().filter(|i| i.preselect && i.selectable).map(|i| i.id.clone()).collect();
            }
            if ui.button(tr!(app, "Keine", "None")).clicked() {
                app.state(module).selected.clear();
            }
        }
        if stale {
            return;
        }
        match module {
            Module::Security => {
                let scans = [
                    (ScanKind::DefenderQuick, tr!(app, "Schnellscan", "Quick scan")),
                    (ScanKind::DefenderFull, tr!(app, "Vollständiger Scan", "Full scan")),
                    (ScanKind::Mrt, "MRT"),
                    (ScanKind::Sfc, tr!(app, "Systemdateien prüfen", "Check system files")),
                    (ScanKind::DismCheck, tr!(app, "Abbild prüfen", "Check image")),
                    (ScanKind::DismRepair, tr!(app, "Abbild reparieren", "Repair image")),
                ];
                for (kind, label) in scans.into_iter().take(if expert { 6 } else { 2 }) {
                    let mut button = widgets::button(ui, label, !busy);
                    if kind == ScanKind::DismRepair {
                        button = button.on_hover_text(tr!(
                            app,
                            "Dauert lange und kann nach dem Start nicht abgebrochen werden.",
                            "Takes long and cannot be cancelled once started."
                        ));
                    }
                    if button.clicked() {
                        app.run(Job::SecurityScan { kind });
                    }
                }
            }
            Module::System => {
                let tasks = [
                    (Maintenance::RestorePoint, tr!(app, "Wiederherstellungspunkt", "Restore point")),
                    (Maintenance::Trim, tr!(app, "SSD optimieren (TRIM)", "Optimize SSD (TRIM)")),
                    (Maintenance::FlushDns, tr!(app, "DNS-Cache leeren", "Flush DNS cache")),
                    (Maintenance::NetworkTest, tr!(app, "Netzwerk testen", "Test network")),
                ];
                for (task, label) in tasks {
                    let mut button = widgets::button(ui, label, !busy);
                    if task == Maintenance::NetworkTest {
                        button = button.on_hover_text(tr!(
                            app,
                            "Misst mit je zehn Pings an Cloudflare (1.1.1.1) und Google (8.8.8.8).",
                            "Sends ten pings each to Cloudflare (1.1.1.1) and Google (8.8.8.8)."
                        ));
                    }
                    if button.clicked() {
                        app.run(Job::Maintain { task });
                        // The measured values are only in the log and the history.
                        app.show_log |= task == Maintenance::NetworkTest;
                    }
                }
            }
            _ => {}
        }
    });
    if module == Module::Startup && !stale && expert {
        ui.horizontal(|ui| {
            let name = tr!(app, "Name", "Name");
            let path = tr!(app, "Pfad zur .exe oder .lnk", "Path to .exe or .lnk");
            ui.add(egui::TextEdit::singleline(&mut app.add_startup.0).hint_text(name).desired_width(140.0));
            ui.add(egui::TextEdit::singleline(&mut app.add_startup.1).hint_text(path).desired_width(300.0));
            let ready = !app.add_startup.0.trim().is_empty() && !app.add_startup.1.trim().is_empty();
            if widgets::button(ui, tr!(app, "Hinzufügen", "Add"), ready).clicked() {
                let (name, path) = std::mem::take(&mut app.add_startup);
                app.run(Job::AddStartup { name: name.trim().into(), path: path.trim().trim_matches('"').into() });
            }
        });
    }
}

fn row(app: &mut App, ui: &mut Ui, p: &Palette, module: Module, index: usize) {
    let lang = app.lang;
    let busy = app.running.is_some() || app.is_stale(module);
    let height = row_height(app);
    let Some(state) = app.modules.get(&module) else { return };
    let Some(item) = state.items().get(index).cloned() else { return };
    let ticked = state.selected.contains(&item.id);
    let focused = state.focused.as_deref() == Some(item.id.as_str());

    // Everything in the row is tied to the item, not to its position: an open menu or a held click
    // must not move on to another item when the list changes.
    let id = ui.make_persistent_id(("row", module, &item.id));
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, item.title.get(lang)));
    let fill = if focused {
        p.signal_soft
    } else if response.hovered() || response.has_focus() {
        p.surface
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect.shrink2(vec2(0.0, 1.0)), CornerRadius::same(4), fill);

    let mut toggle_tick = false;
    let mut chosen: Option<Action> = None;
    let mut child = ui.new_child(egui::UiBuilder::new().scope_id(id.with("content")).max_rect(rect.shrink2(vec2(10.0, 2.0))).layout(Layout::left_to_right(Align::Center)));
    if let Some(on) = item.on {
        // Toggle rows: startup entries and tweaks.
        let next = if on {
            if module == Module::Startup { Action::Disable } else { Action::Revert }
        } else if module == Module::Startup {
            Action::Enable
        } else {
            Action::Apply
        };
        if module == Module::Optimize {
            let mut t = ticked;
            if child.checkbox(&mut t, "").changed() {
                toggle_tick = true;
            }
        }
        let allowed = item.actions.contains(&next) && !busy;
        if widgets::switch(&mut child, p, on, allowed, item.title.get(lang)).clicked() {
            chosen = Some(next);
        }
    } else if item.selectable {
        let mut t = ticked;
        if child.checkbox(&mut t, "").changed() {
            toggle_tick = true;
        }
    }
    child.add_space(4.0);
    child.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if let Some(size) = item.size {
            ui.label(RichText::new(format_bytes(size, lang)).color(p.ink2));
        }
        if !item.to.is_empty() {
            ui.label(RichText::new(&item.to).color(p.ink));
            ui.label(RichText::new(icon::ARROW_RIGHT).color(p.quiet));
        }
        if !item.from.is_empty() {
            ui.label(RichText::new(&item.from).color(p.quiet));
        }
        if let Some((severity, text)) = &item.tag {
            widgets::pill(ui, p, *severity, text.get(lang));
        }
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let width = name_width(rect.width()).min(ui.available_width());
            ui.allocate_ui_with_layout(vec2(width, ui.available_height()), Layout::left_to_right(Align::Center), |ui| {
                ui.set_min_width(width);
                ui.add(egui::Label::new(RichText::new(item.title.get(lang)).color(p.ink)).truncate().selectable(false));
            });
            if ui.available_width() > 60.0 {
                ui.add(egui::Label::new(RichText::new(item.subtitle.get(lang)).color(p.quiet)).truncate().selectable(false));
            }
        });
    });

    response.context_menu(|ui| {
        for &a in &item.actions {
            if ui.add_enabled(!busy, egui::Button::new(action_label(lang, a))).clicked() {
                chosen = Some(a);
                ui.close();
            }
        }
        if ui.button(tr!(app, "Name kopieren", "Copy name")).clicked() {
            ui.ctx().copy_text(item.title.get(lang).to_string());
            ui.close();
        }
    });
    let state = app.state(module);
    if toggle_tick && !state.selected.remove(&item.id) {
        state.selected.insert(item.id.clone());
    }
    if response.clicked() || response.secondary_clicked() {
        state.focused = Some(item.id.clone());
    }
    if let Some(a) = chosen {
        app.act(module, a, vec![item.id]);
    }
}

pub fn page(app: &mut App, ui: &mut Ui, p: &Palette, module: Module) {
    let state = app.state(module);
    // Also when the result is only the one remembered from an earlier start.
    if state.result.is_none() || (state.stale.is_some() && state.generation == 0) {
        app.scan(module);
    }
    header(app, ui, p, module);
    toolbar(app, ui, p, module);
    ui.horizontal(|ui| {
        let state = app.modules.get(&module);
        let scanning = state.is_some_and(|s| s.scanning);
        let stale = state.and_then(|s| s.stale);
        if scanning {
            ui.add(egui::Spinner::new().size(12.0).color(p.signal));
        }
        if let Some(at) = stale {
            let text = format!(
                "{} {}. {}",
                tr!(app, "Stand", "As of"),
                app.age(at),
                tr!(app, "Wird neu geprüft, bis dahin nur Ansicht.", "Checking again, view only until then.")
            );
            widgets::quiet(ui, p, text);
        } else if scanning {
            widgets::quiet(ui, p, tr!(app, "Wird neu geprüft …", "Rescanning …"));
        }
    });
    let lang = app.lang;
    let height = row_height(app);
    let (name, description) = (tr!(app, "Name", "Name"), tr!(app, "Beschreibung", "Description"));
    let needle = app.filter.trim().to_lowercase();
    let state = app.state(module);
    let Some(result) = &state.result else {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            ui.add(egui::Spinner::new().size(28.0).color(p.signal));
            ui.label(tr!(app, "Wird geprüft …", "Scanning …"));
        });
        return;
    };
    for (severity, note) in &result.notes {
        widgets::pill(ui, p, *severity, note.get(lang));
    }
    let rows = rows(&result.items, lang, &needle);
    if rows.is_empty() {
        let (partial, incomplete) = (state.partial, state.incomplete(module));
        ui.add_space(30.0);
        ui.vertical_centered(|ui| {
            let text = if needle.is_empty() && partial {
                tr!(app, "Bisher nichts gefunden, die Prüfung läuft noch.", "Nothing found yet, still checking.")
            } else if needle.is_empty() && incomplete {
                tr!(app, "Nichts gefunden, aber nicht alles konnte geprüft werden.", "Nothing found, but not everything could be checked.")
            } else if needle.is_empty() {
                tr!(app, "Nichts zu tun.", "Nothing to do.")
            } else {
                tr!(app, "Keine Treffer.", "No matches.")
            };
            widgets::quiet(ui, p, text);
        });
        return;
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    // Column titles, aligned with what the rows below show.
    let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    let left = head.left()
        + match module {
            Module::Optimize => 94.0,
            Module::Startup => 64.0,
            m if bulk(m).is_some() => 50.0,
            _ => 14.0,
        };
    let font = egui::FontId::proportional(12.0);
    ui.painter().text(egui::pos2(left, head.center().y), egui::Align2::LEFT_CENTER, name, font.clone(), p.quiet);
    let second = left + name_width(head.width()) + 8.0;
    // Narrow rows leave the description out, so its title goes too.
    if head.right() - second > 200.0 {
        ui.painter().text(egui::pos2(second, head.center().y), egui::Align2::LEFT_CENTER, description, font, p.quiet);
    }
    ui.painter().hline(head.x_range(), head.bottom(), egui::Stroke::new(1.0, p.line));
    egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, height, rows.len(), |ui, range| {
        for r in &rows[range] {
            match r {
                Row::Group(name, count) => {
                    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
                    ui.painter().text(
                        rect.left_bottom() + vec2(10.0, -6.0),
                        egui::Align2::LEFT_BOTTOM,
                        format!("{name}  ·  {count}"),
                        semi(12.5),
                        p.quiet,
                    );
                }
                Row::Item(i) => row(app, ui, p, module, *i),
            }
        }
    });
}

pub fn detail_panel(app: &mut App, ui: &mut Ui, p: &Palette) {
    // A narrow window keeps the list; every action is in the row's menu as well.
    if ui.ctx().content_rect().width() < 760.0 {
        return;
    }
    let module = app.page;
    let Some(item) = app.modules.get(&module).and_then(|s| {
        let id = s.focused.as_deref()?;
        s.items().iter().find(|i| i.id == id).cloned()
    }) else {
        return;
    };
    let lang = app.lang;
    let busy = app.running.is_some() || app.is_stale(module);
    let mut chosen = None;
    let mut close = false;
    egui::Panel::right("detail")
        .default_size(290.0)
        .resizable(true)
        .frame(egui::Frame::new().fill(p.surface).inner_margin(egui::Margin::same(16)))
        .show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    close = ui.button(icon::X).on_hover_text(tr!(app, "Schließen", "Close")).clicked();
                });
                ui.add(egui::Label::new(RichText::new(item.title.get(lang)).font(semi(17.0)).color(p.ink)).wrap());
                if let Some((severity, text)) = &item.tag {
                    widgets::pill(ui, p, *severity, text.get(lang));
                }
                ui.add_space(6.0);
                widgets::quiet(ui, p, item.subtitle.get(lang));
                ui.add_space(10.0);
                for (label, value) in &item.details {
                    ui.label(RichText::new(label.get(lang)).small().color(p.quiet));
                    ui.add(egui::Label::new(RichText::new(value.get(lang)).color(p.ink)).wrap());
                    ui.add_space(6.0);
                }
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    for &a in &item.actions {
                        if widgets::button(ui, action_label(lang, a), !busy).clicked() {
                            chosen = Some(a);
                        }
                    }
                });
            });
        });
    if close {
        app.state(module).focused = None;
    }
    if let Some(a) = chosen {
        app.act(module, a, vec![item.id]);
    }
}

pub fn leftover_dialog(app: &mut App, ctx: &egui::Context, p: &Palette) {
    let lang = app.lang;
    // Stay out of the way until the search found something.
    let Some(l) = app.leftovers.as_mut().filter(|l| l.result.is_some()) else { return };
    let mut decided = None;
    let modal = egui::Modal::new(egui::Id::unique("leftovers")).backdrop_color(p.veil).show(ctx, |ui| {
        ui.set_width(560.0);
        widgets::title(ui, p, if lang == Lang::De { "Reste entfernen" } else { "Remove leftovers" }, 17.0);
        match &l.result {
            None => {
                ui.add(egui::Spinner::new().color(p.signal));
            }
            Some(r) => {
                // Whole sentences: wrapped text instead of a one line pill.
                for (severity, note) in &r.notes {
                    ui.add(egui::Label::new(RichText::new(note.get(lang)).color(p.severity(*severity).0)).wrap());
                }
                if r.items.is_empty() && r.notes.is_empty() {
                    widgets::quiet(ui, p, if lang == Lang::De { "Keine Reste gefunden." } else { "No leftovers found." });
                }
                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    for item in &r.items {
                        let mut on = l.selected.contains(&item.id);
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut on, "").changed() && !l.selected.remove(&item.id) {
                                l.selected.insert(item.id.clone());
                            }
                            if let Some((severity, text)) = &item.tag {
                                widgets::pill(ui, p, *severity, text.get(lang));
                            }
                            ui.add(egui::Label::new(item.title.get(lang)).truncate())
                                .on_hover_text(item.subtitle.get(lang));
                        });
                    }
                });
            }
        }
        ui.add_space(10.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let remove = if lang == Lang::De { "Ausgewählte entfernen" } else { "Remove selected" };
            if ui.add_enabled(!l.selected.is_empty(), egui::Button::new(RichText::new(remove).color(p.crit))).clicked() {
                decided = Some(true);
            }
            if ui.button(if lang == Lang::De { "Schließen" } else { "Close" }).clicked() {
                decided = Some(false);
            }
        });
    });
    if modal.should_close() {
        decided.get_or_insert(false);
    }
    if let Some(yes) = decided
        && let Some(l) = app.leftovers.take()
    {
        if yes {
            app.run(Job::RemoveLeftovers { app_id: l.app_id, ids: l.selected.into_iter().collect() });
        }
        app.next_leftovers();
    }
}
