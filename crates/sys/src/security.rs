//! Security check and scans using Windows' own tools.
mod parse;
mod scan;
mod status;
mod wmi;

use omni_core::job::ScanKind;
use omni_core::{Ctx, Report, ScanResult};

/// Read only.
pub fn status(ctx: &Ctx) -> ScanResult {
    status::collect(ctx)
}

pub fn run(ctx: &Ctx, kind: ScanKind) -> Report {
    let (result, message) = scan::execute(ctx, kind);
    let mut report = Report::default();
    report.push(scan::title(kind), result, message);
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use omni_core::{Severity, Status};

    #[test]
    fn status_is_read_only_and_complete() {
        let result = status(&Ctx::silent());
        for id in ["antivirus", "firewall", "uac", "secureboot", "tpm", "updates", "hosts"] {
            assert!(result.items.iter().any(|i| i.id == id), "{id}");
        }
        for i in &result.items {
            let (severity, _) = i.tag.as_ref().unwrap();
            assert!(!i.title.de.is_empty() && !i.subtitle.de.is_empty(), "{}", i.id);
            println!("{:<12} {:?} {} | {}", i.id, severity, i.title.de, i.subtitle.de);
        }
        assert!(result.items.iter().any(|i| i.tag.as_ref().is_some_and(|t| t.0 != Severity::Neutral)));
    }

    #[test]
    fn dry_run_starts_nothing() {
        let ctx = Ctx::new(|_| {}, Default::default(), true);
        for kind in [
            ScanKind::DefenderQuick,
            ScanKind::DefenderFull,
            ScanKind::Mrt,
            ScanKind::Sfc,
            ScanKind::DismCheck,
            ScanKind::DismRepair,
        ] {
            assert_eq!(run(&ctx, kind).outcomes[0].status, Status::Planned);
        }
    }
}
