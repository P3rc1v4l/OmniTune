//! The frame around every page: own title bar with the search, sidebar, status bar, the window
//! edges and the dialogs that belong to the window.
use eframe::egui::{self, Align, CornerRadius, CursorIcon, Id, Layout, Order, Rect, ResizeDirection, RichText, Sense, Stroke, Ui, ViewportCommand, pos2, vec2};
use egui_phosphor::regular as icon;
use omni_core::{Job, Module, Severity, product};

use super::theme::{Palette, semi};
use super::widgets::{self, WindowButton};
use super::{App, SCAN_MODULES, pages, settings, tr};

pub const TITLE: f32 = 44.0;
/// Width of the resize zone along the window edges.
const EDGE: f32 = 5.0;

pub fn module_label(app: &App, module: Module) -> &'static str {
    match module {
        Module::Overview => "Start",
        Module::Updates => "Updates",
        Module::Cleanup => tr!(app, "Bereinigung", "Cleanup"),
        Module::Optimize => tr!(app, "Windows optimieren", "Tune Windows"),
        Module::Startup => tr!(app, "Autostart", "Startup"),
        Module::Programs => tr!(app, "Programme", "Programs"),
        Module::Security => tr!(app, "Sicherheit", "Security"),
        Module::System => tr!(app, "Hardware und Leistung", "Hardware and speed"),
        Module::History => tr!(app, "Verlauf", "History"),
        Module::Settings => tr!(app, "Einstellungen", "Settings"),
    }
}

pub fn module_icon(module: Module) -> &'static str {
    match module {
        Module::Overview => icon::HOUSE,
        Module::Updates => icon::ARROWS_CLOCKWISE,
        Module::Cleanup => icon::BROOM,
        Module::Optimize => icon::SLIDERS_HORIZONTAL,
        Module::Startup => icon::ROCKET_LAUNCH,
        Module::Programs => icon::SQUARES_FOUR,
        Module::Security => icon::SHIELD_CHECK,
        Module::System => icon::DESKTOP_TOWER,
        Module::History => icon::CLOCK_COUNTER_CLOCKWISE,
        Module::Settings => icon::GEAR_SIX,
    }
}

/// Close, maximise and minimise at fixed places at the right end of `bar`.
fn window_controls(ui: &mut Ui, p: &Palette, app: &App, bar: Rect) {
    let maximised = ui.input(|i| i.viewport().maximized.unwrap_or(false));
    let place = |n: f32| Rect::from_min_size(pos2(bar.right() - n * 46.0, bar.top()), vec2(46.0, TITLE));
    let button = |ui: &mut Ui, n: f32, kind, label: &str| {
        ui.scope_builder(egui::UiBuilder::new().max_rect(place(n)), |ui| widgets::window_button(ui, p, kind, label, TITLE)).inner
    };
    if button(ui, 1.0, WindowButton::Close, tr!(app, "Schließen", "Close")).clicked() {
        ui.ctx().send_viewport_cmd(ViewportCommand::Close);
    }
    let (kind, label) = if maximised {
        (WindowButton::Restore, tr!(app, "Verkleinern", "Restore"))
    } else {
        (WindowButton::Maximise, tr!(app, "Maximieren", "Maximise"))
    };
    if button(ui, 2.0, kind, label).clicked() {
        ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!maximised));
    }
    if button(ui, 3.0, WindowButton::Minimise, tr!(app, "Minimieren", "Minimise")).clicked() {
        ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true));
    }
}

/// Dragging moves the window, a double click maximises it.
fn drag_zone(ui: &mut Ui, rect: Rect, id: Id) {
    let response = ui.interact(rect, id, Sense::click_and_drag());
    if response.double_clicked() {
        let maximised = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!maximised));
    } else if response.drag_started_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
}

pub fn title_bar(app: &mut App, ui: &mut Ui, p: &Palette) {
    egui::Panel::top("title")
        .exact_size(TITLE)
        .frame(egui::Frame::new().fill(p.surface))
        .show(ui, |ui| {
            let full = ui.max_rect();
            // Below everything else, so the controls on top keep their clicks.
            drag_zone(ui, full, ui.scope_id().with("drag"));
            let mark = pos2(full.left() + 22.0, full.center().y);
            ui.painter().rect_filled(Rect::from_center_size(mark, vec2(18.0, 18.0)), CornerRadius::same(5), p.signal);
            ui.painter().circle_stroke(mark, 4.5, Stroke::new(2.0, p.on_signal));
            ui.painter().text(mark + vec2(18.0, 0.0), egui::Align2::LEFT_CENTER, product::NAME, semi(14.0), p.ink);

            if app.wizard.is_none() {
                let width = (full.width() - 460.0).clamp(200.0, 460.0);
                let field = Rect::from_center_size(full.center(), vec2(width, 30.0));
                let hint = format!("{}  {}", icon::MAGNIFYING_GLASS, tr!(app, "Alles durchsuchen (Strg+F)", "Search everything (Ctrl+F)"));
                let edit = egui::TextEdit::singleline(&mut app.search)
                    .id(Id::unique("global-search"))
                    .hint_text(hint)
                    .desired_width(f32::INFINITY)
                    .margin(egui::Margin::symmetric(10, 6));
                let search = ui.put(field, edit);
                if std::mem::take(&mut app.focus_search) {
                    search.request_focus();
                }
            }

            window_controls(ui, p, app, full);
        });
}

