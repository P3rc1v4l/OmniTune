//! The first run assistant: language and look, goals, safety, then straight to the first result.
//! Nothing on the PC changes here; the schedule and the restore point are saved at the end.
use eframe::egui::{self, Align, Layout, RichText, Sense, Ui, vec2};
use egui_phosphor::regular as icon;
use omni_core::settings::Frequency;
use omni_core::{Lang, Module, product};

use super::theme::{Palette, semi};
use super::{App, SCAN_MODULES, settings, tr, widgets};

const STEPS: usize = 4;

#[derive(Default)]
pub struct Wizard {
    pub step: usize,
}

fn feature(ui: &mut Ui, p: &Palette, glyph: &str, title: &str, note: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(glyph).size(24.0).color(p.signal));
        ui.add_space(6.0);
        ui.vertical(|ui| {
            ui.label(RichText::new(title).font(semi(14.0)).color(p.ink));
            widgets::quiet(ui, p, note);
        });
    });
    ui.add_space(8.0);
}

fn heading(ui: &mut Ui, p: &Palette, title: &str, note: &str) {
    ui.label(RichText::new(title).font(semi(26.0)).color(p.ink));
    widgets::quiet(ui, p, note);
    ui.add_space(14.0);
}

fn label(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add_space(10.0);
    ui.label(RichText::new(text).font(semi(14.0)).color(p.ink));
    ui.add_space(2.0);
}

fn welcome(app: &mut App, ui: &mut Ui, p: &Palette) {
    heading(
        ui,
        p,
        tr!(app, "Willkommen bei OmniTune", "Welcome to OmniTune"),
        tr!(app, "Ein Ort, um deinen PC aktuell, aufgeräumt und gut eingestellt zu halten.", "One place to keep your PC current, tidy and well set up."),
    );
    feature(ui, p, icon::MAGNIFYING_GLASS, tr!(app, "Prüfen", "Check"), tr!(app, "OmniTune sieht nach, was veraltet, unnötig oder ungünstig eingestellt ist.", "OmniTune looks for what is outdated, unnecessary or set up badly."));
    feature(ui, p, icon::LIST_CHECKS, tr!(app, "Empfehlen", "Recommend"), tr!(app, "Du bekommst eine klare Liste: was, warum und ob es sich zurücknehmen lässt.", "You get a clear list: what, why and whether it can be undone."));
    feature(ui, p, icon::SHIELD_CHECK, tr!(app, "Erledigen", "Do"), tr!(app, "Geändert wird nur, was du bestätigst.", "Only what you confirm is changed."));
    label(ui, p, tr!(app, "Sprache", "Language"));
    let mut user = app.user.clone();
    settings::language_choice(app, ui, &mut user);
    apply(app, user);
}

fn apply(app: &mut App, user: omni_core::settings::UserSettings) {
    if user != app.user {
        app.user = user;
        app.save_user();
    }
}

fn look(app: &mut App, ui: &mut Ui, p: &Palette) {
    heading(ui, p, tr!(app, "So soll es aussehen", "How it should look"), tr!(app, "Die Änderung siehst du sofort. Alles lässt sich später ändern.", "You see the change at once. Everything can be changed later."));
    let mut user = app.user.clone();
    label(ui, p, tr!(app, "Design", "Theme"));
    settings::theme_tiles(app, ui, p, &mut user);
    label(ui, p, tr!(app, "Akzentfarbe", "Accent colour"));
    settings::accent_swatches(ui, p, &mut user);
    label(ui, p, tr!(app, "Größe", "Scale"));
    settings::scale_choice(ui, &mut user);
    apply(app, user);
}

fn goals(app: &mut App, ui: &mut Ui, p: &Palette) {
    heading(ui, p, tr!(app, "Was ist dir wichtig?", "What matters to you?"), tr!(app, "Mehrfachauswahl. Das bestimmt, was OmniTune zuerst vorschlägt.", "Pick any. This decides what OmniTune suggests first."));
    let mut user = app.user.clone();
    settings::goal_cards(app, ui, p, &mut user.goals);
    apply(app, user);
}

fn safety(app: &mut App, ui: &mut Ui, p: &Palette) {
    heading(ui, p, tr!(app, "Absicherung und Automatik", "Safety and automation"), tr!(app, "Änderungen hier brauchen beim Abschluss einmal Administratorrechte.", "Changes here ask for administrator rights once at the end."));
    let restore = tr!(app, "Vor Änderungen einen Wiederherstellungspunkt anlegen (empfohlen)", "Create a restore point before changes (recommended)");
    ui.checkbox(&mut app.machine.restore_point, restore);
    label(ui, p, tr!(app, "Automatische Wartung", "Scheduled maintenance"));
    let mut frequency = app.machine.schedule.frequency;
    settings::frequency_choice(app, ui, &mut frequency);
    app.machine.schedule.frequency = frequency;
    widgets::quiet(ui, p, plan(app));
}

