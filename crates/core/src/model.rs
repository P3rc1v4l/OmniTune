//! Generic list model: every module returns items, the UI renders them the same way.
use serde::{Deserialize, Serialize};

use crate::Text;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Module {
    Overview,
    Updates,
    Cleanup,
    Programs,
    Startup,
    Optimize,
    Security,
    System,
    History,
    Settings,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Severity {
    #[default]
    Neutral,
    Good,
    Warn,
    Critical,
}

/// What a row offers; the UI turns the chosen action into a [`crate::Job`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    Update,
    Exclude,
    Include,
    Clean,
    Uninstall,
    Reinstall,
    Remove,
    Enable,
    Disable,
    Apply,
    Revert,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Item {
    /// Stable id inside its module; the elevated side resolves it again itself.
    pub id: String,
    /// Group header in the list.
    pub group: Text,
    pub title: Text,
    pub subtitle: Text,
    /// Label/value pairs for the detail panel.
    pub details: Vec<(Text, Text)>,
    pub tag: Option<(Severity, Text)>,
    pub size: Option<u64>,
    pub from: String,
    pub to: String,
    /// Can be ticked for a batch action.
    pub selectable: bool,
    /// Ticked by default (low risk only).
    pub preselect: bool,
    /// On/off state for startup entries and tweaks.
    pub on: Option<bool>,
    /// This program changed it and holds the previous value.
    #[serde(default)]
    pub changed: bool,
    pub actions: Vec<Action>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScanResult {
    pub items: Vec<Item>,
    /// Non fatal problems ("winget not found"), shown above the list.
    pub notes: Vec<(Severity, Text)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Done,
    DoneRebootRequired,
    Skipped,
    Failed,
    Cancelled,
    /// Dry run: would have been done.
    Planned,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Outcome {
    pub title: Text,
    pub status: Status,
    pub message: Text,
    pub bytes_freed: u64,
}

impl Outcome {
    pub fn new(title: Text, status: Status, message: Text) -> Self {
        Self { title, status, message, bytes_freed: 0 }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Report {
    pub outcomes: Vec<Outcome>,
}

impl Report {
    pub fn push(&mut self, title: Text, status: Status, message: Text) {
        self.outcomes.push(Outcome::new(title, status, message));
    }
    pub fn failed(&self) -> usize {
        self.outcomes.iter().filter(|o| o.status == Status::Failed).count()
    }
    pub fn reboot_required(&self) -> bool {
        self.outcomes.iter().any(|o| o.status == Status::DoneRebootRequired)
    }
    pub fn bytes_freed(&self) -> u64 {
        self.outcomes.iter().map(|o| o.bytes_freed).sum()
    }
}