/// While a dialog covers everything, the window can still be moved, minimised and closed.
pub fn title_over_dialog(app: &App, ctx: &egui::Context, p: &Palette) {
    let screen = ctx.content_rect();
    egui::Area::new(Id::unique("title-over-dialog"))
        .order(Order::Tooltip)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let bar = Rect::from_min_size(screen.min, vec2(screen.width(), TITLE));
            let drag = Rect::from_min_max(bar.min, pos2(bar.right() - 138.0, bar.bottom()));
            drag_zone(ui, drag, ui.scope_id().with("drag"));
            // Covers the dimmed buttons underneath.
            ui.painter().rect_filled(Rect::from_min_max(drag.right_top(), bar.max), CornerRadius::ZERO, p.surface);
            window_controls(ui, p, app, bar);
        });
}

/// Without the Windows frame the edges have to start the resize themselves.
pub fn window_edges(ctx: &egui::Context) {
    let (maximised, pointer, pressed) =
        ctx.input(|i| (i.viewport().maximized.unwrap_or(false), i.pointer.hover_pos(), i.pointer.primary_pressed()));
    let Some(pos) = pointer else { return };
    if maximised {
        return;
    }
    let screen = ctx.content_rect();
    let west = pos.x < screen.left() + EDGE;
    let east = pos.x > screen.right() - EDGE;
    let north = pos.y < screen.top() + EDGE;
    let south = pos.y > screen.bottom() - EDGE;
    let (direction, cursor) = match (north, south, west, east) {
        (true, _, true, _) => (ResizeDirection::NorthWest, CursorIcon::ResizeNorthWest),
        (true, _, _, true) => (ResizeDirection::NorthEast, CursorIcon::ResizeNorthEast),
        (_, true, true, _) => (ResizeDirection::SouthWest, CursorIcon::ResizeSouthWest),
        (_, true, _, true) => (ResizeDirection::SouthEast, CursorIcon::ResizeSouthEast),
        (true, ..) => (ResizeDirection::North, CursorIcon::ResizeNorth),
        (_, true, ..) => (ResizeDirection::South, CursorIcon::ResizeSouth),
        (_, _, true, _) => (ResizeDirection::West, CursorIcon::ResizeWest),
        (_, _, _, true) => (ResizeDirection::East, CursorIcon::ResizeEast),
        _ => return,
    };
    ctx.set_cursor_icon(cursor);
    if pressed {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(direction));
    }
}

/// The five places of the sidebar; where one holds several pages they appear as tabs on top.
pub const AREAS: [&[Module]; 5] = [
    &[Module::Overview],
    &[Module::Updates],
    &[Module::Cleanup, Module::Programs, Module::Startup],
    &[Module::Optimize, Module::Security],
    &[Module::System, Module::History],
];

pub fn area_of(module: Module) -> Option<&'static [Module]> {
    AREAS.into_iter().find(|a| a.contains(&module))
}

fn area_label(app: &App, area: &[Module]) -> &'static str {
    match area[0] {
        Module::Cleanup => tr!(app, "Aufräumen", "Clean up"),
        Module::Optimize => tr!(app, "Optimieren", "Optimise"),
        Module::System => tr!(app, "Mein PC", "My PC"),
        m => module_label(app, m),
    }
}

/// The name of a page among its neighbours.
pub fn tab_label(app: &App, module: Module) -> &'static str {
    match module {
        Module::Cleanup => tr!(app, "Dateien", "Files"),
        Module::Optimize => "Windows",
        Module::System => tr!(app, "Hardware", "Hardware"),
        m => module_label(app, m),
    }
}

fn busy(app: &App, module: Module) -> bool {
    app.modules.get(&module).is_some_and(|s| s.scanning) || app.running.as_ref().is_some_and(|r| r.module == module)
}

