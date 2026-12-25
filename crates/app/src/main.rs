//! OmniTune: one executable for the window, the elevated worker, the scheduled maintenance and a
//! few command line switches.
#![cfg_attr(not(test), windows_subsystem = "windows")]

mod cache;
mod exec;
mod ipc;
mod runner;
mod scheduled;
mod setup_ui;
mod ui;
mod worker;

use eframe::egui;

/// Neutral placeholder (petrol square with a ring), matching assets/OmniTune.ico.
fn icon() -> egui::IconData {
    const N: u32 = 64;
    let n = N as f32;
    let rgba = (0..N * N)
        .flat_map(|i| {
            let (x, y) = ((i % N) as f32 + 0.5, (i / N) as f32 + 0.5);
            let r = n * 0.22;
            let (cx, cy) = (x.clamp(r, n - r), y.clamp(r, n - r));
            let d = (x - n / 2.0).hypot(y - n / 2.0);
            if (x - cx).hypot(y - cy) > r {
                [0, 0, 0, 0]
            } else if (n * 0.20..=n * 0.31).contains(&d) {
                [251, 250, 247, 255]
            } else {
                [15, 122, 98, 255]
            }
        })
        .collect();
    egui::IconData { rgba, width: N, height: N }
}

fn window() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(omni_core::product::NAME)
            .with_app_id("ALERION.OmniTune")
            .with_icon(icon())
            .with_inner_size([1240.0, 780.0])
            .with_min_inner_size([900.0, 620.0])
            // The window draws its own title bar.
            .with_decorations(false),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        omni_core::product::NAME,
        options,
        Box::new(|cc| {
            ui::theme::fonts(&cc.egui_ctx);
            Ok(Box::new(ui::App::new(&cc.egui_ctx, true)))
        }),
    )
}

fn notify() -> i32 {
    use omni_core::{Action, Ctx, Lang, Module};
    use omni_sys::{dispatch, notify, store};
    // Sign-in is busy enough; the network needs a moment as well.
    std::thread::sleep(std::time::Duration::from_secs(120));
    if store::user_is_busy() {
        return 0;
    }
    let found = dispatch::scan(Module::Updates, &Ctx::silent());
    // What was hidden on the start page stays quiet here too.
    let hidden: Vec<String> =
        store::user_settings().hidden.into_iter().filter(|h| h.module == Module::Updates).flat_map(|h| h.keys).collect();
    let ids: Vec<String> = found
        .items
        .iter()
        .filter(|i| i.preselect && i.actions.contains(&Action::Update))
        .map(|i| format!("{}@{}", i.id, i.to))
        .filter(|key| !hidden.contains(key))
        .collect();
    if store::user_is_busy() || !notify::is_news(&ids) {
        return 0;
    }
    let de = store::user_settings().language.unwrap_or_else(store::system_language) == Lang::De;
    let n = ids.len();
    let body = match (de, n) {
        (true, 1) => "1 Update wartet. Öffne OmniTune, um es zu installieren.".to_string(),
        (true, _) => format!("{n} Updates warten. Öffne OmniTune, um sie zu installieren."),
        (false, 1) => "1 update is waiting. Open OmniTune to install it.".to_string(),
        (false, _) => format!("{n} updates are waiting. Open OmniTune to install them."),
    };
    i32::from(notify::show(omni_core::product::NAME, &body).is_err())
}

/// Creates the protected data folder and takes over data from Update Center 1.x.
fn migrate() -> std::io::Result<()> {
    use omni_sys::{paths, store};
    store::harden(&paths::machine_data())?;
    // The installer has just been told to keep everything in one folder.
    if paths::root().is_some() {
        omni_sys::migrate::relocate(&paths::default_machine_data(), &paths::machine_data())?;
        omni_sys::migrate::relocate(&paths::default_user_data(), &paths::user_data())?;
        if omni_sys::notify::enabled() {
            omni_sys::notify::set_enabled(true).map_err(std::io::Error::other)?;
        }
    }
    let legacy = paths::program_data().join(omni_core::product::LEGACY_DATA);
    if legacy.is_dir() && !store::is_reparse(&legacy) {
        omni_sys::migrate::run(&legacy, &paths::machine_data(), &paths::user_data())?;
    }
    Ok(())
}

/// `--install` and `--uninstall`: asks for administrator rights if needed and runs from a place
/// other programs cannot write to.
fn setup(args: &[String]) -> i32 {
    use omni_sys::setup::{self, Options};
    let install = args[0] == "--install";
    let options = match Options::parse(&args[1..]) {
        Ok(options) => options,
        Err(e) => {
            eprintln!("{e}");
            return 64;
        }
    };
    if !omni_sys::store::is_elevated() {
        let code = setup::elevate(args);
        if code != 0 {
            eprintln!("OmniTune setup failed (code {code}), see install.log");
        }
        return code;
    }
    if !install {
        return setup::uninstall(&options);
    }
    if let Some(code) = setup::relocate_installer(args) {
        return code;
    }
    let extras = setup::Extras {
        files: &[
            ("LICENSE", include_str!("../../../LICENSE")),
            ("THIRD_PARTY_LICENSES.txt", include_str!("../../../THIRD_PARTY_LICENSES.txt")),
        ],
    };
    setup::install(&options, &extras, setup_ui::ask)
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // The setup file is this program under another name.
    let setup_file = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()))
        .is_some_and(|n| n.starts_with("omnitune-setup"));
    if setup_file && args.is_empty() {
        args.push("--install".into());
    }
    if matches!(args.first().map(String::as_str), Some("--install" | "--uninstall")) {
        std::process::exit(setup(&args));
    }
    let dry_run = args.iter().any(|a| a == "--dry-run");
    // Elevated (window started "as administrator" included): clean the inherited environment
    // before anything else runs.
    if args.first().is_none_or(|a| a != "--version")
        && omni_sys::store::is_elevated()
        && omni_sys::elevated::harden_process().is_err()
    {
        std::process::exit(4);
    }
    let code = match args.first().map(String::as_str) {
        Some("--worker") => args.get(1).map_or(2, |name| worker::run(name)),
        Some("--scheduled") => scheduled::run(dry_run),
        // From the Run entry at sign-in: look once, tell, end.
        Some("--notify") => notify(),
        // Used by the installer and the uninstaller (elevated).
        Some("--migrate") => i32::from(migrate().is_err()),
        Some("--apply-schedule") => {
            i32::from(omni_sys::schedule::apply(&omni_sys::store::machine_settings()).is_err())
        }
        // For the installation test: may this copy ask for administrator rights?
        Some("--check-install") => i32::from(!omni_sys::store::is_installed_copy()),
        Some("--remove-schedule") => {
            let off = omni_core::settings::MachineSettings::default();
            i32::from(omni_sys::schedule::apply(&off).is_err())
        }
        Some("--version") => {
            println!("{}", omni_core::product::VERSION);
            0
        }
        _ => i32::from(window().is_err()),
    };
    std::process::exit(code);
}
