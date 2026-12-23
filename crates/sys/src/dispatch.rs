//! Executes a [`Job`]. The same code runs in the UI process (unelevated jobs), in the elevated
//! worker and in the scheduled mode.
use omni_core::job::{Job, Maintenance};
use omni_core::{Ctx, Module, Report, ScanResult, Status, Text, t};

use crate::{cleanup, optimize, programs, security, startup, store, system, updates};

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct JobOutput {
    pub report: Report,
    pub scan: Option<ScanResult>,
}

fn report(report: Report) -> JobOutput {
    JobOutput { report, scan: None }
}

/// Like [`scan`], but a slow source does not hold back what is already known.
pub fn scan_with(module: Module, ctx: &Ctx, early: &dyn Fn(ScanResult)) -> ScanResult {
    match module {
        Module::Updates => updates::scan_with(ctx, &store::machine_settings(), early),
        _ => scan(module, ctx),
    }
}

/// Read only; safe to call unelevated (items that need more rights are noted).
pub fn scan(module: Module, ctx: &Ctx) -> ScanResult {
    match module {
        Module::Updates => updates::scan(ctx, &store::machine_settings()),
        Module::Cleanup => cleanup::scan(ctx),
        Module::Programs => programs::scan(ctx),
        Module::Startup => startup::scan(ctx),
        Module::Optimize => optimize::scan(ctx),
        Module::Security => security::status(ctx),
        Module::System => system::status(ctx),
        Module::Overview | Module::History | Module::Settings => ScanResult::default(),
    }
}

pub fn needs_admin(job: &Job) -> bool {
    match job {
        Job::AddStartup { .. } => false,
        Job::SetStartup { id, .. } | Job::RemoveStartup { id } => startup::needs_admin(id),
        Job::Maintain { task: Maintenance::FlushDns | Maintenance::NetworkTest } => false,
        _ => true,
    }
}

pub fn title(job: &Job) -> (Module, Text) {
    match job {
        Job::Update { ids } => {
            let n = ids.len();
            (Module::Updates, t!("Updates installieren ({n})", "Install updates ({n})"))
        }
        Job::Clean { .. } => (Module::Cleanup, t!("Bereinigung", "Cleanup")),
        Job::Uninstall { .. } => (Module::Programs, t!("Deinstallieren", "Uninstall")),
        Job::Reinstall { .. } => (Module::Programs, t!("Neu installieren", "Reinstall")),
        Job::RemoveLeftovers { .. } => (Module::Programs, t!("Reste entfernen", "Remove leftovers")),
        Job::SetStartup { .. } | Job::RemoveStartup { .. } | Job::AddStartup { .. } => {
            (Module::Startup, t!("Autostart ändern", "Change startup"))
        }
        Job::ApplyTweaks { .. } => (Module::Optimize, t!("Optimierungen anwenden", "Apply tweaks")),
        Job::RevertTweaks { .. } => (Module::Optimize, t!("Optimierungen zurücknehmen", "Revert tweaks")),
        Job::RevertAllTweaks => (Module::Optimize, t!("Alle Optimierungen zurücknehmen", "Revert all tweaks")),
        Job::SecurityScan { .. } => (Module::Security, t!("Sicherheitsprüfung", "Security scan")),
        Job::Maintain { .. } => (Module::System, t!("Systemwartung", "Maintenance")),
        Job::SaveMachineSettings { .. } => (Module::Settings, t!("Einstellungen speichern", "Save settings")),
        Job::Scan { module } => (*module, t!("Prüfen", "Scan")),
    }
}

pub fn run(job: &Job, ctx: &Ctx) -> JobOutput {
    // Every job that will be recorded also drops what is too old by now, with or without the
    // scheduled maintenance.
    if !ctx.dry_run && !matches!(job, Job::Scan { .. } | Job::SaveMachineSettings { .. }) {
        crate::history::prune(store::machine_settings().log_retention_days);
    }
    match job {
        Job::Update { ids } => report(updates::apply(ctx, ids, &store::machine_settings())),
        Job::Clean { ids } => report(cleanup::clean(ctx, ids)),
        Job::Uninstall { ids } => report(programs::uninstall(ctx, ids)),
        Job::Reinstall { id } => report(programs::reinstall(ctx, id)),
        Job::RemoveLeftovers { app_id, ids } => report(programs::remove_leftovers(ctx, app_id, ids)),
        Job::SetStartup { id, enabled } => report(startup::set_enabled(ctx, id, *enabled)),
        Job::RemoveStartup { id } => report(startup::remove(ctx, id)),
        Job::AddStartup { name, path } => report(startup::add(ctx, name, path)),
        Job::ApplyTweaks { ids } => report(optimize::apply(ctx, ids)),
        Job::RevertTweaks { ids } => report(optimize::revert(ctx, ids)),
        Job::RevertAllTweaks => report(optimize::revert_all(ctx)),
        Job::SecurityScan { kind } => report(security::run(ctx, *kind)),
        Job::Maintain { task } => report(system::maintain(ctx, *task)),
        Job::SaveMachineSettings { settings } => {
            let mut r = Report::default();
            let title = t!("Einstellungen", "Settings");
            let saved = store::save_machine_settings(settings)
                .map_err(|e| Text::raw(e.to_string()))
                .and_then(|()| crate::schedule::apply(&store::machine_settings()));
            match saved {
                Ok(hint) => {
                    r.push(title, Status::Done, t!("gespeichert", "saved"));
                    if let Some(hint) = hint {
                        // Not plain success: the maintenance may never run.
                        r.push(t!("Geplante Wartung", "Scheduled maintenance"), Status::Skipped, hint);
                    }
                }
                Err(e) => r.push(title, Status::Failed, e),
            }
            report(r)
        }
        Job::Scan { module } => JobOutput { report: Report::default(), scan: Some(scan(*module, ctx)) },
    }
}
