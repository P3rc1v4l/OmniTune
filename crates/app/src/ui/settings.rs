//! Settings: categories on the left, one card per setting, and a search across all of them.
//! What only concerns this user applies at once; what the maintenance task does is saved
//! explicitly, because it needs administrator rights.
use eframe::egui::{self, Align, CornerRadius, Layout, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use egui_phosphor::regular as icon;
use omni_core::settings::{Accent, Density, Frequency, Goal, NEVER_UNATTENDED, ThemeChoice, UserSettings};
use omni_core::util::valid_time;
use omni_core::{Item, Lang, Module, Severity, Source, product};

use super::theme::{Palette, accent_colors, palette, semi};
use super::{App, onboarding, shell, tr, widgets};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Look,
    Behaviour,
    Updates,
    Maintenance,
    Data,
    About,
}

const TABS: [Tab; 6] = [Tab::Look, Tab::Behaviour, Tab::Updates, Tab::Maintenance, Tab::Data, Tab::About];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    Theme,
    Accent,
    Density,
    Scale,
    Sidebar,
    Animations,
    Language,
    StartPage,
    ScanOnStart,
    Goals,
    Expert,
    Assistant,
    HiddenHints,
    Notify,
    Backup,
    Sources,
    Drivers,
    Excluded,
    Schedule,
    Safety,
    History,
    Reset,
    About,
}

const ROWS: [(Tab, Row); 23] = [
    (Tab::Look, Row::Theme),
    (Tab::Look, Row::Accent),
    (Tab::Look, Row::Density),
    (Tab::Look, Row::Scale),
    (Tab::Look, Row::Sidebar),
    (Tab::Look, Row::Animations),
    (Tab::Look, Row::Language),
    (Tab::Behaviour, Row::StartPage),
    (Tab::Behaviour, Row::ScanOnStart),
    (Tab::Behaviour, Row::Goals),
    (Tab::Behaviour, Row::Expert),
    (Tab::Behaviour, Row::Assistant),
    (Tab::Behaviour, Row::HiddenHints),
    (Tab::Updates, Row::Sources),
    (Tab::Updates, Row::Drivers),
    (Tab::Updates, Row::Excluded),
    (Tab::Maintenance, Row::Schedule),
    (Tab::Maintenance, Row::Safety),
    (Tab::Maintenance, Row::Notify),
    (Tab::Data, Row::History),
    (Tab::Data, Row::Backup),
    (Tab::Data, Row::Reset),
    (Tab::About, Row::About),
];

fn tab_label(app: &App, tab: Tab) -> (&'static str, &'static str) {
    match tab {
        Tab::Look => (icon::PALETTE, tr!(app, "Darstellung", "Appearance")),
        Tab::Behaviour => (icon::SLIDERS, tr!(app, "Verhalten", "Behaviour")),
        Tab::Updates => (icon::ARROWS_CLOCKWISE, "Updates"),
        Tab::Maintenance => (icon::CALENDAR_CHECK, tr!(app, "Wartung und Schutz", "Maintenance and safety")),
        Tab::Data => (icon::DATABASE, tr!(app, "Daten", "Data")),
        Tab::About => (icon::INFO, tr!(app, "Über", "About")),
    }
}

