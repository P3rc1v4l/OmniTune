//! Takes settings and history over from Update Center 1.x. Never overwrites existing OmniTune data.
use std::fs;
use std::path::Path;

use omni_core::job::Source;
use omni_core::settings::{Accent, Frequency, MachineSettings, ThemeChoice, UserSettings};
use omni_core::util::{valid_item_id, valid_package_id, valid_time};
use omni_core::{Lang, Module, Report, Status, Text, t};
use serde_json::Value;

use crate::{history, store};

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn flag(v: &Value, key: &str, default: bool) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn number(v: &Value, key: &str, default: u64) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(default)
}

fn strings(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

/// 1.x cleanup category ids and what covers the same ground now.
fn cleanup_ids(old: &str) -> &'static [&'static str] {
    match old {
        "temp" => &["temp-user", "temp-windows"],
        "wucache" => &["windows-update"],
        "docache" => &["delivery-optimization"],
        "thumbs" => &["thumbnails"],
        "wer" => &["error-reports"],
        "shadercache" => &["shader-directx", "shader-nvidia", "shader-amd"],
        "dumps" => &["crash-dumps"],
        "appcache" => &["app-teams", "app-discord", "app-spotify", "app-steam", "app-vscode"],
        "browsercache" => &["browser-chrome", "browser-edge", "browser-firefox", "browser-brave", "browser-opera"],
        "recyclebin" => &["recycle-bin"],
        "windowsold" => &["windows-old"],
        "components" => &["component-store"],
        _ => &[],
    }
}

pub fn settings(config: &Value) -> (MachineSettings, UserSettings) {
    let mut m = MachineSettings::default();
    let mut u = UserSettings::default();

    let sources = &config["Sources"];
    for (key, source) in [
        ("Winget", Source::Winget),
        ("Chocolatey", Source::Chocolatey),
        ("WindowsUpdate", Source::WindowsUpdate),
        ("Store", Source::Store),
        ("Office", Source::Office),
        ("Defender", Source::Defender),
        ("Nvidia", Source::Nvidia),
        ("Oem", Source::Vendor),
        ("SelfUpdaters", Source::SelfUpdater),
    ] {
        if !flag(sources, key, true) {
            m.disabled_sources.push(source);
        }
    }
    if !flag(&config["SelfUpdate"], "Enabled", true) {
        m.disabled_sources.push(Source::OmniTune);
    }
    m.winget_include_unknown = flag(sources, "WingetIncludeUnknown", m.winget_include_unknown);
    for id in strings(config, "ExcludedPackages") {
        // 1.x stored bare package ids (optionally with wildcards).
        if valid_item_id(&id) && valid_package_id(&id.replace('*', "x")) {
            m.excluded.push(format!("winget|{id}"));
            m.excluded.push(format!("choco|{id}"));
        }
    }
    m.restore_point = flag(config, "RestorePoint", m.restore_point);
    m.backup_drivers = flag(config, "BackupDrivers", m.backup_drivers);
    m.nvidia_studio = text(config, "NvidiaDriverType").eq_ignore_ascii_case("Studio");
    m.min_battery_percent = number(config, "MinBatteryPercent", 40).min(100) as u8;
    m.min_free_space_gb = number(config, "MinFreeSpaceGB", 10).min(1000) as u32;
    m.log_retention_days = number(config, "LogRetentionDays", 60).min(3650) as u16;

    let s = &config["Schedule"];
    m.schedule.frequency = match text(s, "Type") {
        "Daily" => Frequency::Daily,
        "Weekly" | "BiWeekly" => Frequency::Weekly,
        "Monthly" => Frequency::Monthly,
        _ => Frequency::Off,
    };
    if valid_time(text(s, "Time")) {
        m.schedule.time = text(s, "Time").to_string();
    }
    let days = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
    if let Some(i) = days.iter().position(|d| *d == text(s, "DayOfWeek")) {
        m.schedule.weekday = i as u8;
    }
    m.schedule.day_of_month = number(s, "DayOfMonth", 1).clamp(1, 28) as u8;
    m.schedule.wake = flag(s, "WakeToRun", false);
    m.schedule.install_updates = !text(config, "ScheduleAction").eq_ignore_ascii_case("Check");
    if text(config, "CleanupSchedule") != "Off" && !text(config, "CleanupSchedule").is_empty() {
        m.schedule.cleanup = strings(config, "CleanupIds").iter().flat_map(|id| cleanup_ids(id).iter().map(|s| (*s).to_string())).collect();
    }

    u.language = match text(config, "Language") {
        "de" => Some(Lang::De),
        "en" => Some(Lang::En),
        _ => None,
    };
    let look = &config["Appearance"];
    u.theme = match text(look, "Theme") {
        "Light" => ThemeChoice::Light,
        "Dark" => ThemeChoice::Dark,
        _ => ThemeChoice::System,
    };
    u.accent = match text(look, "Accent") {
        "Violet" | "Purple" => Accent::Violet,
        "Amber" | "Orange" => Accent::Amber,
        "Rose" | "Red" | "Pink" => Accent::Rose,
        _ => Accent::Jade,
    };
    u.scale = number(look, "Scale", 100).clamp(80, 160) as u16;
    (m.sanitized(), u)
}

