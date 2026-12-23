//! One JSON file per finished job; the UI lists them. Machine jobs land in the protected folder,
//! unelevated ones in the user folder.
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use omni_core::{Level, Module, Report, Text};
use serde::{Deserialize, Serialize};
use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::{paths, store};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    /// Unix milliseconds, also the sort key.
    pub at: u64,
    /// Local time "YYYY-MM-DD HH:MM".
    pub when: String,
    pub module: Module,
    pub title: Text,
    pub dry_run: bool,
    pub report: Report,
    pub log: Vec<(Level, Text)>,
}

pub fn local_time() -> String {
    // SAFETY: GetLocalTime only returns a value.
    let t = unsafe { GetLocalTime() };
    format!("{:04}-{:02}-{:02} {:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute)
}

fn dirs() -> [PathBuf; 2] {
    [paths::machine_data().join("history"), paths::user_data().join("history")]
}

pub fn record(
    elevated: bool,
    module: Module,
    title: Text,
    dry_run: bool,
    report: Report,
    mut log: Vec<(Level, Text)>,
) -> std::io::Result<()> {
    let at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    log.truncate(5000);
    let entry = Entry { at, when: local_time(), module, title, dry_run, report, log };
    let dir = dirs()[usize::from(!elevated)].clone();
    store::write_json(&dir.join(format!("{at}.json")), &entry)
}

/// Newest first.
pub fn list(limit: usize) -> Vec<Entry> {
    let mut files: Vec<(u64, PathBuf)> = dirs()
        .iter()
        .filter_map(|d| fs::read_dir(d).ok())
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let at = p.file_stem()?.to_str()?.parse().ok()?;
            (p.extension()? == "json").then_some((at, p))
        })
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    files
        .into_iter()
        .take(limit)
        .filter_map(|(_, p)| serde_json::from_slice(&fs::read(p).ok()?).ok())
        .collect()
}

/// Removes entries older than `days`, only where this process should delete: an elevated process
/// keeps out of the user's folder (which could be a link to anywhere).
pub fn prune(days: u16) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let limit = now.saturating_sub(u64::from(days) * 86_400_000);
    let dir = dirs()[usize::from(!store::is_elevated())].clone();
    if store::is_reparse(&dir) {
        return;
    }
    {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let old = e
                .path()
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.parse::<u64>().ok())
                .is_some_and(|at| at < limit);
            if old {
                let _ = fs::remove_file(e.path());
            }
        }
    }
}