fn text(app: &App, row: Row) -> (&'static str, &'static str) {
    match row {
        Row::Theme => (tr!(app, "Design", "Theme"), tr!(app, "Hell, dunkel oder wie Windows.", "Light, dark or as Windows.")),
        Row::Accent => (tr!(app, "Akzentfarbe", "Accent colour"), tr!(app, "Farbe für Knöpfe, Auswahl und Hervorhebungen.", "Colour of buttons, selection and highlights.")),
        Row::Density => (tr!(app, "Dichte", "Density"), tr!(app, "Luftige oder kompakte Listen.", "Roomy or compact lists.")),
        Row::Scale => (tr!(app, "Größe", "Scale"), tr!(app, "Vergrößert Schrift und Bedienelemente.", "Enlarges text and controls.")),
        Row::Sidebar => (tr!(app, "Seitenleiste", "Sidebar"), tr!(app, "Mit Beschriftung oder nur Symbole.", "With labels or icons only.")),
        Row::Animations => (tr!(app, "Animationen", "Animations"), tr!(app, "Weiche Übergänge.", "Soft transitions.")),
        Row::Language => (tr!(app, "Sprache", "Language"), tr!(app, "Deutsch oder Englisch.", "German or English.")),
        Row::StartPage => (tr!(app, "Startseite", "Start page"), tr!(app, "Welche Seite beim Öffnen erscheint.", "Which page opens first.")),
        Row::ScanOnStart => (tr!(app, "Beim Start prüfen", "Check on start"), tr!(app, "Alle Bereiche im Hintergrund prüfen, sobald OmniTune öffnet.", "Check every area in the background when OmniTune opens.")),
        Row::Goals => (tr!(app, "Deine Ziele", "Your goals"), tr!(app, "Bestimmen die Reihenfolge der Empfehlungen.", "Decide the order of the recommendations.")),
        Row::Expert => (tr!(app, "Erweiterte Werkzeuge", "Advanced tools"), tr!(app, "Zeigt MRT, Systemdatei- und Abbildprüfung und eigene Autostart-Einträge.", "Shows MRT, system file and image checks and own startup entries.")),
        Row::Assistant => (tr!(app, "Einrichtungsassistent", "Setup assistant"), tr!(app, "Die Einrichtung noch einmal durchgehen.", "Go through the setup again.")),
        Row::HiddenHints => (tr!(app, "Ausgeblendete Empfehlungen", "Hidden recommendations"), tr!(app, "Auf der Startseite weggeklickte Vorschläge.", "Suggestions dismissed on the start page.")),
        Row::Notify => (tr!(app, "Hinweis bei neuen Updates", "Note about new updates"), tr!(app, "Prüft beim Anmelden einmal und meldet sich nur, wenn es Neues gibt. Läuft nicht dauerhaft mit.", "Checks once at sign-in and only speaks up when there is something new. Does not keep running.")),
        Row::Backup => (tr!(app, "Einstellungen sichern", "Back up settings"), tr!(app, "In eine Datei schreiben oder daraus einlesen.", "Write to a file or read from it.")),
        Row::Sources => (tr!(app, "Update-Quellen", "Update sources"), tr!(app, "Wo nach Updates gesucht wird.", "Where updates are looked for.")),
        Row::Drivers => (tr!(app, "Treiber und winget", "Drivers and winget"), tr!(app, "Welche Treiberlinie und welche Programme angeboten werden.", "Which driver branch and which apps are offered.")),
        Row::Excluded => (tr!(app, "Ausgeschlossene Updates", "Excluded updates"), tr!(app, "Werden nicht vorgeschlagen.", "Are not suggested.")),
        Row::Schedule => (tr!(app, "Geplante Wartung", "Scheduled maintenance"), tr!(app, "OmniTune installiert nach Plan Updates und bereinigt, was du auswählst.", "OmniTune installs updates on a plan and cleans what you choose.")),
        Row::Safety => (tr!(app, "Absicherung", "Safety"), tr!(app, "Wiederherstellungspunkt, Treibersicherung und Grenzen für Updates.", "Restore point, driver backup and limits for updates.")),
        Row::History => (tr!(app, "Verlauf aufbewahren", "Keep history"), tr!(app, "Ältere Einträge werden gelöscht.", "Older entries are deleted.")),
        Row::Reset => (tr!(app, "Darstellung zurücksetzen", "Reset appearance"), tr!(app, "Alle Einstellungen für Aussehen und Verhalten auf den Anfang.", "All appearance and behaviour settings back to the start.")),
        Row::About => (product::NAME, tr!(app, "Version, Urheber und Quelltext.", "Version, author and source.")),
    }
}

/// For the search in the title bar.
pub fn index(app: &App) -> Vec<(Tab, &'static str, &'static str)> {
    ROWS.iter().map(|(tab, row)| {
        let (title, description) = text(app, *row);
        (*tab, title, description)
    }).collect()
}

