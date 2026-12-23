use omni_core::{Ctx, Report, ScanResult};
pub fn scan(_ctx: &Ctx) -> ScanResult { ScanResult::default() }
pub fn clean(_ctx: &Ctx, _ids: &[String]) -> Report { Report::default() }
