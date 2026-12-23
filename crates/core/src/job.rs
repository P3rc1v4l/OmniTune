//! The only things the elevated worker can be asked to do. Parameters are identifiers, never
//! command lines or file system paths chosen by the caller.
use serde::{Deserialize, Serialize};

use crate::settings::MachineSettings;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Source {
    Winget,
    Chocolatey,
    WindowsUpdate,
    Store,
    Office,
    Defender,
    Nvidia,
    Vendor,
    SelfUpdater,
    OmniTune,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScanKind {
    DefenderQuick,
    DefenderFull,
    Mrt,
    Sfc,
    DismCheck,
    DismRepair,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Maintenance {
    RestorePoint,
    Trim,
    FlushDns,
    NetworkTest,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Job {
    /// Item ids as returned by the update scan (`source|id`).
    Update { ids: Vec<String> },
    Clean { ids: Vec<String> },
    Uninstall { ids: Vec<String> },
    Reinstall { id: String },
    /// Item ids as returned by the leftover scan of `app_id`.
    RemoveLeftovers { app_id: String, ids: Vec<String> },
    SetStartup { id: String, enabled: bool },
    RemoveStartup { id: String },
    /// The one job carrying a path: only run unelevated or for the current user's own Run key.
    AddStartup { name: String, path: String },
    ApplyTweaks { ids: Vec<String> },
    RevertTweaks { ids: Vec<String> },
    /// Every tweak this program changed, from its stored previous values.
    RevertAllTweaks,
    SecurityScan { kind: ScanKind },
    Maintain { task: Maintenance },
    SaveMachineSettings { settings: MachineSettings },
    /// Scans that need administrator rights to see everything.
    Scan { module: crate::Module },
}
