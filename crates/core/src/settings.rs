//! Two settings files: user (appearance, unelevated) and machine (what the scheduled task does,
//! writable by administrators only).
use serde::{Deserialize, Serialize};

use crate::job::Source;
use crate::text::Lang;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Accent {
    #[default]
    Jade,
    Blue,
    Violet,
    Amber,
    Rose,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Density {
    #[default]
    Comfortable,
    Compact,
}

/// What the user wants from the program; decides the order of the recommendations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Goal {
    Gaming,
    Privacy,
    Storage,
    Work,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserSettings {
    pub language: Option<Lang>,
    pub theme: ThemeChoice,
    pub accent: Accent,
    /// UI scale in percent (80..=160).
    pub scale: u16,
    pub start_page: crate::Module,
    /// The first run assistant was finished or skipped.
    pub onboarded: bool,
    pub density: Density,
    pub sidebar_collapsed: bool,
    pub animations: bool,
    /// Also shows tools and details only experienced users need.
    pub expert: bool,
    /// Check every area right after the program starts.
    pub scan_on_start: bool,
    pub goals: Vec<Goal>,
    /// Recommendations the user does not want to see again, until something new turns up.
    pub hidden: Vec<Hidden>,
    /// The version whose news were read or are not news (first installation).
    pub seen_version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hidden {
    pub module: crate::Module,
    pub keys: Vec<String>,
}

/// What the export file holds. Every part must be there, so a wrong file changes nothing.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Backup {
    /// Format of this file; 1.
    pub omnitune_backup: u32,
    pub user: UserSettings,
    pub machine: MachineSettings,
}

impl Backup {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let backup: Self = serde_json::from_slice(bytes).ok()?;
        (backup.omnitune_backup == 1).then_some(backup)
    }
}

impl Default for UserSettings {
    fn default() -> Self {
        Self {
            language: None,
            theme: ThemeChoice::System,
            accent: Accent::Jade,
            scale: 100,
            start_page: crate::Module::Overview,
            onboarded: false,
            density: Density::Comfortable,
            sidebar_collapsed: false,
            animations: true,
            expert: false,
            scan_on_start: true,
            goals: Vec::new(),
            hidden: Vec::new(),
            seen_version: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Frequency {
    #[default]
    Off,
    Daily,
    Weekly,
    Monthly,
}

/// Cleanup ids that cannot be undone and therefore always need a person in front of the screen.
pub const NEVER_UNATTENDED: [&str; 2] = ["windows-old", "recycle-bin"];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Schedule {
    pub frequency: Frequency,
    /// "HH:MM"
    pub time: String,
    /// 0 = Monday
    pub weekday: u8,
    /// 1..=28
    pub day_of_month: u8,
    pub wake: bool,
    pub install_updates: bool,
    /// Cleanup ids run together with the schedule.
    pub cleanup: Vec<String>,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            frequency: Frequency::Off,
            time: "18:00".into(),
            weekday: 6,
            day_of_month: 1,
            wake: false,
            install_updates: true,
            cleanup: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct MachineSettings {
    pub disabled_sources: Vec<Source>,
    /// Update item ids (`source|id`) never offered as selected.
    pub excluded: Vec<String>,
    pub restore_point: bool,
    pub backup_drivers: bool,
    pub winget_include_unknown: bool,
    pub nvidia_studio: bool,
    pub min_battery_percent: u8,
    pub min_free_space_gb: u32,
    pub schedule: Schedule,
    pub log_retention_days: u16,
}

impl Default for MachineSettings {
    fn default() -> Self {
        Self {
            disabled_sources: Vec::new(),
            excluded: Vec::new(),
            restore_point: true,
            backup_drivers: true,
            winget_include_unknown: true,
            nvidia_studio: false,
            min_battery_percent: 40,
            min_free_space_gb: 10,
            schedule: Schedule::default(),
            log_retention_days: 60,
        }
    }
}

impl MachineSettings {
    /// Clamps values read from disk or received from the UI.
    pub fn sanitized(mut self) -> Self {
        self.min_battery_percent = self.min_battery_percent.min(100);
        self.min_free_space_gb = self.min_free_space_gb.min(1000);
        self.log_retention_days = self.log_retention_days.clamp(7, 3650);
        self.schedule.weekday = self.schedule.weekday.min(6);
        self.schedule.day_of_month = self.schedule.day_of_month.clamp(1, 28);
        if !crate::util::valid_time(&self.schedule.time) {
            self.schedule.time = "18:00".into();
        }
        self.excluded.retain(|s| crate::util::valid_item_id(s));
        self.excluded.truncate(2000);
        self.schedule
            .cleanup
            .retain(|s| crate::util::valid_item_id(s) && !NEVER_UNATTENDED.contains(&s.as_str()));
        self.schedule.cleanup.truncate(100);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_of_the_previous_version_keep_their_values() {
        let old = r#"{"language":"En","theme":"Dark","accent":"Rose","scale":130,"start_page":"Cleanup"}"#;
        let s: UserSettings = serde_json::from_str(old).unwrap();
        assert_eq!((s.language, s.theme, s.accent, s.scale), (Some(Lang::En), ThemeChoice::Dark, Accent::Rose, 130));
        assert_eq!(s.start_page, crate::Module::Cleanup);
        assert!(!s.onboarded && s.scan_on_start && s.animations && !s.expert);
    }

    #[test]
    fn only_a_complete_export_is_taken_over() {
        let backup = Backup { omnitune_backup: 1, user: UserSettings::default(), machine: MachineSettings::default() };
        let text = serde_json::to_vec(&backup).unwrap();
        assert!(Backup::parse(&text).is_some());
        for wrong in ["{}", "[]", "not json", r#"{"omnitune_backup":2,"user":{},"machine":{}}"#, r#"{"omnitune_backup":1,"user":{}}"#] {
            assert!(Backup::parse(wrong.as_bytes()).is_none(), "{wrong}");
        }
    }

    #[test]
    fn irreversible_cleanups_never_stay_in_the_schedule() {
        let mut s = MachineSettings::default();
        s.schedule.cleanup = ["windows-old", "temp-user", "recycle-bin", "gone-category"].map(String::from).to_vec();
        assert_eq!(s.sanitized().schedule.cleanup, ["temp-user", "gone-category"]);
    }
}
