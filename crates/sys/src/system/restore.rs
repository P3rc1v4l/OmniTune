//! System restore point through the WMI class `SystemRestore` (what `Checkpoint-Computer` uses).
use omni_core::{Status, Text, t};

use super::wmi;

const MODIFY_SETTINGS: i32 = 12;
const BEGIN_SYSTEM_CHANGE: i32 = 100;
const SERVICE_DISABLED: u32 = 1058;
const ACCESS_DENIED: u32 = 5;

fn newest() -> Option<u64> {
    let rows = wmi::query(
        r"root\default",
        "SELECT SequenceNumber FROM SystemRestore",
        &["SequenceNumber"],
    )?;
    Some(rows.iter().filter_map(|r| r.first()?.parse().ok()).max().unwrap_or(0))
}

/// Judges the return value of the call together with the newest point before and after it.
/// Only a visibly new point counts as success.
fn outcome(code: u32, before: Option<u64>, after: Option<u64>) -> (Status, Text) {
    match (code, before, after) {
        (0, Some(b), Some(a)) if a > b => {
            (Status::Done, t!("Wiederherstellungspunkt erstellt", "Restore point created"))
        }
        // Windows silently skips a second point within 24 hours.
        (0, Some(_), Some(_)) => (
            Status::Skipped,
            t!(
                "Windows hat keinen neuen Punkt angelegt (höchstens einer in 24 Stunden)",
                "Windows did not create a new point (at most one in 24 hours)"
            ),
        ),
        (0, _, _) => (
            Status::Failed,
            t!(
                "Angefordert, aber nicht bestätigt: Wiederherstellungspunkte nicht lesbar",
                "Requested but not confirmed: restore points cannot be read"
            ),
        ),
        (SERVICE_DISABLED, _, _) => (
            Status::Failed,
            t!("Systemwiederherstellung ist ausgeschaltet", "System restore is turned off"),
        ),
        (ACCESS_DENIED, _, _) => {
            (Status::Failed, t!("Administratorrechte fehlen", "Administrator rights missing"))
        }
        _ => (Status::Failed, t!("Fehler {code}", "Error {code}")),
    }
}

pub fn create() -> (Status, Text) {
    let before = newest();
    let called = wmi::call(
        r"root\default",
        "SystemRestore",
        "CreateRestorePoint",
        vec![
            ("Description", wmi::Arg::Text(omni_core::product::NAME)),
            ("RestorePointType", wmi::Arg::Number(MODIFY_SETTINGS)),
            ("EventType", wmi::Arg::Number(BEGIN_SYSTEM_CHANGE)),
        ],
    );
    match called {
        Ok(code) => outcome(code, before, newest()),
        Err(e) => (
            Status::Failed,
            Text::new(
                format!("Systemwiederherstellung nicht verfügbar: {e}"),
                format!("System restore is not available: {e}"),
            ),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_new_point_is_success() {
        assert_eq!(outcome(0, Some(3), Some(4)).0, Status::Done);
        assert_eq!(outcome(0, Some(4), Some(4)).0, Status::Skipped);
        assert_eq!(outcome(0, None, Some(4)).0, Status::Failed);
        assert_eq!(outcome(0, Some(4), None).0, Status::Failed);
        assert_eq!(outcome(SERVICE_DISABLED, Some(1), Some(1)).0, Status::Failed);
    }
}