/// One 1.x report file as a history entry.
pub fn entry(report: &Value, at: u64) -> Option<history::Entry> {
    let items = report.get("Items")?.as_array()?;
    let mut out = Report::default();
    for i in items {
        let status = match text(i, "Status") {
            "Updated" if flag(i, "RebootRequired", false) => Status::DoneRebootRequired,
            "Updated" => Status::Done,
            "Failed" => Status::Failed,
            "Skipped" => Status::Skipped,
            _ => continue,
        };
        let detail = [text(i, "From"), text(i, "To")].join(" → ");
        out.push(Text::raw(text(i, "Name")), status, Text::raw(detail.trim_matches([' ', '→'])));
    }
    let when: String = text(report, "StartedAt").chars().take(16).collect();
    Some(history::Entry {
        at,
        when: when.replace('T', " "),
        module: Module::Updates,
        title: t!("Updates (Update Center 1.x)", "Updates (Update Center 1.x)"),
        dry_run: flag(report, "DryRun", false),
        report: out,
        log: Vec::new(),
    })
}

/// "20260102-180000" (report file name) as a sortable key in Unix milliseconds (approximate).
fn stamp_millis(name: &str) -> Option<u64> {
    let digits: String = name.chars().filter(char::is_ascii_digit).collect();
    if digits.len() != 14 {
        return None;
    }
    let n = |r: std::ops::Range<usize>| digits[r].parse::<i64>().ok();
    let (y, m, d, h, min, s) = (n(0..4)?, n(4..6)?, n(6..8)?, n(8..10)?, n(10..12)?, n(12..14)?);
    // Days since 1970-01-01 of a proleptic Gregorian date.
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    u64::try_from((days * 86_400 + h * 3600 + min * 60 + s) * 1000).ok()
}

fn read_value(path: &Path) -> Option<Value> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes)).ok()
}