pub fn goal_text(app: &App, goal: Goal) -> (&'static str, &'static str, &'static str) {
    match goal {
        Goal::Gaming => (icon::GAME_CONTROLLER, tr!(app, "Gaming", "Gaming"), tr!(app, "Aktuelle Treiber, weniger Störungen im Spiel", "Current drivers, fewer interruptions in games")),
        Goal::Privacy => (icon::LOCK_KEY, tr!(app, "Privatsphäre", "Privacy"), tr!(app, "Weniger Werbung und Datensammeln", "Less advertising and tracking")),
        Goal::Storage => (icon::HARD_DRIVES, tr!(app, "Speicherplatz", "Storage"), tr!(app, "Aufräumen und Ballast entfernen", "Clean up and remove ballast")),
        Goal::Work => (icon::BRIEFCASE, tr!(app, "Arbeit und Alltag", "Work and daily use"), tr!(app, "Sicher, aktuell und schnell startklar", "Safe, current and quick to start")),
    }
}

pub const GOALS: [Goal; 4] = [Goal::Gaming, Goal::Privacy, Goal::Storage, Goal::Work];

pub fn source_name(s: Source) -> &'static str {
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

/// A small picture of the window in that theme.
pub fn theme_tile(ui: &mut Ui, p: &Palette, choice: ThemeChoice, accent: Accent, label: &str, selected: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(132.0, 104.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, label));
    let picture = egui::Rect::from_min_size(rect.min, vec2(rect.width(), 80.0));
    let draw = |ui: &Ui, clip: egui::Rect, dark: bool| {
        let c = palette(dark, accent);
        let painter = ui.painter().with_clip_rect(clip);
        painter.rect_filled(picture, CornerRadius::same(10), c.ground);
        painter.rect_filled(egui::Rect::from_min_size(picture.min, vec2(34.0, picture.height())), CornerRadius { nw: 10, sw: 10, ne: 0, se: 0 }, c.surface);
        for i in 0..3 {
            let y = picture.top() + 14.0 + i as f32 * 11.0;
            let color = if i == 0 { c.signal } else { c.line_strong };
            painter.rect_filled(egui::Rect::from_min_size(pos2(picture.left() + 7.0, y), vec2(20.0, 4.0)), CornerRadius::same(2), color);
        }
        for i in 0..2 {
            let top = picture.top() + 12.0 + i as f32 * 30.0;
            let card = egui::Rect::from_min_size(pos2(picture.left() + 42.0, top), vec2(picture.width() - 50.0, 24.0));
            painter.rect_filled(card, CornerRadius::same(5), c.surface);
            painter.rect_filled(egui::Rect::from_min_size(card.min + vec2(6.0, 6.0), vec2(34.0, 4.0)), CornerRadius::same(2), c.ink);
            painter.rect_filled(egui::Rect::from_min_size(card.min + vec2(6.0, 14.0), vec2(52.0, 3.0)), CornerRadius::same(1), c.quiet);
        }
    };
    match choice {
        ThemeChoice::Light => draw(ui, picture, false),
        ThemeChoice::Dark => draw(ui, picture, true),
        ThemeChoice::System => {
            let (left, right) = picture.split_left_right_at_fraction(0.5);
            draw(ui, left, false);
            draw(ui, right, true);
        }
    }
    let stroke = if selected || response.has_focus() { Stroke::new(2.0, p.signal) } else { Stroke::new(1.0, p.line_strong) };
    ui.painter().rect_stroke(picture, CornerRadius::same(10), stroke, StrokeKind::Outside);
    let color = if selected { p.signal } else { p.ink2 };
    ui.painter().text(pos2(rect.center().x, rect.bottom() - 9.0), egui::Align2::CENTER_CENTER, label, semi(12.5), color);
    response
}

