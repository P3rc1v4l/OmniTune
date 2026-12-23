//! Progress, log and cancellation channel handed to every long running operation.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::Text;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Level {
    Info,
    Ok,
    Warn,
    Error,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Event {
    /// `fraction` 0..=1, `None` while the duration is unknown.
    Progress { fraction: Option<f32>, step: Text },
    Log { level: Level, text: Text },
}

#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn reset(&self) {
        self.0.store(false, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

#[derive(Clone)]
pub struct Ctx {
    sink: Arc<dyn Fn(Event) + Send + Sync>,
    pub cancel: Cancel,
    /// Report what would happen without changing anything.
    pub dry_run: bool,
}

impl Ctx {
    pub fn new(sink: impl Fn(Event) + Send + Sync + 'static, cancel: Cancel, dry_run: bool) -> Self {
        Self { sink: Arc::new(sink), cancel, dry_run }
    }
    /// Discards events; used by tests and read only calls.
    pub fn silent() -> Self {
        Self::new(|_| {}, Cancel::default(), false)
    }
    pub fn emit(&self, e: Event) {
        (self.sink)(e)
    }
    pub fn progress(&self, fraction: impl Into<Option<f32>>, step: Text) {
        self.emit(Event::Progress { fraction: fraction.into(), step })
    }
    pub fn log(&self, level: Level, text: Text) {
        self.emit(Event::Log { level, text })
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }
}
