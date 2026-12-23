//! `--scheduled`: unattended maintenance from the protected settings.
use std::time::Duration;

use omni_core::job::Job;
use omni_core::settings::{Frequency, NEVER_UNATTENDED};
use omni_core::{Action, Cancel, Module, Status, t};
use omni_sys::{dispatch, history, store};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

use crate::exec;

fn on_low_battery(min_percent: u8) -> bool {
    let mut s = SYSTEM_POWER_STATUS::default();
    // SAFETY: fills the given struct.
    if unsafe { GetSystemPowerStatus(&mut s) }.is_err() {
        return false;
    }
    s.ACLineStatus == 0 && s.BatteryLifePercent != 255 && s.BatteryLifePercent < min_percent
}

pub fn run(dry_run: bool) -> i32 {
    if !store::is_elevated() {
        return 3;
    }
    let settings = store::machine_settings();
    // A task that outlived its deletion must not do anything.
    if settings.schedule.frequency == Frequency::Off {
        return 0;
    }
    history::prune(settings.log_retention_days);
    let title = t!("Geplante Wartung", "Scheduled maintenance");
    let postpone = if on_low_battery(settings.min_battery_percent) {
        Some(t!("Akkustand zu niedrig.", "Battery too low."))
    } else if store::user_is_busy() {
        Some(t!(
            "Ein Vollbildprogramm läuft (Spiel, Video oder Präsentation).",
            "A full screen program is running (game, video or presentation)."
        ))
    } else {
        None
    };
    if let Some(why) = postpone {
        let mut report = omni_core::Report::default();
        report.push(title.clone(), Status::Skipped, why);
        let _ = history::record(true, Module::Overview, title, dry_run, report, Vec::new());
        return 0;
    }
    let cancel = Cancel::default();
    // Never let an unattended run hang forever.
    let watchdog = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(5 * 3600));
        watchdog.cancel();
    });
    let mut failed = 0;
    if settings.schedule.install_updates {
        let ctx = omni_core::Ctx::new(|_| {}, cancel.clone(), dry_run);
        let ids: Vec<String> = dispatch::scan(Module::Updates, &ctx)
            .items
            .into_iter()
            .filter(|i| i.preselect && i.actions.contains(&Action::Update) && !settings.excluded.contains(&i.id))
            .map(|i| i.id)
            .collect();
        if !ids.is_empty() {
            failed += exec::execute(&Job::Update { ids }, dry_run, cancel.clone(), |_| {}).report.failed();
        }
    }
    let mut ids = settings.schedule.cleanup.clone();
    ids.retain(|id| !NEVER_UNATTENDED.contains(&id.as_str()));
    if !ids.is_empty() {
        let job = Job::Clean { ids };
        failed += exec::execute(&job, dry_run, cancel, |_| {}).report.failed();
    }
    i32::from(failed > 0)
}