/// What the chosen schedule will really do.
fn plan(app: &App) -> String {
    let s = &app.machine.schedule;
    let de = app.lang == Lang::De;
    let when = match s.frequency {
        Frequency::Off => return tr!(app, "OmniTune tut nur etwas, wenn du es öffnest.", "OmniTune only does something when you open it.").into(),
        Frequency::Daily => if de { "Täglich".to_string() } else { "Every day".to_string() },
        Frequency::Weekly => {
            let days = if de {
                ["montags", "dienstags", "mittwochs", "donnerstags", "freitags", "samstags", "sonntags"]
            } else {
                ["Mondays", "Tuesdays", "Wednesdays", "Thursdays", "Fridays", "Saturdays", "Sundays"]
            };
            let day = days[usize::from(s.weekday.min(6))];
            if de { format!("Jeweils {day}") } else { format!("On {day}") }
        }
        Frequency::Monthly => if de { format!("Am {}. jedes Monats", s.day_of_month) } else { format!("On day {} of each month", s.day_of_month) },
    };
    let work = match (s.install_updates, s.cleanup.is_empty()) {
        (true, true) => tr!(app, "installiert OmniTune Updates. Gelöscht wird nichts.", "OmniTune installs updates. Nothing is deleted."),
        (true, false) => tr!(app, "installiert OmniTune Updates und bereinigt die gewählten Kategorien.", "OmniTune installs updates and cleans the chosen categories."),
        (false, false) => tr!(app, "bereinigt OmniTune die gewählten Kategorien.", "OmniTune cleans the chosen categories."),
        (false, true) => tr!(app, "prüft OmniTune nur.", "OmniTune only checks."),
    };
    let at = if de { "um" } else { "at" };
    let more = tr!(app, "Ändern: Einstellungen, Wartung und Schutz.", "Change it under Settings, Maintenance and safety.");
    format!("{when} {at} {} {work} {more}", s.time)
}

fn finish(app: &mut App, keep_machine: bool) {
    app.user.onboarded = true;
    // Nothing is news to someone who has just been shown the program.
    app.user.seen_version = product::VERSION.into();
    app.save_user();
    app.wizard = None;
    let changed = serde_json::to_string(&app.machine).ok() != serde_json::to_string(&app.saved_machine).ok();
    if changed && keep_machine {
        app.save_machine(app.machine.clone());
    } else {
        app.machine = app.saved_machine.clone();
    }
    app.open(Module::Overview);
    for module in SCAN_MODULES {
        if app.modules.get(&module).is_none_or(|s| s.generation == 0) {
            app.scan(module);
        }
    }
}

fn dots(ui: &mut Ui, p: &Palette, step: usize) {
    ui.horizontal(|ui| {
        for i in 0..STEPS {
            let width = if i == step { 26.0 } else { 9.0 };
            let (rect, _) = ui.allocate_exact_size(vec2(width, 9.0), Sense::hover());
            let color = if i <= step { p.signal } else { p.line_strong };
            ui.painter().rect_filled(rect, egui::CornerRadius::same(4), color);
        }
    });
}

pub fn page(app: &mut App, ui: &mut Ui, p: &Palette) {
    let Some(step) = app.wizard.as_ref().map(|w| w.step) else { return };
    let frame = egui::Frame::new().fill(p.ground).inner_margin(egui::Margin::symmetric(24, 16));
    let mut next = None;
    let mut done = None;
    egui::Panel::bottom("wizard-buttons").frame(frame).show(ui, |ui| {
        ui.horizontal(|ui| {
            if ui.button(tr!(app, "Überspringen", "Skip")).clicked() {
                done = Some(false);
            }
            ui.add_space(16.0);
            dots(ui, p, step);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let last = step + 1 == STEPS;
                let label = if last { tr!(app, "Los geht's", "Get started") } else { tr!(app, "Weiter", "Next") };
                if widgets::primary(ui, p, label, true).clicked() {
                    if last {
                        done = Some(true);
                    } else {
                        next = Some(step + 1);
                    }
                }
                if step > 0 && ui.button(tr!(app, "Zurück", "Back")).clicked() {
                    next = Some(step - 1);
                }
            });
        });
    });
    egui::CentralPanel::default().frame(frame).show(ui, |ui| {
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let width = ui.available_width().min(700.0);
            let side = (ui.available_width() - width) / 2.0;
            ui.horizontal(|ui| {
                ui.add_space(side);
                ui.vertical(|ui| {
                    ui.set_width(width);
                    ui.add_space(20.0);
                    match step {
                        0 => welcome(app, ui, p),
                        1 => look(app, ui, p),
                        2 => goals(app, ui, p),
                        _ => safety(app, ui, p),
                    }
                });
            });
        });
    });
    if let (Some(w), Some(step)) = (app.wizard.as_mut(), next) {
        w.step = step;
    }
    if let Some(keep) = done {
        finish(app, keep);
    }
}
