use omni_core::{Ctx, Report, ScanResult};
pub fn scan(_ctx: &Ctx) -> ScanResult { ScanResult::default() }
pub fn uninstall(_ctx: &Ctx, _ids: &[String]) -> Report { Report::default() }
pub fn reinstall(_ctx: &Ctx, _id: &str) -> Report { Report::default() }
/// Read only. Items are files, folders and registry keys left behind by `app_id`.
pub fn leftovers(_ctx: &Ctx, _app_id: &str) -> ScanResult { ScanResult::default() }
pub fn remove_leftovers(_ctx: &Ctx, _app_id: &str, _ids: &[String]) -> Report { Report::default() }
