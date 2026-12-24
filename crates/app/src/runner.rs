//! Background work of the window: scans and jobs on threads, admin jobs through the worker.
//! The window thread only ever receives messages.
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::Duration;

use eframe::egui;
use omni_core::job::Job;
use omni_core::{Cancel, Ctx, Event, Module, ScanResult, Severity, Status, t};
use omni_sys::dispatch::{self, JobOutput};
use omni_sys::{programs, store};

use crate::exec;
use crate::ipc::{self, ToUi, ToWorker, Worker};

pub enum Msg {
    /// `generation` as passed to [`Runner::scan`]; an older one is outdated.
    Scanned { module: Module, generation: u64, result: ScanResult },
    /// What a still running scan already knows.
    Early { module: Module, generation: u64, result: ScanResult },
    Leftovers { app_id: String, result: ScanResult },
    Event { seq: u64, event: Event },
    /// `not_started`: there is no administrator process (UAC declined), nothing was done.
    Done { seq: u64, output: JobOutput, not_started: bool },
}

enum Cmd {
    Run { seq: u64, job: Job, dry_run: bool },
    Cancel,
}

struct Sink {
    tx: Sender<Msg>,
    ui: egui::Context,
}

impl Clone for Sink {
    fn clone(&self) -> Self {
        Self { tx: self.tx.clone(), ui: self.ui.clone() }
    }
}

impl Sink {
    fn send(&self, msg: Msg) {
        let _ = self.tx.send(msg);
        self.ui.request_repaint();
    }
}

pub struct Runner {
    sink: Sink,
    rx: Receiver<Msg>,
    worker: Option<Sender<Cmd>>,
    cancel: Cancel,
    via_worker: bool,
    seq: u64,
    elevated: bool,
    /// False in tests: jobs and scans are only recorded, nothing is started on the machine.
    live: bool,
}

/// A panic inside a scan becomes a note instead of a dead spinner.
fn guarded(f: impl FnOnce() -> ScanResult) -> ScanResult {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| ScanResult {
        items: Vec::new(),
        notes: vec![(
            Severity::Critical,
            t!("Prüfung fehlgeschlagen (interner Fehler).", "Scan failed (internal error)."),
        )],
    })
}

impl Runner {
    pub fn new(ui: egui::Context, live: bool) -> Self {
        let (tx, rx) = channel();
        Self {
            sink: Sink { tx, ui },
            rx,
            worker: None,
            cancel: Cancel::default(),
            via_worker: false,
            seq: 0,
            elevated: store::is_elevated(),
            live,
        }
    }

    pub fn messages(&self) -> Vec<Msg> {
        self.rx.try_iter().collect()
    }

    pub fn elevated(&self) -> bool {
        self.elevated
    }

    pub fn scan(&self, module: Module, generation: u64) {
        if !self.live {
            return;
        }
        let sink = self.sink.clone();
        std::thread::spawn(move || {
            let early = |result| sink.send(Msg::Early { module, generation, result });
            let result = guarded(|| dispatch::scan_with(module, &Ctx::silent(), &early));
            sink.send(Msg::Scanned { module, generation, result });
        });
    }

    pub fn leftovers(&self, app_id: String) {
        if !self.live {
            return;
        }
        let sink = self.sink.clone();
        std::thread::spawn(move || {
            let result = guarded(|| programs::leftovers(&Ctx::silent(), &app_id));
            sink.send(Msg::Leftovers { app_id, result });
        });
    }

    /// Starts a job and returns its sequence number.
    pub fn start(&mut self, job: Job, dry_run: bool) -> u64 {
        self.seq += 1;
        let seq = self.seq;
        if !self.live {
            return seq;
        }
        self.via_worker = !self.elevated && dispatch::needs_admin(&job);
        if self.via_worker {
            let cmd = self.worker.get_or_insert_with(|| worker_thread(self.sink.clone()));
            if let Err(e) = cmd.send(Cmd::Run { seq, job, dry_run }) {
                // The thread died; start a fresh one.
                let fresh = worker_thread(self.sink.clone());
                let _ = fresh.send(e.0);
                self.worker = Some(fresh);
            }
        } else {
            self.cancel = Cancel::default();
            let (sink, cancel) = (self.sink.clone(), self.cancel.clone());
            std::thread::spawn(move || {
                let events = sink.clone();
                let output = exec::execute(&job, dry_run, cancel, move |event| {
                    events.send(Msg::Event { seq, event });
                });
                sink.send(Msg::Done { seq, output, not_started: false });
            });
        }
        seq
    }

    pub fn cancel(&self) {
        if self.via_worker {
            if let Some(w) = &self.worker {
                let _ = w.send(Cmd::Cancel);
            }
        } else {
            self.cancel.cancel();
        }
    }
}

fn failed(seq: u64, job_title: omni_core::Text, why: omni_core::Text, not_started: bool) -> Msg {
    let mut output = JobOutput::default();
    output.report.push(job_title, Status::Failed, why);
    Msg::Done { seq, output, not_started }
}

fn worker_thread(sink: Sink) -> Sender<Cmd> {
    let (tx, rx) = channel::<Cmd>();
    std::thread::spawn(move || {
        let mut worker: Option<Worker> = None;
        let mut active: Option<(u64, omni_core::Text)> = None;
        loop {
            let cmd = if active.is_some() {
                match rx.try_recv() {
                    Ok(c) => Some(c),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => break,
                }
            } else {
                match rx.recv() {
                    Ok(c) => Some(c),
                    Err(_) => break,
                }
            };
            match cmd {
                Some(Cmd::Run { seq, job, dry_run }) => {
                    let title = dispatch::title(&job).1;
                    if !worker.as_ref().is_some_and(Worker::alive) {
                        worker = match ipc::spawn_worker() {
                            Ok(w) => Some(w),
                            Err(why) => {
                                sink.send(failed(seq, title, why, true));
                                continue;
                            }
                        };
                    }
                    let sent = worker.as_mut().is_some_and(|w| w.pipe.send(&ToWorker::Run { seq, job, dry_run }).is_ok());
                    if sent {
                        active = Some((seq, title));
                    } else {
                        worker = None;
                        sink.send(failed(seq, title, t!("Verbindung verloren.", "Connection lost."), false));
                    }
                }
                Some(Cmd::Cancel) => {
                    if let Some(w) = worker.as_mut() {
                        let _ = w.pipe.send(&ToWorker::Cancel);
                    }
                }
                None => {}
            }
            let Some(w) = worker.as_mut() else { continue };
            let alive = w.alive();
            match w.pipe.poll::<ToUi>() {
                Ok(messages) => {
                    for m in messages {
                        match m {
                            ToUi::Event { seq, event } => sink.send(Msg::Event { seq, event }),
                            ToUi::Done { seq, output } => {
                                active = None;
                                sink.send(Msg::Done { seq, output, not_started: false });
                            }
                        }
                    }
                }
                Err(_) => worker = None,
            }
            if (!alive || worker.is_none())
                && let Some((seq, title)) = active.take()
            {
                worker = None;
                sink.send(failed(seq, title, t!("Administrator-Prozess wurde beendet.", "Administrator process ended."), false));
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        if let Some(mut w) = worker {
            let _ = w.pipe.send(&ToWorker::Quit);
        }
    });
    tx
}