pub fn badge(app: &App, module: Module) -> Option<String> {
    app.modules.get(&module).filter(|s| s.stale.is_none()).and_then(|s| pages::badge(module, s))
}

fn entry(app: &mut App, ui: &mut Ui, p: &Palette, area: &[Module], collapsed: bool) {
    let selected = area.contains(&app.page);
    let working = area.iter().any(|m| busy(app, *m));
    let total: usize = area.iter().filter_map(|m| badge(app, *m)?.parse::<usize>().ok()).sum();
    let count = (total > 0).then(|| total.to_string());
    let label = area_label(app, area);
    if widgets::nav(ui, p, module_icon(area[0]), label, selected, count, working, collapsed).clicked() && !selected {
        app.open(area[0]);
    }
}

pub fn sidebar(app: &mut App, ui: &mut Ui, p: &Palette) {
    // Narrow windows collapse it, so the lists keep their room.
    let collapsed = app.user.sidebar_collapsed || ui.ctx().content_rect().width() < 820.0;
    let width = if collapsed { 52.0 } else { 188.0 };
    egui::Panel::left("nav")
        .exact_size(width)
        .resizable(false)
        .frame(egui::Frame::new().fill(p.surface).inner_margin(egui::Margin::symmetric(6, 6)))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for area in AREAS {
                entry(app, ui, p, area, collapsed);
            }
            ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                let (glyph, label) = if app.user.sidebar_collapsed {
                    (icon::CARET_DOUBLE_RIGHT, tr!(app, "Leiste ausklappen", "Expand sidebar"))
                } else {
                    (icon::CARET_DOUBLE_LEFT, tr!(app, "Einklappen", "Collapse"))
                };
                if widgets::nav(ui, p, glyph, label, false, None, false, collapsed).clicked() {
                    app.user.sidebar_collapsed = !app.user.sidebar_collapsed;
                    app.save_user();
                }
                entry(app, ui, p, &[Module::Settings], collapsed);
            });
        });
}

/// Tabs of an area with several pages. Returns false where the area has only one.
pub fn tabs(app: &mut App, ui: &mut Ui, p: &Palette) -> bool {
    let Some(area) = area_of(app.page).filter(|a| a.len() > 1) else { return false };
    for &module in area {
        let selected = app.page == module;
        let mut text = tab_label(app, module).to_string();
        if let Some(n) = badge(app, module) {
            text = format!("{text}  {n}");
        }
        let color = if selected { p.ink } else { p.quiet };
        let galley = ui.painter().layout_no_wrap(text.clone(), semi(14.0), color);
        let (rect, response) = ui.allocate_exact_size(vec2(galley.size().x + 20.0, 30.0), Sense::click());
        response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, tab_label(app, module)));
        if response.hovered() || response.has_focus() {
            ui.painter().rect_filled(rect, CornerRadius::same(5), p.surface2);
        }
        ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
        if selected {
            ui.painter().hline(rect.x_range().shrink(10.0), rect.bottom() - 1.0, Stroke::new(2.0, p.signal));
        }
        if response.clicked() {
            app.open(module);
        }
    }
    true
}

pub fn status_bar(app: &mut App, ui: &mut Ui, p: &Palette) {
    // Nothing to say: no bar.
    if app.running.is_none() && app.last_report.is_none() && app.log.is_empty() {
        return;
    }
    egui::Panel::bottom("status")
        .frame(egui::Frame::new().fill(p.surface).inner_margin(egui::Margin::symmetric(14, 6)))
        .show(ui, |ui| {
            if app.show_log && !app.log.is_empty() {
                let text: String = app.log.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join("\n");
                egui::ScrollArea::vertical().max_height(180.0).stick_to_bottom(true).show(ui, |ui| {
                    let mut view = text.as_str();
                    ui.add(egui::TextEdit::multiline(&mut view).desired_width(f32::INFINITY).font(egui::TextStyle::Small));
                });
                ui.separator();
            }
            ui.horizontal(|ui| {
                let mut cancel = false;
                if let Some(r) = &app.running {
                    ui.add(egui::Spinner::new().size(14.0).color(p.signal));
                    let dry = if r.dry_run { tr!(app, " (Probelauf)", " (dry run)") } else { "" };
                    ui.label(RichText::new(format!("{}{dry}", r.title)).font(semi(13.0)));
                    if let Some(f) = r.fraction {
                        ui.add(egui::ProgressBar::new(f).desired_width(160.0).fill(p.signal).show_percentage());
                    }
                    let step = if r.cancelling { tr!(app, "wird abgebrochen …", "cancelling …") } else { r.step.as_str() };
                    ui.add(egui::Label::new(RichText::new(step).color(p.quiet)).truncate());
                    cancel = !r.cancelling;
                } else if let Some((title, report)) = &app.last_report {
                    widgets::pill(ui, p, pages::report_severity(report), &pages::summary(app.lang, report));
                    ui.label(title);
                    if ui.link(tr!(app, "Details im Verlauf", "Details in history")).clicked() {
                        app.open(Module::History);
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if app.running.is_none() && ui.button(icon::X).on_hover_text(tr!(app, "Ausblenden", "Dismiss")).clicked() {
                        app.last_report = None;
                        app.log.clear();
                    }
                    if !app.log.is_empty() {
                        let label = if app.show_log { tr!(app, "Protokoll ausblenden", "Hide log") } else { tr!(app, "Protokoll", "Log") };
                        if ui.button(label).clicked() {
                            app.show_log = !app.show_log;
                        }
                    }
                    if cancel && ui.button(tr!(app, "Abbrechen", "Cancel")).clicked() {
                        app.queue.clear();
                        app.runner.cancel();
                        if let Some(r) = app.running.as_mut() {
                            r.cancelling = true;
                        }
                    }
                });
            });
        });
}