pub fn theme_tiles(app: &App, ui: &mut Ui, p: &Palette, user: &mut UserSettings) {
    ui.horizontal_wrapped(|ui| {
        for (choice, label) in [
            (ThemeChoice::System, tr!(app, "Wie Windows", "As Windows")),
            (ThemeChoice::Light, tr!(app, "Hell", "Light")),
            (ThemeChoice::Dark, tr!(app, "Dunkel", "Dark")),
        ] {
            if theme_tile(ui, p, choice, user.accent, label, user.theme == choice).clicked() {
                user.theme = choice;
            }
            ui.add_space(4.0);
        }
    });
}

pub fn accent_swatches(ui: &mut Ui, p: &Palette, user: &mut UserSettings) {
    ui.horizontal(|ui| {
        for accent in [Accent::Jade, Accent::Blue, Accent::Violet, Accent::Amber, Accent::Rose] {
            let color = accent_colors(accent, p.dark).0;
            let (rect, r) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
            let name = format!("{accent:?}");
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, user.accent == accent, &name));
            ui.painter().circle_filled(rect.center(), 11.0, color);
            if user.accent == accent || r.has_focus() {
                ui.painter().circle_stroke(rect.center(), 14.5, Stroke::new(2.0, p.ink));
            }
            if r.on_hover_text(name.clone()).clicked() {
                user.accent = accent;
            }
        }
    });
}

pub fn language_choice(app: &App, ui: &mut Ui, user: &mut UserSettings) {
    ui.horizontal(|ui| {
        ui.selectable_value(&mut user.language, None, tr!(app, "Wie Windows", "As Windows"));
        ui.selectable_value(&mut user.language, Some(Lang::De), "Deutsch");
        ui.selectable_value(&mut user.language, Some(Lang::En), "English");
    });
}

pub fn scale_choice(ui: &mut Ui, user: &mut UserSettings) {
    ui.horizontal_wrapped(|ui| {
        for scale in [90u16, 100, 115, 130, 150] {
            ui.selectable_value(&mut user.scale, scale, format!("{scale} %"));
        }
    });
}

pub fn goal_cards(app: &App, ui: &mut Ui, p: &Palette, goals: &mut Vec<Goal>) {
    let width = ((ui.available_width() - 8.0) / 2.0).clamp(220.0, 340.0);
    for pair in GOALS.chunks(2) {
        ui.horizontal(|ui| {
            for &goal in pair {
                let (glyph, title, note) = goal_text(app, goal);
                let on = goals.contains(&goal);
                if widgets::choice(ui, p, glyph, title, note, on, width).clicked() {
                    goals.retain(|g| *g != goal);
                    if !on {
                        goals.push(goal);
                    }
                }
            }
        });
    }
}

