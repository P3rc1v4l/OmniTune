//! Renders every page with sample data: a smoke test everywhere, and picture files when
//! `OMNI_SNAPSHOT_DIR` is set (needs a graphics adapter).
use egui_kittest::Harness;
use omni_core::settings::{ThemeChoice, UserSettings};
use omni_core::{Action, Item, Lang, Module, Report, ScanResult, Severity, Status, Text, t};

use omni_core::Job;
use omni_sys::dispatch::JobOutput;

use super::{App, ModuleState, Msg, Running, SCAN_MODULES, merge_exclusions, theme, uninstalled};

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
        changed: module == Module::Optimize && n.is_multiple_of(3),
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
            generation: 0,
            stale: None,
            partial: false,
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
            let mut a = App::new(ui.ctx(), false);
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
        // The smallest window, where clipping shows first.
        let mut h = harness(page, ThemeChoice::Light, [900.0, 560.0], true);
        h.render().expect("render").save(format!("{dir}/{page:?}-small.png")).expect("save");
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
                    let mut a = App::new(ui.ctx(), false);
                    a.lang = Lang::De;
                    a.user.onboarded = true;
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

/// An app with sample data and a running job, so that whatever a test asks for only gets queued
/// and nothing is started on this machine.
fn busy_app(ctx: &eframe::egui::Context, module: Module) -> App {
    let mut app = App::new(ctx, false);
    sample(&mut app, module, ThemeChoice::Dark);
    app.last_report = None;
    app.running = Some(Running {
        seq: 1,
        title: "x".into(),
        module,
        fraction: None,
        step: String::new(),
        dry_run: true,
        cancelling: false,
        uninstalling: Vec::new(),
        scan_only: false,
        saving: None,
        counted: false,
    });
    app
}

