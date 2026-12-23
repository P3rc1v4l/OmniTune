//! Microsoft Defender signature update through MpCmdRun.
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use omni_core::job::Source;
use omni_core::settings::MachineSettings;
use omni_core::{Cancel, Ctx, Status, Text, t};
use windows_registry::LOCAL_MACHINE;

use super::{Candidate, Priority, Run, Scanned, winsys};
use crate::{paths, proc};

const KEY: &str = r"SOFTWARE\Microsoft\Windows Defender\Signature Updates";
/// Signatures older than this are offered.
const MAX_AGE_HOURS: u64 = 12;

fn client() -> Option<PathBuf> {
    let exe = paths::program_files().join(r"Windows Defender\MpCmdRun.exe");
    exe.is_file().then_some(exe)
}

fn version() -> String {
    winsys::machine_value(KEY, "AVSignatureVersion")
}

/// Age in hours of a FILETIME value (100 ns ticks since 1601).
fn age_hours(filetime: &[u8], now_unix: u64) -> Option<u64> {
    let ticks = u64::from_le_bytes(filetime.try_into().ok()?);
    let unix = (ticks / 10_000_000).checked_sub(11_644_473_600)?;
    Some(now_unix.saturating_sub(unix) / 3600)
}

fn outdated() -> bool {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    LOCAL_MACHINE
        .open(KEY)
        .ok()
        .and_then(|k| k.get_value("SignaturesLastUpdated").ok())
        .and_then(|v| age_hours(&v, now))
        // Unknown age: offer the update.
        .is_none_or(|h| h >= MAX_AGE_HOURS)
}

pub(super) fn scan(_ctx: &Ctx, _settings: &MachineSettings) -> Scanned {
    let current = version();
    if client().is_none() || current.is_empty() || !outdated() {
        return Ok(Vec::new());
    }
    let mut c = Candidate::new(
        Source::Defender,
        "signatures",
        t!("Defender-Signaturen", "Defender signatures"),
        Priority::Critical,
    );
    c.from = current;
    c.subtitle = t!("Älter als 12 Stunden", "Older than 12 hours");
    Ok(vec![c])
}

pub(super) fn apply(run: &mut Run<'_>, ids: &[String]) {
    for id in ids {
        if id != "signatures" {
            run.gone(id);
            continue;
        }
        let title = t!("Defender-Signaturen", "Defender signatures");
        if !run.begin(&title) {
            continue;
        }
        let Some(exe) = client() else {
            run.finish(title, Status::Skipped, t!("Defender ist nicht aktiv", "Defender is not active"));
            continue;
        };
        let before = version();
        let timeout = Duration::from_secs(900);
        match proc::run(&exe, &["-SignatureUpdate"], timeout, &Cancel::default(), |_| {}) {
            Ok(out) if out.ok() => {
                let after = version();
                let message = if after == before {
                    t!("bereits aktuell ({after})", "already up to date ({after})")
                } else {
                    t!("{before} auf {after}", "{before} to {after}")
                };
                run.finish(title, Status::Done, message);
            }
            Ok(out) => {
                let line = out.last_line().to_string();
                let code = out.code;
                run.finish(title, Status::Failed, t!("Fehler {code}: {line}", "error {code}: {line}"));
            }
            Err(e) => run.finish(title, Status::Failed, Text::raw(e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_age() {
        // 2025-01-01T00:00:00Z
        let unix = 1_735_689_600u64;
        let filetime = ((unix + 11_644_473_600) * 10_000_000).to_le_bytes();
        assert_eq!(age_hours(&filetime, unix + 13 * 3600), Some(13));
        assert_eq!(age_hours(&[1, 2], unix), None);
    }
}
