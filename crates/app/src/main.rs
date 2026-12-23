//! OmniTune: one executable for the window, the elevated worker, the scheduled maintenance and a
//! few command line switches.
#![cfg_attr(not(test), windows_subsystem = "windows")]

mod exec;
mod ipc;
mod runner;
mod scheduled;
mod ui;
mod worker;

use eframe::egui;

fn window() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(omni_core::product::NAME)
            .with_app_id("ALERION.OmniTune")
            .with_inner_size([1240.0, 780.0])
            .with_min_inner_size([900.0, 560.0]),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        omni_core::product::NAME,
        options,
        Box::new(|cc| {
            ui::theme::fonts(&cc.egui_ctx);
            Ok(Box::new(ui::App::new(&cc.egui_ctx)))
        }),
    )
}

/// Creates the protected data folder and takes over data from Update Center 1.x.
fn migrate() -> std::io::Result<()> {
    use omni_sys::{paths, store};
    store::harden(&paths::machine_data())?;
    let legacy = paths::program_data().join(omni_core::product::LEGACY_DATA);
    if legacy.is_dir() && !store::is_reparse(&legacy) {
        omni_sys::migrate::run(&legacy, &paths::machine_data(), &paths::user_data())?;
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dry_run = args.iter().any(|a| a == "--dry-run");
    let code = match args.first().map(String::as_str) {
        Some("--worker") => args.get(1).map_or(2, |name| worker::run(name)),
        Some("--scheduled") => scheduled::run(dry_run),
        // Used by the installer and the uninstaller (elevated).
        Some("--migrate") => i32::from(migrate().is_err()),
        Some("--apply-schedule") => {
            i32::from(omni_sys::schedule::apply(&omni_sys::store::machine_settings()).is_err())
        }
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
