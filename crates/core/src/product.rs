//! Product constants. Rename the product here; repository and release asset names stay (1.x updater).
pub const NAME: &str = "OmniTune";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const REPO: &str = "P3rc1v4l/UpdateCenter";
pub const EXE: &str = "OmniTune.exe";
pub const TASK_FOLDER: &str = "\\OmniTune";
pub const UNINSTALL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\OmniTune";
/// Name of the 1.x product (folders, tasks, shortcuts) that gets migrated.
pub const LEGACY_NAME: &str = "Update Center";
pub const LEGACY_DATA: &str = "UpdateCenter";