pub fn frequency_choice(app: &App, ui: &mut Ui, frequency: &mut Frequency) {
    ui.horizontal_wrapped(|ui| {
        for (f, label) in [
            (Frequency::Off, tr!(app, "Aus", "Off")),
            (Frequency::Daily, tr!(app, "Täglich", "Daily")),
            (Frequency::Weekly, tr!(app, "Wöchentlich", "Weekly")),
            (Frequency::Monthly, tr!(app, "Monatlich", "Monthly")),
        ] {
            ui.selectable_value(frequency, f, label);
        }
    });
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

fn differs(row: Row, user: &UserSettings) -> bool {
    let d = UserSettings::default();
    match row {
        Row::Theme => user.theme != d.theme,
        Row::Accent => user.accent != d.accent,
        Row::Density => user.density != d.density,
        Row::Scale => user.scale != d.scale,
        Row::Sidebar => user.sidebar_collapsed != d.sidebar_collapsed,
        Row::Animations => user.animations != d.animations,
        Row::Language => user.language != d.language,
        Row::StartPage => user.start_page != d.start_page,
        Row::ScanOnStart => user.scan_on_start != d.scan_on_start,
        Row::Goals => user.goals != d.goals,
        Row::Expert => user.expert != d.expert,
        _ => false,
    }
}

fn reset(row: Row, user: &mut UserSettings) {
    let d = UserSettings::default();
    match row {
        Row::Theme => user.theme = d.theme,
        Row::Accent => user.accent = d.accent,
        Row::Density => user.density = d.density,
        Row::Scale => user.scale = d.scale,
        Row::Sidebar => user.sidebar_collapsed = d.sidebar_collapsed,
        Row::Animations => user.animations = d.animations,
        Row::Language => user.language = d.language,
        Row::StartPage => user.start_page = d.start_page,
        Row::ScanOnStart => user.scan_on_start = d.scan_on_start,
        Row::Goals => user.goals = d.goals,
        Row::Expert => user.expert = d.expert,
        _ => {}
    }
}

fn control(app: &mut App, ui: &mut Ui, p: &Palette, row: Row, user: &mut UserSettings) {
    match row {
        Row::Theme => theme_tiles(app, ui, p, user),
        Row::Accent => accent_swatches(ui, p, user),
        Row::Density => {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut user.density, Density::Comfortable, tr!(app, "Komfortabel", "Comfortable"));
                ui.selectable_value(&mut user.density, Density::Compact, tr!(app, "Kompakt", "Compact"));
            });
        }
        Row::Scale => scale_choice(ui, user),
        Row::Sidebar => {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut user.sidebar_collapsed, false, tr!(app, "Mit Text", "With labels"));
                ui.selectable_value(&mut user.sidebar_collapsed, true, tr!(app, "Nur Symbole", "Icons only"));
            });
        }
        Row::Animations => toggle(ui, p, &mut user.animations, text(app, row).0),
        Row::Language => language_choice(app, ui, user),
        Row::StartPage => {
            ui.horizontal_wrapped(|ui| {
                for m in [Module::Overview, Module::Updates, Module::Cleanup, Module::Optimize, Module::System] {
                    ui.selectable_value(&mut user.start_page, m, shell::module_label(app, m));
                }
            });
        }
        Row::ScanOnStart => toggle(ui, p, &mut user.scan_on_start, text(app, row).0),
        Row::Goals => goal_cards(app, ui, p, &mut user.goals),
        Row::Expert => toggle(ui, p, &mut user.expert, text(app, row).0),
        Row::Assistant => {
            if ui.button(tr!(app, "Assistent starten", "Start assistant")).clicked() {
                app.wizard = Some(onboarding::Wizard::default());
            }
        }
        Row::HiddenHints => {
            let n: usize = user.hidden.iter().map(|h| h.keys.len()).sum();
            if n == 0 {
                widgets::quiet(ui, p, tr!(app, "Nichts ausgeblendet.", "Nothing hidden."));
            } else if ui.button(tr!(app, "Alle wieder anzeigen", "Show all again")).clicked() {
                user.hidden.clear();
            }
        }
        Row::Notify => {
            let mut on = app.notify_on;
            toggle(ui, p, &mut on, text(app, row).0);
            if on != app.notify_on {
                app.set_notify(on);
            }
        }
        Row::Backup => {
            ui.add(egui::TextEdit::singleline(&mut app.backup_path).desired_width(f32::INFINITY));
            ui.horizontal(|ui| {
                if ui.button(tr!(app, "Exportieren", "Export")).clicked() {
                    app.export_settings();
                }
                if ui.button(tr!(app, "Importieren", "Import")).clicked() {
                    app.import_settings();
                    *user = app.user.clone();
                }
            });
            if let Some((severity, message)) = &app.backup_message {
                widgets::pill(ui, p, *severity, message);
            }
        }
        Row::Sources => {
            ui.horizontal_wrapped(|ui| {
                for s in [
                    Source::Winget, Source::Chocolatey, Source::WindowsUpdate, Source::Store, Source::Office,
                    Source::Defender, Source::Nvidia, Source::Vendor, Source::SelfUpdater, Source::OmniTune,
                ] {
                    let mut on = !app.machine.disabled_sources.contains(&s);
                    if ui.checkbox(&mut on, source_name(s)).changed() {
                        app.machine.disabled_sources.retain(|x| *x != s);
                        if !on {
                            app.machine.disabled_sources.push(s);
                        }
                    }
                }
            });
        }
        Row::Drivers => {
            let label = tr!(app, "winget: auch Programme mit unbekannter Version", "winget: include apps with unknown version");
            ui.checkbox(&mut app.machine.winget_include_unknown, label);
            let label = tr!(app, "NVIDIA Studio-Treiber statt Game Ready", "NVIDIA Studio driver instead of Game Ready");
            ui.checkbox(&mut app.machine.nvidia_studio, label);
        }
        Row::Excluded => {
            if app.machine.excluded.is_empty() {
                widgets::quiet(ui, p, tr!(app, "Nichts ausgeschlossen.", "Nothing excluded."));
            }
            let mut remove = None;
            for id in &app.machine.excluded {
                ui.horizontal(|ui| {
                    if ui.button(icon::X).on_hover_text(tr!(app, "Wieder anbieten", "Include again")).clicked() {
                        remove = Some(id.clone());
                    }
                    ui.label(id);
                });
            }
            if let Some(id) = remove {
                app.machine.excluded.retain(|x| *x != id);
            }
        }
        Row::Schedule => schedule(app, ui, p),
        Row::Safety => {
            let label = tr!(app, "Wiederherstellungspunkt vor Updates und Einstellungen", "Restore point before updates and settings");
            ui.checkbox(&mut app.machine.restore_point, label);
            let label = tr!(app, "Grafiktreiber vorher sichern", "Back up the graphics driver first");
            ui.checkbox(&mut app.machine.backup_drivers, label);
            ui.horizontal_wrapped(|ui| {
                ui.label(tr!(app, "Kein Update unter Akku", "No updates below battery"));
                ui.add(egui::DragValue::new(&mut app.machine.min_battery_percent).range(0..=100).suffix(" %"));
                ui.label(tr!(app, "oder freiem Speicher unter", "or free space below"));
                ui.add(egui::DragValue::new(&mut app.machine.min_free_space_gb).range(0..=1000).suffix(" GB"));
            });
        }
        Row::History => {
            let days = tr!(app, " Tage", " days");
            ui.add(egui::DragValue::new(&mut app.machine.log_retention_days).range(7..=3650).suffix(days));
        }
        Row::Reset => {
            if ui.button(tr!(app, "Zurücksetzen", "Reset")).clicked() {
                *user = UserSettings { onboarded: true, ..UserSettings::default() };
            }
        }
        Row::About => {
            widgets::quiet(ui, p, format!("{} {} · © Luka Kalinka, ALERION Studios", product::NAME, product::VERSION));
            ui.hyperlink_to(tr!(app, "Quelltext und Hilfe auf GitHub", "Source and help on GitHub"), format!("https://github.com/{}", product::REPO));
        }
    }
}

