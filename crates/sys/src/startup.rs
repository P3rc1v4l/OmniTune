use omni_core::{Ctx, Report, ScanResult};
pub fn scan(_ctx: &Ctx) -> ScanResult { ScanResult::default() }
pub fn needs_admin(_id: &str) -> bool { true }
pub fn set_enabled(_ctx: &Ctx, _id: &str, _enabled: bool) -> Report { Report::default() }
pub fn remove(_ctx: &Ctx, _id: &str) -> Report { Report::default() }
pub fn add(_ctx: &Ctx, _name: &str, _path: &str) -> Report { Report::default() }
