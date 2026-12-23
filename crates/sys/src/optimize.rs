use omni_core::{Ctx, Report, ScanResult};
pub fn scan(_ctx: &Ctx) -> ScanResult { ScanResult::default() }
pub fn apply(_ctx: &Ctx, _ids: &[String]) -> Report { Report::default() }
pub fn revert(_ctx: &Ctx, _ids: &[String]) -> Report { Report::default() }