fn queued_exclusions(app: &App) -> Vec<Vec<String>> {
    app.queue
        .iter()
        .filter_map(|(job, _)| match job {
            Job::SaveMachineSettings { settings } => Some(settings.excluded.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn excluding_leaves_unsaved_settings_alone() {
    let mut app = busy_app(&Default::default(), Module::Updates);
    app.saved_machine = Default::default();
    app.machine = Default::default();
    app.machine.log_retention_days = 77;
    app.act(Module::Updates, Action::Exclude, vec!["a".into()]);
    app.act(Module::Updates, Action::Exclude, vec!["b".into()]);
    let Some((Job::SaveMachineSettings { settings }, _)) = app.queue.front() else { panic!("not queued") };
    assert_ne!(settings.log_retention_days, 77);
    assert_eq!(app.machine.log_retention_days, 77);
    // The second one builds on the first, which is not stored yet; so does saving the page.
    assert_eq!(queued_exclusions(&app), [vec!["a"], vec!["a", "b"]]);
    app.save_machine(app.machine.clone());
    assert_eq!(queued_exclusions(&app)[2], ["a", "b"]);
}

#[test]
fn exclusions_merge_into_edited_settings() {
    let list = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let mut edited = list(&["old", "typed"]);
    merge_exclusions(&mut edited, &list(&["old", "taken-out"]), &list(&["taken-out", "new"]));
    assert_eq!(edited, ["typed", "new"]);
}

#[test]
fn outdated_scans_are_dropped() {
    let mut app = busy_app(&Default::default(), Module::Security);
    let scan = |id: &str| ScanResult { items: vec![Item { id: id.into(), ..Item::default() }], notes: Vec::new() };
    let state = app.state(Module::Security);
    state.generation = 5;
    state.scanning = true;
    app.running.as_mut().unwrap().scan_only = true;
    // The administrator's scan replaces the one still under way.
    let output = JobOutput { scan: Some(scan("admin")), ..JobOutput::default() };
    app.handle(Msg::Done { seq: 1, output, not_started: false });
    app.handle(Msg::Scanned { module: Module::Security, generation: 5, result: scan("old") });
    let state = app.state(Module::Security);
    assert_eq!(state.items()[0].id, "admin");
    assert!(!state.scanning);
    assert!(app.last_report.is_none());
    app.handle(Msg::Scanned { module: Module::Security, generation: 6, result: scan("new") });
    assert_eq!(app.state(Module::Security).items()[0].id, "new");
}

#[test]
fn declined_administrator_prompt_drops_waiting_jobs() {
    let mut app = busy_app(&Default::default(), Module::Programs);
    app.running.as_mut().unwrap().uninstalling = vec!["app".into()];
    app.run(Job::Clean { ids: vec!["x".into()] });
    let mut output = JobOutput::default();
    output.report.push(Text::raw("x"), Status::Failed, Text::default());
    app.handle(Msg::Done { seq: 1, output, not_started: true });
    assert!(app.queue.is_empty() && app.running.is_none());
    assert!(app.leftovers.is_none() && app.leftover_queue.is_empty());
    assert!(app.state(Module::Programs).result.is_some(), "nothing changed, so the list stays");
    let states: Vec<Status> = app.last_report.unwrap().1.outcomes.iter().map(|o| o.status).collect();
    assert_eq!(states, [Status::Failed, Status::Skipped]);
}

#[test]
fn leftovers_are_searched_only_for_removed_apps() {
    let mut report = Report::default();
    for s in [Status::Done, Status::Failed, Status::DoneRebootRequired, Status::Cancelled] {
        report.push(Text::raw("x"), s, Text::default());
    }
    let ids = ["a", "b", "c", "d"].map(String::from).to_vec();
    assert_eq!(uninstalled(ids, &report), ["a", "c"]);
}

#[test]
fn failed_leftover_search_is_shown() {
    let mut app = busy_app(&Default::default(), Module::Programs);
    app.leftovers = Some(super::Leftovers { app_id: "a".into(), result: None, selected: Default::default() });
    let result = ScanResult { items: Vec::new(), notes: vec![(Severity::Warn, Text::raw("unreadable"))] };
    app.handle(Msg::Leftovers { app_id: "a".into(), result });
    assert!(app.leftovers.as_ref().is_some_and(|l| l.result.is_some()));
    app.handle(Msg::Leftovers { app_id: "a".into(), result: ScanResult::default() });
    assert!(app.leftovers.is_none());
}

#[test]
fn open_menu_stays_with_its_item() {
    use egui_kittest::kittest::Queryable;
    use std::{cell::RefCell, rc::Rc};

    let app: Rc<RefCell<Option<App>>> = Rc::default();
    let shown = app.clone();
    let mut h = Harness::builder().with_size(eframe::egui::vec2(1240.0, 780.0)).with_accessibility_check(false).build_ui(move |ui| {
        let mut slot = shown.borrow_mut();
        match slot.as_mut() {
            None => {
                theme::fonts(ui.ctx());
                let mut a = App::new(ui.ctx(), false);
                sample(&mut a, Module::Updates, ThemeChoice::Dark);
                let items = &mut a.state(Module::Updates).result.as_mut().unwrap().items;
                for (n, item) in items.iter_mut().enumerate() {
                    item.title = Text::raw(format!("Row{n}"));
                }
                a.state(Module::Updates).focused = None;
                *slot = Some(a);
            }
            Some(a) => a.draw(ui),
        }
    });
    h.run_steps(4);
    h.get_by_role_and_label(eframe::egui::accesskit::Role::Button, "Row2").click_secondary();
    h.run_steps(3);
    // Two rows above vanish while the menu is open.
    let removed = |app: &mut App| {
        let state = app.state(Module::Updates);
        state.result.as_mut().unwrap().items.drain(..2);
        state.focused = None;
    };
    removed(app.borrow_mut().as_mut().unwrap());
    h.run_steps(3);
    h.get_by_label("Name kopieren").click();
    h.run_steps(1);
    let copied = h.output().platform_output.commands.iter().any(
        |c| matches!(c, eframe::egui::OutputCommand::CopyText(t) if t == "Row2"),
    );
    assert!(copied, "{:?}", h.output().platform_output.commands);
}

#[test]
fn scan_by_another_administrator_keeps_own_startup_entries() {
    let own = "HKCU-Run|mine";
    let scan_with = |notes: Vec<(Severity, Text)>| {
        let mut app = busy_app(&Default::default(), Module::Startup);
        assert!(!omni_sys::dispatch::needs_admin(&Job::RemoveStartup { id: own.into() }));
        app.state(Module::Startup).result.as_mut().unwrap().items =
            [own, "machine|gone"].map(|id| Item { id: id.into(), ..Item::default() }).to_vec();
        let scan = ScanResult { items: vec![Item { id: "machine|new".into(), ..Item::default() }], notes };
        app.handle(Msg::Done { seq: 1, output: JobOutput { scan: Some(scan), ..JobOutput::default() }, not_started: false });
        let state = app.state(Module::Startup);
        let notes = state.result.as_ref().unwrap().notes.len();
        (state.items().iter().map(|i| i.id.clone()).collect::<Vec<_>>(), notes)
    };
    let foreign = vec![(Severity::Warn, omni_sys::optimize::foreign_scan_text())];
    assert_eq!(scan_with(foreign), (vec!["machine|new".to_string(), own.to_string()], 0));
    // Same account: what is missing is really gone.
    assert_eq!(scan_with(Vec::new()), (vec!["machine|new".to_string()], 0));
}

#[test]
fn cached_rows_cannot_be_acted_on() {
    let mut app = busy_app(&Default::default(), Module::Cleanup);
    app.state(Module::Cleanup).stale = Some(1);
    app.act(Module::Cleanup, Action::Clean, vec!["x".into()]);
    assert!(app.confirm.is_none() && app.queue.is_empty());
    assert!(super::start::recommendations(&app).iter().all(|r| r.module != Module::Cleanup));
    assert_eq!(super::start::health(&app, Module::Cleanup), super::start::Health::Unknown);
    // The fresh scan unlocks them and ticks what is recommended.
    app.state(Module::Cleanup).generation = 1;
    let fresh = ScanResult { items: vec![Item { id: "new".into(), preselect: true, selectable: true, ..Item::default() }], notes: Vec::new() };
    app.handle(Msg::Scanned { module: Module::Cleanup, generation: 1, result: fresh });
    let state = app.state(Module::Cleanup);
    assert!(state.stale.is_none() && state.selected.contains("new"));
    app.act(Module::Cleanup, Action::Clean, vec!["new".into()]);
    assert!(app.confirm.is_some());
}

#[test]
fn late_sources_add_to_the_early_list() {
    let mut app = busy_app(&Default::default(), Module::Updates);
    let scan = |ids: &[&str]| ScanResult {
        items: ids.iter().map(|id| Item { id: id.to_string(), preselect: true, selectable: true, ..Item::default() }).collect(),
        notes: Vec::new(),
    };
    let state = app.state(Module::Updates);
    state.result = None;
    state.generation = 1;
    state.scanning = true;
    app.handle(Msg::Early { module: Module::Updates, generation: 1, result: scan(&["a", "b"]) });
    assert!(app.state(Module::Updates).scanning);
    app.state(Module::Updates).selected.remove("a");
    app.handle(Msg::Scanned { module: Module::Updates, generation: 1, result: scan(&["a", "b", "late"]) });
    let state = app.state(Module::Updates);
    let mut ticked: Vec<&str> = state.selected.iter().map(String::as_str).collect();
    ticked.sort_unstable();
    assert_eq!(ticked, ["b", "late"]);
    assert!(!state.scanning && !state.partial);
}

#[test]
fn search_leads_to_pages_settings_and_rows() {
    use super::shell::{Target, jump, search};
    let mut app = busy_app(&Default::default(), Module::Overview);
    let hits = search(&app, "firefox");
    assert!(hits.iter().any(|h| matches!(h.3, Target::Item(Module::Updates, _))));
    assert!(search(&app, "akzent").iter().any(|h| matches!(h.3, Target::Setting(_))));
    assert!(search(&app, "  ").is_empty());
    let target = search(&app, "firefox").into_iter().find(|h| matches!(h.3, Target::Item(..))).unwrap().3;
    jump(&mut app, target);
    assert_eq!(app.page, Module::Updates);
    assert!(app.search.is_empty() && app.state(Module::Updates).focused.is_some());
}

/// The assistant, step by step, as pictures (see `snapshots`).
#[test]
fn assistant_lays_out_and_can_be_skipped() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::var("OMNI_SNAPSHOT_DIR").ok();
    for step in 0..4 {
        let mut app: Option<App> = None;
        let builder = Harness::builder().with_size(eframe::egui::vec2(900.0, 560.0)).with_accessibility_check(false);
        let builder = if dir.is_some() { builder.wgpu() } else { builder };
        let mut h = builder.build_ui(move |ui| match app.as_mut() {
            None => {
                theme::fonts(ui.ctx());
                let mut a = App::new(ui.ctx(), false);
                sample(&mut a, Module::Overview, ThemeChoice::Light);
                a.wizard = Some(super::onboarding::Wizard { step });
                app = Some(a);
            }
            Some(a) => a.draw(ui),
        });
        h.run_steps(4);
        if let Some(dir) = &dir {
            h.render().expect("render").save(format!("{dir}/onboarding-{step}.png")).expect("save");
        }
        h.get_by_label("Überspringen").click();
        h.run_steps(3);
        assert!(h.query_by_label("Überspringen").is_none());
    }
}

#[test]
fn unchecked_areas_never_count_as_fine() {
    use super::start::{Health, health};
    let mut app = busy_app(&Default::default(), Module::Updates);
    let set = |app: &mut App, notes: Vec<(Severity, Text)>, partial: bool| {
        let state = app.state(Module::Updates);
        state.result = Some(ScanResult { items: Vec::new(), notes });
        state.partial = partial;
        state.scanning = partial;
    };
    set(&mut app, Vec::new(), false);
    assert_eq!(health(&app, Module::Updates), Health::Good);
    // The scan crashed, a source failed, only the fast sources answered.
    for (notes, partial) in [
        (vec![(Severity::Critical, Text::raw("x"))], false),
        (vec![(Severity::Warn, Text::raw("offline"))], false),
        (Vec::new(), true),
    ] {
        set(&mut app, notes, partial);
        assert_eq!(health(&app, Module::Updates), Health::Unknown);
    }
}

#[test]
fn a_failure_stays_in_the_summary_after_later_jobs() {
    let mut app = busy_app(&Default::default(), Module::Updates);
    app.running.as_mut().unwrap().counted = true;
    app.run(Job::Clean { ids: vec!["x".into()] });
    let mut output = JobOutput::default();
    output.report.push(Text::raw("Firefox"), Status::Failed, Text::raw("1603"));
    // Not started for real: the queued job is only recorded as skipped.
    app.handle(Msg::Done { seq: 1, output, not_started: false });
    app.running = Some(Running { seq: 2, title: "y".into(), module: Module::Cleanup, fraction: None, step: String::new(), dry_run: true, cancelling: false, uninstalling: Vec::new(), scan_only: false, saving: None, counted: true });
    let mut output = JobOutput::default();
    output.report.push(Text::raw("Temp"), Status::Done, Text::default());
    app.handle(Msg::Done { seq: 2, output, not_started: false });
    assert_eq!(app.batch.len(), 2);
    assert_eq!(app.batch[0].report.failed(), 1);
}

fn commands(h: &Harness<'_>) -> Vec<eframe::egui::ViewportCommand> {
    h.output().viewport_output.values().flat_map(|v| v.commands.clone()).collect()
}

#[test]
fn the_own_window_frame_moves_resizes_and_stays_usable_under_a_dialog() {
    use eframe::egui::{Event, Modifiers, PointerButton, ViewportCommand, pos2};
    use egui_kittest::kittest::Queryable;
    let press = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let mut h = harness(Module::Overview, ThemeChoice::Dark, [1240.0, 780.0], false);

    // Dragging the title bar moves the window.
    h.event(Event::PointerMoved(pos2(180.0, 20.0)));
    h.event(press(pos2(180.0, 20.0), true));
    h.step();
    h.event(Event::PointerMoved(pos2(240.0, 60.0)));
    h.step();
    assert!(commands(&h).contains(&ViewportCommand::StartDrag), "{:?}", commands(&h));
    h.event(press(pos2(240.0, 60.0), false));
    h.run_steps(2);

    // Pressing on an edge resizes it.
    h.event(Event::PointerMoved(pos2(1.0, 400.0)));
    h.step();
    h.event(press(pos2(1.0, 400.0), true));
    h.step();
    assert!(commands(&h).iter().any(|c| matches!(c, ViewportCommand::BeginResize(_))), "{:?}", commands(&h));
    h.event(press(pos2(1.0, 400.0), false));
    h.run_steps(2);

    // With a dialog open the window can still be minimised.
    let mut app: Option<App> = None;
    let mut h = Harness::builder().with_size(eframe::egui::vec2(1240.0, 780.0)).with_accessibility_check(false).build_ui(move |ui| match app.as_mut() {
        None => {
            theme::fonts(ui.ctx());
            let mut a = App::new(ui.ctx(), false);
            sample(&mut a, Module::Updates, ThemeChoice::Dark);
            a.act(Module::Updates, Action::Update, vec!["Updates|0".into()]);
            app = Some(a);
        }
        Some(a) => a.draw(ui),
    });
    h.run_steps(4);
    let button = h.query_all_by_label("Minimieren").last().expect("button").rect().center();
    h.event(Event::PointerMoved(button));
    h.step();
    h.event(press(button, true));
    h.step();
    h.event(press(button, false));
    h.step();
    assert!(commands(&h).contains(&ViewportCommand::Minimized(true)), "{:?}", commands(&h));
}

/// Narrow, scaled, English, dialogs and the search as pictures (see `snapshots`).
#[test]
fn more_snapshots() {
    let Ok(dir) = std::env::var("OMNI_SNAPSHOT_DIR") else { return };
    type Set = fn(&mut App);
    let shots: [(&str, [f32; 2], Set); 19] = [
        ("x-start-620", [900.0, 620.0], |_| {}),
        ("x-start-scaled", [600.0, 413.0], |_| {}),
        ("x-updates-scaled", [600.0, 413.0], |a| a.page = Module::Updates),
        ("x-settings-scaled", [600.0, 413.0], |a| a.page = Module::Settings),
        ("x-start-en", [1240.0, 780.0], |a| a.lang = Lang::En),
        ("x-settings-en", [900.0, 620.0], |a| {
            a.lang = Lang::En;
            a.page = Module::Settings;
        }),
        ("x-behaviour", [1240.0, 780.0], |a| {
            a.page = Module::Settings;
            a.settings_tab = super::settings::Tab::Behaviour;
        }),
        ("x-updates-tab", [1240.0, 780.0], |a| {
            a.page = Module::Settings;
            a.settings_tab = super::settings::Tab::Updates;
        }),
        ("x-maintenance", [1240.0, 780.0], |a| {
            a.page = Module::Settings;
            a.settings_tab = super::settings::Tab::Maintenance;
            a.machine.schedule.frequency = omni_core::settings::Frequency::Weekly;
        }),
        ("x-data", [900.0, 620.0], |a| {
            a.page = Module::Settings;
            a.settings_tab = super::settings::Tab::Data;
        }),
        ("x-about", [900.0, 620.0], |a| {
            a.page = Module::Settings;
            a.settings_tab = super::settings::Tab::About;
        }),
        ("x-search", [1240.0, 780.0], |a| a.search = "fire".into()),
        ("x-confirm", [900.0, 620.0], |a| a.act(Module::Cleanup, Action::Clean, vec!["Cleanup|0".into()])),
        ("x-result", [1240.0, 780.0], |a| {
            let mut report = Report::default();
            report.push(Text::raw("Firefox"), Status::Done, Text::default());
            report.push(Text::raw("7-Zip"), Status::Failed, Text::raw("Fehler 1603"));
            a.batch.push(super::Done { module: Module::Updates, dry_run: false, report });
        }),
        ("x-restart", [900.0, 620.0], |a| {
            let mut report = Report::default();
            report.push(Text::raw("Treiber"), Status::DoneRebootRequired, Text::default());
            a.batch.push(super::Done { module: Module::Updates, dry_run: false, report });
        }),
        ("x-restart-planned", [900.0, 620.0], |a| a.restart_at = Some(crate::cache::now() + 45_000)),
        ("x-confirm-update", [900.0, 620.0], |a| a.act(Module::Updates, Action::Update, vec!["Updates|0".into()])),
        ("x-onboarding-look", [900.0, 620.0], |a| a.wizard = Some(super::onboarding::Wizard { step: 1 })),
        ("x-onboarding-safety", [900.0, 620.0], |a| {
            a.wizard = Some(super::onboarding::Wizard { step: 3 });
            a.machine.schedule.frequency = omni_core::settings::Frequency::Weekly;
        }),
    ];
    for (name, size, set) in shots {
        let mut app: Option<App> = None;
        let mut h = Harness::builder().with_size(eframe::egui::Vec2::from(size)).with_accessibility_check(false).wgpu().build_ui(move |ui| match app.as_mut() {
            None => {
                theme::fonts(ui.ctx());
                let mut a = App::new(ui.ctx(), false);
                sample(&mut a, Module::Overview, ThemeChoice::Light);
                set(&mut a);
                app = Some(a);
            }
            Some(a) => a.draw(ui),
        });
        h.run_steps(5);
        h.render().expect("render").save(format!("{dir}/{name}.png")).expect("save");
    }
}

/// All areas at once, as the program does on start. Run on request.
#[test]
#[ignore = "scans the machine it runs on"]
fn live_parallel_scan() {
    let started = std::time::Instant::now();
    let threads: Vec<_> = SCAN_MODULES
        .into_iter()
        .map(|m| std::thread::spawn(move || (m, omni_sys::dispatch::scan(m, &omni_core::Ctx::silent()), std::time::Instant::now())))
        .collect();
    for t in threads {
        let (m, r, at) = t.join().expect("scan");
        println!("{m:?}: {} items after {:?}", r.items.len(), at - started);
        for (s, n) in &r.notes {
            println!("    {s:?}: {}", n.de);
        }
        assert!(!r.items.is_empty(), "{m:?}");
    }
}

#[test]
fn hidden_recommendations_return_only_with_something_new() {
    use super::start::{hide, recommendations};
    let mut app = busy_app(&Default::default(), Module::Overview);
    let updates = |app: &App| recommendations(app).into_iter().find(|r| r.module == Module::Updates);
    let found = updates(&app).expect("updates recommended");
    hide(&mut app, found.module, &found.keys);
    assert!(updates(&app).is_none());
    // A newer version of the same program is something new.
    app.state(Module::Updates).result.as_mut().unwrap().items[0].to = "130.0".into();
    assert_eq!(updates(&app).expect("back").keys.len(), 1);
}

#[test]
fn critical_findings_cannot_be_hidden() {
    use super::start::{hide, recommendations};
    let mut app = busy_app(&Default::default(), Module::Overview);
    let items = &mut app.state(Module::Security).result.as_mut().unwrap().items;
    items[0].tag = Some((Severity::Critical, Text::raw("x")));
    let found = recommendations(&app).into_iter().find(|r| r.module == Module::Security).unwrap();
    hide(&mut app, Module::Security, &found.keys);
    let left = recommendations(&app).into_iter().find(|r| r.module == Module::Security).unwrap();
    assert_eq!(left.keys.len(), 1);
}

#[test]
fn settings_survive_export_and_import() {
    let path = std::env::temp_dir().join(format!("omni-backup-{}.json", std::process::id()));
    let mut app = busy_app(&Default::default(), Module::Settings);
    app.backup_path = path.display().to_string();
    app.user.scale = 130;
    app.saved_machine.log_retention_days = 90;
    app.export_settings();
    app.user.scale = 100;
    app.machine.log_retention_days = 7;
    app.import_settings();
    assert_eq!((app.user.scale, app.machine.log_retention_days), (130, 90));
    std::fs::write(&path, "{}").unwrap();
    app.user.scale = 115;
    app.import_settings();
    assert_eq!(app.user.scale, 115, "a wrong file changes nothing");
    assert_eq!(app.backup_message.as_ref().unwrap().0, Severity::Critical);
    let _ = std::fs::remove_file(path);
}

#[test]
fn skipped_and_cancelled_steps_are_not_reported_as_done() {
    use egui_kittest::kittest::Queryable;
    let mut report = Report::default();
    report.push(Text::raw("a"), Status::Done, Text::default());
    report.push(Text::raw("b"), Status::Skipped, Text::default());
    report.push(Text::raw("c"), Status::Cancelled, Text::default());
    let mut app: Option<App> = None;
    let mut h = Harness::builder().with_size(eframe::egui::vec2(1240.0, 800.0)).with_accessibility_check(false).build_ui(move |ui| match app.as_mut() {
        None => {
            theme::fonts(ui.ctx());
            let mut a = App::new(ui.ctx(), false);
            sample(&mut a, Module::Overview, ThemeChoice::Light);
            a.batch = vec![super::Done { module: Module::Updates, dry_run: false, report: report.clone() }];
            app = Some(a);
        }
        Some(a) => a.draw(ui),
    });
    h.run_steps(4);
    for label in ["Nicht alles erledigt", "Updates installiert: 1  ·  Übersprungen: 1  ·  Abgebrochen: 1"] {
        assert!(h.query_by_label(label).is_some(), "{label}");
    }
    assert!(h.query_by_label("Fertig").is_none());
}