/// Where a search hit leads.
pub enum Target {
    Page(Module),
    Setting(settings::Tab),
    Item(Module, String),
}

/// Hits for the title bar search: pages first, then settings, then rows of every area.
pub fn search(app: &App, needle: &str) -> Vec<(&'static str, String, String, Target)> {
    let needle = needle.trim().to_lowercase();
    let mut out = Vec::new();
    if needle.is_empty() {
        return out;
    }
    let hit = |text: &str| text.to_lowercase().contains(&needle);
    let pages = [Module::Overview, Module::Updates, Module::Programs, Module::Cleanup, Module::Startup, Module::Optimize, Module::Security, Module::System, Module::History, Module::Settings];
    for m in pages {
        let label = module_label(app, m);
        if hit(label) {
            out.push((module_icon(m), label.to_string(), tr!(app, "Seite", "Page").to_string(), Target::Page(m)));
        }
    }
    for (tab, title, description) in settings::index(app) {
        if hit(title) || hit(description) {
            out.push((icon::GEAR_SIX, title.to_string(), tr!(app, "Einstellung", "Setting").to_string(), Target::Setting(tab)));
        }
    }
    let mut items = 0;
    for m in SCAN_MODULES {
        let Some(state) = app.modules.get(&m) else { continue };
        for item in state.items() {
            if items < 10 && (hit(item.title.get(app.lang)) || hit(item.subtitle.get(app.lang))) {
                items += 1;
                out.push((module_icon(m), item.title.get(app.lang).to_string(), module_label(app, m).to_string(), Target::Item(m, item.id.clone())));
            }
        }
    }
    out.truncate(14);
    out
}

pub fn jump(app: &mut App, target: Target) {
    app.search.clear();
    match target {
        Target::Page(m) => app.open(m),
        Target::Setting(tab) => {
            app.settings_tab = tab;
            app.settings_filter.clear();
            app.open(Module::Settings);
        }
        Target::Item(m, id) => {
            app.open(m);
            // The row is found in the list and shown in the detail column.
            let title = app.item_title(m, &id);
            app.filter = title;
            app.state(m).focused = Some(id);
        }
    }
}

pub fn search_results(app: &mut App, ctx: &egui::Context, p: &Palette) {
    if app.wizard.is_some() || app.search.trim().is_empty() {
        return;
    }
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        app.search.clear();
        return;
    }
    let enter = ctx.input(|i| i.key_pressed(egui::Key::Enter));
    let mut hits = search(app, &app.search);
    let mut chosen = None;
    let screen = ctx.content_rect();
    let width = (screen.width() - 460.0).clamp(320.0, 520.0);
    let area = egui::Area::new(Id::unique("search-results"))
        .order(Order::Foreground)
        .fixed_pos(pos2(screen.center().x - width / 2.0, screen.top() + TITLE - 2.0))
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(width);
                if hits.is_empty() {
                    widgets::quiet(ui, p, tr!(app, "Keine Treffer.", "No matches."));
                }
                egui::ScrollArea::vertical().max_height(screen.height() - 120.0).show(ui, |ui| {
                    for (i, (glyph, title, kind, _)) in hits.iter().enumerate() {
                        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
                        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
                        if response.hovered() || response.has_focus() || (enter && i == 0) {
                            ui.painter().rect_filled(rect, CornerRadius::same(6), p.surface2);
                        }
                        let painter = ui.painter().with_clip_rect(rect.with_max_x(rect.right() - 130.0));
                        painter.text(rect.left_center() + vec2(8.0, 0.0), egui::Align2::LEFT_CENTER, glyph, egui::FontId::proportional(16.0), p.signal);
                        painter.text(rect.left_center() + vec2(32.0, 0.0), egui::Align2::LEFT_CENTER, title, egui::FontId::proportional(13.5), p.ink);
                        ui.painter().text(rect.right_center() - vec2(8.0, 0.0), egui::Align2::RIGHT_CENTER, kind, egui::FontId::proportional(11.5), p.quiet);
                        if response.clicked() {
                            chosen = Some(i);
                        }
                    }
                });
            });
        });
    // A click anywhere else closes the list.
    let typing = ctx.memory(|m| m.has_focus(Id::unique("global-search")));
    if area.response.clicked_elsewhere() && !typing && chosen.is_none() {
        app.search.clear();
        return;
    }
    if enter && !hits.is_empty() {
        chosen = Some(0);
    }
    if let Some(i) = chosen {
        let target = hits.swap_remove(i).3;
        jump(app, target);
    }
}