/// `legacy` = 1.x data folder, `machine`/`user` = OmniTune data folders.
pub fn run(legacy: &Path, machine: &Path, user: &Path) -> std::io::Result<()> {
    if let Some(config) = read_value(&legacy.join("config.json")) {
        let (m, u) = settings(&config);
        if !machine.join("machine.json").exists() {
            store::write_json(&machine.join("machine.json"), &m)?;
        }
        // Runs elevated: never write through a link a user put in place of their own folder.
        let settings_file = user.join("settings.json");
        if !settings_file.exists() && !crate::programs::common::reparse_in_chain(user) {
            store::write_json(&settings_file, &u)?;
        }
    }
    for e in fs::read_dir(legacy.join("reports")).into_iter().flatten().flatten() {
        let path = e.path();
        if path.extension().is_none_or(|x| x != "json") {
            continue;
        }
        let Some(at) = path.file_stem().and_then(|s| s.to_str()).and_then(stamp_millis) else { continue };
        let target = machine.join("history").join(format!("{at}.json"));
        if target.exists() {
            continue;
        }
        if let Some(entry) = read_value(&path).and_then(|v| entry(&v, at)) {
            store::write_json(&target, &entry)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn config_maps_to_settings() {
        let (m, u) = settings(&json!({
            "Language": "en",
            "Sources": {"Store": false, "Winget": true},
            "ExcludedPackages": ["Mozilla.Firefox", "bad id&", "Vendor.*"],
            "Schedule": {"Type": "BiWeekly", "Time": "07:30", "DayOfWeek": "Friday", "WakeToRun": true},
            "ScheduleAction": "Check",
            "CleanupSchedule": "Weekly",
            "CleanupIds": ["temp"],
            "Appearance": {"Theme": "Dark", "Accent": "Blue", "Scale": 500}
        }));
        assert_eq!(m.disabled_sources, [Source::Store]);
        assert_eq!(m.excluded, ["winget|Mozilla.Firefox", "choco|Mozilla.Firefox", "winget|Vendor.*", "choco|Vendor.*"]);
        assert_eq!(m.schedule.frequency, Frequency::Weekly);
        assert_eq!((m.schedule.weekday, m.schedule.time.as_str()), (4, "07:30"));
        assert!(!m.schedule.install_updates);
        assert_eq!(m.schedule.cleanup, ["temp-user", "temp-windows"]);
        assert_eq!((u.language, u.theme, u.scale), (Some(Lang::En), ThemeChoice::Dark, 160));
    }

    #[test]
    fn stamps() {
        assert_eq!(stamp_millis("report-19700102-000001"), Some(86_401_000));
        assert_eq!(stamp_millis("last-report"), None);
    }

    #[test]
    fn run_keeps_existing_data() {
        let dir = std::env::temp_dir().join(format!("omni-migrate-{}", std::process::id()));
        let (old, m, u) = (dir.join("old"), dir.join("m"), dir.join("u"));
        fs::create_dir_all(old.join("reports")).unwrap();
        fs::create_dir_all(&u).unwrap();
        fs::write(old.join("config.json"), "\u{feff}{\"Language\":\"de\"}").unwrap();
        fs::write(u.join("settings.json"), "{}").unwrap();
        fs::write(
            old.join("reports/report-20260102-180000.json"),
            json!({"StartedAt": "2026-01-02T18:00:00", "Items": [{"Name": "7-Zip", "Status": "Failed"}]}).to_string(),
        )
        .unwrap();
        run(&old, &m, &u).unwrap();
        assert!(m.join("machine.json").exists());
        assert_eq!(fs::read_to_string(u.join("settings.json")).unwrap(), "{}");
        assert_eq!(fs::read_dir(m.join("history")).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}

/// Moves the data of an earlier place into the chosen folder. What is already there wins. The old
/// folder goes only after everything has been copied; links are neither followed nor copied.
pub fn relocate(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    if from == to || !from.is_dir() || crate::store::is_reparse(from) {
        return Ok(());
    }
    copy_tree(from, to, true)?;
    // Everything is safe in the new place: a locked leftover is no reason to go back.
    let _ = std::fs::remove_dir_all(from);
    Ok(())
}

fn copy_tree(from: &std::path::Path, to: &std::path::Path, top: bool) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let (source, target) = (entry.path(), to.join(entry.file_name()));
        // The run lock and the temporary files belong to the old place.
        if crate::store::is_reparse(&source) || top && ["private", "tmp"].iter().any(|n| entry.file_name() == *n) {
            continue;
        }
        if source.is_dir() {
            copy_tree(&source, &target, false)?;
        } else if !target.exists() {
            std::fs::copy(&source, &target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod relocate_tests {
    #[test]
    fn data_moves_and_newer_files_stay() {
        let base = std::env::temp_dir().join(format!("omni-relocate-{}", std::process::id()));
        let (old, new) = (base.join("old"), base.join("new"));
        std::fs::create_dir_all(old.join("history")).unwrap();
        std::fs::create_dir_all(old.join("private")).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(old.join("history").join("1.json"), "one").unwrap();
        std::fs::write(old.join("machine.json"), "old").unwrap();
        std::fs::write(new.join("machine.json"), "new").unwrap();
        super::relocate(&old, &new).unwrap();
        assert!(!old.exists() && !new.join("private").exists());
        assert_eq!(std::fs::read_to_string(new.join("history").join("1.json")).unwrap(), "one");
        assert_eq!(std::fs::read_to_string(new.join("machine.json")).unwrap(), "new");
        std::fs::remove_dir_all(base).unwrap();
    }
}