fn toggle(ui: &mut Ui, p: &Palette, value: &mut bool, label: &str) {
    if widgets::switch(ui, p, *value, true, label).clicked() {
        *value = !*value;
    }
}

fn schedule(app: &mut App, ui: &mut Ui, p: &Palette) {
    let mut s = app.machine.schedule.clone();
    frequency_choice(app, ui, &mut s.frequency);
    if s.frequency != Frequency::Off {
        ui.horizontal_wrapped(|ui| {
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
    app.machine.schedule = s;
}

/// In a narrow window the categories sit above the settings.
fn categories(app: &mut App, ui: &mut Ui, p: &Palette, narrow: bool) {
    let hint = format!("{}  {}", icon::MAGNIFYING_GLASS, tr!(app, "Einstellung suchen", "Find a setting"));
    ui.add(egui::TextEdit::singleline(&mut app.settings_filter).hint_text(hint).desired_width(f32::INFINITY));
    ui.add_space(6.0);
    let entry = |app: &mut App, ui: &mut Ui, tab: Tab| {
        let (glyph, label) = tab_label(app, tab);
        let selected = app.settings_filter.is_empty() && app.settings_tab == tab;
        let clicked = if narrow {
            ui.selectable_label(selected, label).clicked()
        } else {
            widgets::nav(ui, p, glyph, label, selected, None, false, false).clicked()
        };
        if clicked {
            app.settings_tab = tab;
            app.settings_filter.clear();
        }
    };
    if narrow {
        ui.horizontal_wrapped(|ui| {
            for tab in TABS {
                entry(app, ui, tab);
            }
        });
        ui.add_space(6.0);
    } else {
        for tab in TABS {
            entry(app, ui, tab);
        }
    }
}

fn save_bar(app: &mut App, ui: &mut Ui, p: &Palette) {
    let changed = serde_json::to_string(&app.machine).ok() != serde_json::to_string(&app.saved_machine).ok();
    if !changed {
        return;
    }
    widgets::card(p).fill(p.signal_soft).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            if widgets::primary(ui, p, tr!(app, "Speichern", "Save"), app.running.is_none()).clicked() {
                app.save_machine(app.machine.clone());
            }
            if ui.button(tr!(app, "Verwerfen", "Discard")).clicked() {
                app.machine = app.saved_machine.clone();
            }
            ui.label(RichText::new(tr!(app, "Ungespeicherte Änderungen. Speichern braucht Administratorrechte.", "Unsaved changes. Saving needs administrator rights.")).color(p.ink));
        });
    });
    ui.add_space(6.0);
}