pub fn confirm_dialog(app: &mut App, ctx: &egui::Context, p: &Palette) {
    let Some(c) = &app.confirm else { return };
    let mut decided = None;
    let mut dry_run = app.dry_run;
    let modal = egui::Modal::new(Id::unique("confirm")).backdrop_color(p.veil).show(ctx, |ui| {
        ui.set_width(460.0);
        widgets::title(ui, p, &c.title, 17.0);
        ui.add_space(6.0);
        egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
            for line in &c.lines {
                ui.add(egui::Label::new(line).truncate());
            }
        });
        if c.jobs.iter().any(|j| matches!(j, Job::Update { .. })) {
            ui.add_space(4.0);
            widgets::quiet(ui, p, tr!(app, "Schließe vorher Programme, die aktualisiert werden, sonst kann ihr Update scheitern.", "Close the apps being updated first, or their update may fail."));
        }
        ui.add_space(8.0);
        ui.checkbox(&mut dry_run, tr!(app, "Nur Probelauf: zeigen, was passieren würde, nichts ändern", "Dry run only: show what would happen, change nothing"));
        ui.add_space(8.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let ok = tr!(app, "Ausführen", "Run");
            let clicked = if c.danger && !dry_run {
                ui.add(egui::Button::new(RichText::new(ok).color(p.crit)).fill(p.crit_soft)).clicked()
            } else {
                widgets::primary(ui, p, ok, true).clicked()
            };
            if clicked {
                decided = Some(true);
            }
            if ui.button(tr!(app, "Abbrechen", "Cancel")).clicked() {
                decided = Some(false);
            }
        });
    });
    app.dry_run = dry_run;
    if modal.should_close() {
        decided.get_or_insert(false);
    }
    if let Some(yes) = decided
        && let Some(c) = app.confirm.take()
    {
        if yes {
            for job in c.jobs {
                app.run(job);
            }
        }
        // The choice holds for this one run only.
        app.dry_run = false;
    }
}

pub fn close_dialog(app: &mut App, ctx: &egui::Context, p: &Palette) {
    if !app.close_asked {
        return;
    }
    if app.running.is_none() {
        app.close_asked = false;
        return;
    }
    let mut decided = None;
    let modal = egui::Modal::new(Id::unique("close")).backdrop_color(p.veil).show(ctx, |ui| {
        ui.set_width(440.0);
        widgets::title(ui, p, tr!(app, "Es läuft noch ein Vorgang", "Something is still running"), 17.0);
        ui.add_space(6.0);
        widgets::pill(ui, p, Severity::Warn, app.running.as_ref().map_or("", |r| r.title.as_str()));
        ui.add_space(6.0);
        widgets::quiet(ui, p, tr!(app, "Beim Beenden wird er abgebrochen.", "Quitting cancels it."));
        ui.add_space(10.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.add(egui::Button::new(RichText::new(tr!(app, "Trotzdem beenden", "Quit anyway")).color(p.crit)).fill(p.crit_soft)).clicked() {
                decided = Some(true);
            }
            if widgets::primary(ui, p, tr!(app, "Weiterlaufen lassen", "Keep running"), true).clicked() {
                decided = Some(false);
            }
        });
    });
    if modal.should_close() {
        decided.get_or_insert(false);
    }
    if let Some(quit) = decided {
        app.close_asked = false;
        if quit {
            app.close_confirmed = true;
            app.queue.clear();
            app.runner.cancel();
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }
}
