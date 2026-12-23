use omni_core::settings::MachineSettings;
use omni_core::{Ctx, Item, Outcome, Severity, Status, Text};

/// Items of this source (`id` = the part after `source|`) and notes.
pub fn scan(_ctx: &Ctx, _settings: &MachineSettings) -> (Vec<Item>, Vec<(Severity, Text)>) {
    (Vec::new(), Vec::new())
}

pub fn apply(_ctx: &Ctx, id: &str, _settings: &MachineSettings) -> Outcome {
    Outcome::new(Text::raw(id), Status::Skipped, Text::raw(""))
}
