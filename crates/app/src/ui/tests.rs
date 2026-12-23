//! Renders every page with sample data: a smoke test everywhere, and picture files when
//! `OMNI_SNAPSHOT_DIR` is set (needs a graphics adapter).
use egui_kittest::Harness;
use omni_core::settings::{ThemeChoice, UserSettings};
use omni_core::{Action, Item, Lang, Module, Report, ScanResult, Severity, Status, Text, t};

use super::{App, ModuleState, SCAN_MODULES, theme};

fn item(module: Module, n: usize) -> Item {
    let (group, title, subtitle) = match module {
        Module::Updates => ("winget", ["Mozilla Firefox", "7-Zip", "Visual Studio Code"][n % 3], "Mozilla.Firefox"),
        Module::Cleanup => ("Windows", ["Temporäre Dateien", "Update-Cache", "Papierkorb"][n % 3], "Dateien, die Programme angelegt und nicht gelöscht haben"),
        Module::Optimize => ("Datenschutz", ["Werbe-ID", "Vorschläge im Startmenü", "Websuche in der Suche"][n % 3], "Windows zeigt dann weniger Werbung an"),
        Module::Startup => ("Registry (aktueller Benutzer)", ["OneDrive", "Spotify", "Steam"][n % 3], r#""C:\Program Files\App\app.exe" --background"#),
        _ => ("Gruppe", ["Erster Eintrag", "Zweiter Eintrag", "Dritter Eintrag"][n % 3], "Beschreibung"),
    };
    let toggles = matches!(module, Module::Optimize | Module::Startup);
    let listed = matches!(module, Module::Updates | Module::Cleanup | Module::Programs | Module::Optimize);
    Item {
        id: format!("{module:?}|{n}"),
        group: Text::raw(group),
        title: Text::raw(title),
        subtitle: Text::raw(subtitle),
        details: vec![(t!("Herausgeber", "Publisher"), Text::raw("Beispiel GmbH")), (t!("Pfad", "Path"), Text::raw(r"C:\Program Files\Beispiel\sehr\langer\pfad\zur\datei.exe"))],
        tag: Some(([Severity::Warn, Severity::Neutral, Severity::Good][n % 3], Text::raw(["Wichtig", "Normal", "OK"][n % 3]))),
        size: (module == Module::Cleanup).then_some(734_003_200 * (n as u64 + 1)),
        from: if module == Module::Updates { "128.0.1".into() } else { String::new() },
        to: if module == Module::Updates { "129.0".into() } else { String::new() },
        selectable: listed,
        preselect: n % 3 != 2,
        on: toggles.then_some(n.is_multiple_of(3)),
        actions: match module {
            Module::Updates => vec![Action::Update, Action::Exclude],
            Module::Cleanup => vec![Action::Clean],
            Module::Optimize => vec![if n.is_multiple_of(3) { Action::Revert } else { Action::Apply }],
            Module::Startup => vec![Action::Disable, Action::Remove],
            Module::Programs => vec![Action::Uninstall],
            _ => Vec::new(),
        },
    }
}

fn sample(app: &mut App, page: Module, theme_choice: ThemeChoice) {
    app.user = UserSettings { theme: theme_choice, ..UserSettings::default() };
    app.lang = Lang::De;
    app.page = page;
    app.history.clear();
    let mut report = Report::default();
    report.push(Text::raw("Mozilla Firefox"), Status::Done, Text::raw("129.0"));
    report.push(Text::raw("7-Zip"), Status::Failed, Text::raw("Installationsprogramm meldet Fehler 1603"));
    app.history.push(omni_sys::history::Entry {
        at: 1,
        when: "2026-01-02 18:00".into(),
        module: Module::Updates,
        title: t!("Updates installieren (2)", "Install updates (2)"),
        dry_run: false,
        report: report.clone(),
        log: vec![(omni_core::Level::Info, Text::raw("winget upgrade --id Mozilla.Firefox"))],
    });
    app.last_report = Some(("Updates installieren (2)".into(), report));
    for m in SCAN_MODULES {
        let items: Vec<Item> = (0..6).map(|n| item(m, n)).collect();
        let state = ModuleState {
            selected: items.iter().filter(|i| i.preselect && i.selectable).map(|i| i.id.clone()).collect(),
            focused: (m == Module::Updates).then(|| items[0].id.clone()),
            result: Some(ScanResult { items, notes: Vec::new() }),
            scanning: false,
        };
        app.modules.insert(m, state);
    }
}

const PAGES: [Module; 10] = [
    Module::Overview, Module::Updates, Module::Cleanup, Module::Optimize, Module::Startup,
    Module::Programs, Module::Security, Module::System, Module::History, Module::Settings,
];

fn harness(page: Module, choice: ThemeChoice, size: [f32; 2], render: bool) -> Harness<'static> {
    let mut app: Option<App> = None;
    let builder = Harness::builder().with_size(eframe::egui::Vec2::from(size)).with_accessibility_check(false);
    let builder = if render { builder.wgpu() } else { builder };
    let mut h = builder.build_ui(move |ui| match app.as_mut() {
        // Fonts only become active on the next frame.
        None => {
            theme::fonts(ui.ctx());
            let mut a = App::new(ui.ctx());
            sample(&mut a, page, choice);
            app = Some(a);
        }
        Some(a) => a.draw(ui),
    });
    h.run_steps(4);
    h
}

