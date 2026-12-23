//! Platform independent types shared by the UI, the elevated worker and the scheduled mode.
pub mod ctx;
pub mod job;
pub mod model;
pub mod product;
pub mod settings;
pub mod text;
pub mod util;

pub use ctx::{Cancel, Ctx, Event, Level};
pub use job::{Job, Source};
pub use model::{Action, Item, Module, Outcome, Report, ScanResult, Severity, Status};
pub use text::{Lang, Text};
