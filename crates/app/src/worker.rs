//! Elevated side: receives typed jobs, runs one at a time, streams events back.
use std::sync::mpsc;
use std::time::{Duration, Instant};

use omni_core::Cancel;
use omni_core::job::Job;

use crate::exec;
use crate::ipc::{self, ToUi, ToWorker};

const IDLE_LIMIT: Duration = Duration::from_secs(20 * 60);

/// Jobs carrying a file path are never accepted from the pipe.
pub fn accepted(job: &Job) -> bool {
    !matches!(job, Job::AddStartup { .. })
}

pub fn run(pipe_name: &str) -> i32 {
    if !omni_sys::store::is_elevated() || !omni_sys::store::is_installed_copy() {
        return 3;
    }
    let Ok(mut pipe) = ipc::connect(pipe_name) else {
        return 2;
    };
    let (out_tx, out_rx) = mpsc::channel::<ToUi>();
    let cancel = Cancel::default();
    let mut current: Option<std::thread::JoinHandle<()>> = None;
    let mut idle_since = Instant::now();
    loop {
        while let Ok(msg) = out_rx.try_recv() {
            if pipe.send(&msg).is_err() {
                cancel.cancel();
                break;
            }
        }
        let busy = current.as_ref().is_some_and(|t| !t.is_finished());
        // An elevated process does not wait around forever; the window starts a new one.
        if busy {
            idle_since = Instant::now();
        } else if idle_since.elapsed() > IDLE_LIMIT {
            return 0;
        }
        match pipe.poll::<ToWorker>() {
            Ok(messages) => {
                for msg in messages {
                    match msg {
                        ToWorker::Run { seq, job, dry_run } => {
                            if busy || !accepted(&job) {
                                let mut output = omni_sys::dispatch::JobOutput::default();
                                output.report.push(
                                    omni_sys::dispatch::title(&job).1,
                                    omni_core::Status::Failed,
                                    omni_core::t!("Nicht angenommen.", "Rejected."),
                                );
                                let _ = out_tx.send(ToUi::Done { seq, output });
                                continue;
                            }
                            cancel.reset();
                            let (tx, cancel) = (out_tx.clone(), cancel.clone());
                            current = Some(std::thread::spawn(move || {
                                let events = tx.clone();
                                let output = exec::execute(&job, dry_run, cancel, move |event| {
                                    let _ = events.send(ToUi::Event { seq, event });
                                });
                                let _ = tx.send(ToUi::Done { seq, output });
                            }));
                        }
                        ToWorker::Cancel => cancel.cancel(),
                        ToWorker::Quit => {
                            cancel.cancel();
                            if let Some(t) = current.take() {
                                let _ = t.join();
                            }
                            return 0;
                        }
                    }
                }
            }
            // The window is gone: stop cleanly.
            Err(_) => {
                cancel.cancel();
                if let Some(t) = current.take() {
                    let _ = t.join();
                }
                return 0;
            }
        }
        std::thread::sleep(Duration::from_millis(if busy { 30 } else { 120 }));
    }
}