#[test]
fn every_page_lays_out_at_minimum_size() {
    for page in PAGES {
        harness(page, ThemeChoice::Dark, [900.0, 560.0], false);
    }
}

#[test]
fn snapshots() {
    let Ok(dir) = std::env::var("OMNI_SNAPSHOT_DIR") else { return };
    for page in PAGES {
        for (name, choice) in [("light", ThemeChoice::Light), ("dark", ThemeChoice::Dark)] {
            let mut h = harness(page, choice, [1240.0, 780.0], true);
            let image = h.render().expect("render");
            image.save(format!("{dir}/{page:?}-{name}.png")).expect("save");
        }
    }
}

/// Real read only scans of this machine, rendered to pictures. Run on request:
/// `OMNI_SNAPSHOT_DIR=... cargo test -p omni-app live_pages -- --ignored --nocapture`
#[test]
#[ignore = "scans the machine it runs on"]
fn live_pages() {
    let Ok(dir) = std::env::var("OMNI_SNAPSHOT_DIR") else { return };
    let results: Vec<(Module, ScanResult)> = SCAN_MODULES
        .into_iter()
        .map(|m| {
            let started = std::time::Instant::now();
            let r = omni_sys::dispatch::scan(m, &omni_core::Ctx::silent());
            println!("{m:?}: {} items in {:?}", r.items.len(), started.elapsed());
            for (s, n) in &r.notes {
                println!("    {s:?}: {}", n.de);
            }
            (m, r)
        })
        .collect();
    for page in PAGES {
        let mut app: Option<App> = None;
        let results = results.clone();
        let mut h = Harness::builder()
            .with_size(eframe::egui::vec2(1240.0, 780.0))
            .with_accessibility_check(false)
            .wgpu()
            .build_ui(move |ui| match app.as_mut() {
                None => {
                    theme::fonts(ui.ctx());
                    let mut a = App::new(ui.ctx());
                    a.lang = Lang::De;
                    a.page = page;
                    for (m, r) in &results {
                        let state = a.state(*m);
                        state.selected = r.items.iter().filter(|i| i.preselect && i.selectable).map(|i| i.id.clone()).collect();
                        state.focused = (*m == Module::Optimize).then(|| r.items.first().map(|i| i.id.clone())).flatten();
                        state.result = Some(r.clone());
                    }
                    app = Some(a);
                }
                Some(a) => a.draw(ui),
            });
        h.run_steps(4);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        h.run_steps(2);
        h.render().expect("render").save(format!("{dir}/live-{page:?}.png")).expect("save");
    }
}
