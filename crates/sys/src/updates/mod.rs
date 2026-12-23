pub mod selfupdaters;
pub mod vendor;

use omni_core::settings::MachineSettings;
use omni_core::{Ctx, Report, ScanResult};
pub fn scan(_ctx: &Ctx, _settings: &MachineSettings) -> ScanResult { ScanResult::default() }
pub fn apply(_ctx: &Ctx, _ids: &[String], _settings: &MachineSettings) -> Report { Report::default() }
