use omni_core::job::ScanKind;
use omni_core::{Ctx, Report, ScanResult};
pub fn status(_ctx: &Ctx) -> ScanResult { ScanResult::default() }
pub fn run(_ctx: &Ctx, _kind: ScanKind) -> Report { Report::default() }