pub fn page(app: &mut App, ui: &mut Ui, p: &Palette) {
    widgets::title(ui, p, tr!(app, "Einstellungen", "Settings"), 21.0);
    ui.add_space(6.0);
    if ui.available_width() < 640.0 {
        categories(app, ui, p, true);
    } else {
        egui::Panel::left("settings-tabs")
            .exact_size(210.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 12, top: 0, bottom: 0 }))
            .show(ui, |ui| categories(app, ui, p, false));
    }
    save_bar(app, ui, p);
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.set_max_width(ui.available_width().min(680.0));
        let needle = app.settings_filter.trim().to_lowercase();
        let mut user = app.user.clone();
        let mut shown = 0;
        for (tab, row) in ROWS {
            let (title, description) = text(app, row);
            let wanted = if needle.is_empty() {
                tab == app.settings_tab
            } else {
                title.to_lowercase().contains(&needle) || description.to_lowercase().contains(&needle)
            };
            if !wanted {
                continue;
            }
            shown += 1;
            ui.push_id(shown, |ui| {
                widgets::card(p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        widgets::title(ui, p, title, 14.5);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let label = tr!(app, "Standard wiederherstellen", "Restore default");
                            if differs(row, &user) && ui.small_button(icon::ARROW_COUNTER_CLOCKWISE).on_hover_text(label).clicked() {
                                reset(row, &mut user);
                            }
                        });
                    });
                    widgets::quiet(ui, p, description);
                    ui.add_space(6.0);
                    control(app, ui, p, row, &mut user);
                });
                ui.add_space(4.0);
            });
        }
        if shown == 0 {
            widgets::quiet(ui, p, tr!(app, "Keine Einstellung passt dazu.", "No setting matches."));
        }
        // An import replaced the settings while this frame was being built.
        if user != app.user {
            app.user = user;
            app.save_user();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use omni_core::Text;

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

    #[test]
    fn every_setting_can_be_reset() {
        let changed = UserSettings {
            theme: ThemeChoice::Dark,
            accent: Accent::Rose,
            density: Density::Compact,
            scale: 150,
            sidebar_collapsed: true,
            animations: false,
            language: Some(Lang::En),
            start_page: Module::System,
            scan_on_start: false,
            goals: vec![Goal::Work],
            expert: true,
            ..UserSettings::default()
        };
        let mut user = changed.clone();
        for (_, row) in ROWS {
            reset(row, &mut user);
            assert!(!differs(row, &user));
        }
        assert_eq!(user, UserSettings::default());
        assert_eq!(ROWS.iter().filter(|(_, r)| differs(*r, &changed)).count(), 11);
    }
}
