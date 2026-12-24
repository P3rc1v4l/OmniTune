//! "There are updates" at sign-in: a per user Run entry starts OmniTune with `--notify`, which
//! looks once, shows a Windows notification and ends. Nothing keeps running.
use std::path::Path;

use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::core::HSTRING;
use windows_registry::CURRENT_USER;

use crate::{paths, store};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "OmniTune Updates";
/// Under this id Windows shows the notification with the program's name.
pub const APP_ID: &str = "ALERION.OmniTune";

fn command(exe: &Path) -> String {
    format!("\"{}\" --notify", exe.display())
}

pub fn enabled() -> bool {
    CURRENT_USER.open(RUN).and_then(|k| k.get_string(VALUE)).is_ok()
}

pub fn set_enabled(on: bool) -> Result<(), String> {
    let fail = |e: windows::core::Error| e.message();
    let run = CURRENT_USER.create(RUN).map_err(fail)?;
    if !on {
        return if enabled() { run.remove_value(VALUE).map_err(fail) } else { Ok(()) };
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    CURRENT_USER
        .create(format!(r"Software\Classes\AppUserModelId\{APP_ID}"))
        .and_then(|k| k.set_string("DisplayName", omni_core::product::NAME))
        .map_err(fail)?;
    run.set_string(VALUE, command(&exe)).map_err(fail)
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn toast_xml(title: &str, body: &str) -> String {
    format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>",
        escape(title),
        escape(body)
    )
}

pub fn show(title: &str, body: &str) -> windows::core::Result<()> {
    let xml = XmlDocument::new()?;
    xml.LoadXml(&HSTRING::from(toast_xml(title, body)))?;
    let toast = ToastNotification::CreateToastNotification(&xml)?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))?.Show(&toast)
}

/// True once per new set of updates: the same ones are not announced at every sign-in.
pub fn is_news(ids: &[String]) -> bool {
    let path = paths::user_data().join("notified.json");
    let mut now = ids.to_vec();
    now.sort();
    let before: Vec<String> = store::read_json(&path);
    if now.is_empty() || now.iter().all(|id| before.contains(id)) {
        return false;
    }
    let _ = store::write_json(&path, &now);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_is_quoted_and_text_escaped() {
        assert_eq!(command(Path::new(r"C:\Program Files\OmniTune\OmniTune.exe")), r#""C:\Program Files\OmniTune\OmniTune.exe" --notify"#);
        assert!(toast_xml("A & B", "<x>").contains("<text>A &amp; B</text><text>&lt;x&gt;</text>"));
    }
}
