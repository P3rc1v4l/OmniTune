//! Runs one job with run lock and history; used by the worker, the UI and the scheduled mode.
use std::fs::{File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::sync::{Arc, Mutex};

use omni_core::job::Job;
use omni_core::{Cancel, Ctx, Event, Status, t};
use omni_sys::dispatch::{self, JobOutput};
use omni_sys::{history, paths, store};

/// Held while a job changes the system, so the scheduled run and the app never overlap. The lock
/// file lives in the admin-only folder, so no unprivileged process can block or fake it.
pub fn run_lock() -> std::io::Result<File> {
    let dir = paths::machine_data();
    if !dir.is_dir() {
        store::harden(&dir)?;
    }
    OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(dir.join("run.lock"))
}

pub fn execute(job: &Job, dry_run: bool, cancel: Cancel, sink: impl Fn(Event) + Send + Sync + 'static) -> JobOutput {
    let elevated = store::is_elevated();
    let log = Arc::new(Mutex::new(Vec::new()));
    let collected = log.clone();
    let ctx = Ctx::new(
        move |e| {
            if let Event::Log { level, text } = &e
                && let Ok(mut l) = collected.lock()
                && l.len() < 5000
            {
                l.push((*level, text.clone()));
            }
            sink(e)
        },
        cancel,
        dry_run,
    );
    let read_only = matches!(job, Job::Scan { .. });
    let (module, title) = dispatch::title(job);

    let _lock = if elevated && !read_only {
        match run_lock() {
            Ok(f) => Some(f),
            Err(_) => {
                let mut out = JobOutput::default();
                out.report.push(
                    title,
                    Status::Failed,
                    t!("Es läuft bereits ein anderer Vorgang.", "Another operation is already running."),
                );
                return out;
            }
        }
    } else {
        None
    };

    // A panic in one module must not take the worker or the window down.
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| dispatch::run(job, &ctx)))
        .unwrap_or_else(|_| {
            let mut out = JobOutput::default();
            out.report.push(
                title.clone(),
                Status::Failed,
                t!("Interner Fehler, Vorgang abgebrochen.", "Internal error, operation aborted."),
            );
            out
        });

    if !read_only && !matches!(job, Job::SaveMachineSettings { .. }) {
        let log = log.lock().map(|l| l.clone()).unwrap_or_default();
        if let Err(e) = history::record(elevated, module, title, dry_run, out.report.clone(), log) {
            ctx.log(omni_core::Level::Warn, t!("Verlauf nicht gespeichert: {e}", "History not saved: {e}"));
        }
    }
    out
}
