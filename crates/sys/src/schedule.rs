//! The maintenance task. Its command line is fixed; what it does comes from the protected
//! machine settings.
use std::time::Duration;

use omni_core::{Cancel, Text, t};
use omni_core::product::{EXE, TASK_FOLDER};
use omni_core::settings::{Frequency, MachineSettings, Schedule};
use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::optimize::native;
use crate::{paths, proc};

const TASK: &str = "Wartung";

pub fn task_name() -> String {
    format!("{TASK_FOLDER}\\{TASK}")
}

/// The task runs for the person at the desktop, who may not be the administrator whose
/// credentials started this process. Without a desktop (silent installation) it is this account.
fn task_user() -> Result<String, Text> {
    native::desktop_user_sid()
        .or_else(native::own_sid)
        .ok_or_else(|| t!("Benutzer nicht feststellbar", "Cannot determine the user"))
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// `start` = today's date "YYYY-MM-DD".
pub fn task_xml(s: &Schedule, user_sid: &str, exe: &str, start: &str) -> String {
    const DAYS: [&str; 7] =
        ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
    const MONTHS: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September",
        "October", "November", "December",
    ];
    let trigger = match s.frequency {
        Frequency::Off | Frequency::Daily => {
            "<ScheduleByDay><DaysInterval>1</DaysInterval></ScheduleByDay>".to_string()
        }
        Frequency::Weekly => format!(
            "<ScheduleByWeek><WeeksInterval>1</WeeksInterval><DaysOfWeek><{d}/></DaysOfWeek></ScheduleByWeek>",
            d = DAYS[usize::from(s.weekday.min(6))]
        ),
        Frequency::Monthly => {
            let months: String = MONTHS.iter().map(|m| format!("<{m}/>")).collect();
            format!(
                "<ScheduleByMonth><DaysOfMonth><Day>{}</Day></DaysOfMonth><Months>{months}</Months></ScheduleByMonth>",
                s.day_of_month.clamp(1, 28)
            )
        }
    };
    let time = if omni_core::util::valid_time(&s.time) { s.time.as_str() } else { "18:00" };
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>OmniTune maintenance</Description></RegistrationInfo>
  <Triggers><CalendarTrigger><StartBoundary>{start}T{time}:00</StartBoundary><Enabled>true</Enabled>{trigger}</CalendarTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <WakeToRun>{wake}</WakeToRun>
    <ExecutionTimeLimit>PT6H</ExecutionTimeLimit>
    <Enabled>true</Enabled>
  </Settings>
  <Actions Context="Author"><Exec><Command>{exe}</Command><Arguments>--scheduled</Arguments></Exec></Actions>
</Task>
"#,
        sid = xml_escape(user_sid),
        exe = xml_escape(exe),
        wake = s.wake,
    )
}

/// `present`: whether the task still exists after the attempt to delete it.
fn deleted(present: Result<bool, String>) -> Result<(), Text> {
    match present {
        Ok(false) => Ok(()),
        Ok(true) => Err(t!(
            "Die geplante Aufgabe ließ sich nicht löschen",
            "The scheduled task could not be deleted"
        )),
        Err(e) => Err(t!(
            "Nicht prüfbar, ob die geplante Aufgabe gelöscht ist: {e}",
            "Cannot check whether the scheduled task is deleted: {e}"
        )),
    }
}

/// Creates, replaces or removes the task. Needs administrator rights. Returns a hint for the user
/// if there is one.
pub fn apply(settings: &MachineSettings) -> Result<Option<Text>, Text> {
    let raw = |e: std::io::Error| Text::raw(e.to_string());
    let schtasks = paths::tool("schtasks.exe");
    let name = task_name();
    let run = |args: &[&str]| {
        proc::run(&schtasks, args, Duration::from_secs(60), &Cancel::default(), |_| {}).map_err(raw)
    };
    if settings.schedule.frequency == Frequency::Off {
        // The exit code is the same for "not there" and "refused": look afterwards.
        run(&["/delete", "/tn", &name, "/f"])?;
        return deleted(native::task_enabled(TASK_FOLDER, TASK).map(|t| t.is_some())).map(|()| None);
    }
    let exe = paths::install_dir().join(EXE);
    if !exe.is_file() {
        return Err(t!("OmniTune ist nicht installiert", "OmniTune is not installed"));
    }
    // SAFETY: GetLocalTime only returns a value.
    let now = unsafe { GetLocalTime() };
    let start = format!("{:04}-{:02}-{:02}", now.wYear, now.wMonth, now.wDay);
    let xml = task_xml(&settings.schedule, &task_user()?, &exe.to_string_lossy(), &start);
    let file = paths::machine_data().join("task.xml");
    let bytes: Vec<u8> =
        std::iter::once(0xfeff_u16).chain(xml.encode_utf16()).flat_map(u16::to_le_bytes).collect();
    std::fs::write(&file, bytes).map_err(raw)?;
    let out = run(&["/create", "/tn", &name, "/xml", &file.to_string_lossy(), "/f"]);
    let _ = std::fs::remove_file(&file);
    let out = out?;
    if !out.ok() {
        return Err(Text::raw(out.last_line()));
    }
    // "Highest available" is no administrator token for a standard account.
    Ok(native::foreign_account().then(|| {
        t!(
            "Die geplante Wartung läuft nur, wenn das angemeldete Konto selbst Administrator ist.",
            "Scheduled maintenance only runs if the signed-in account is an administrator itself."
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_has_fixed_action_and_escapes() {
        let s = Schedule { frequency: Frequency::Weekly, weekday: 4, ..Schedule::default() };
        let xml = task_xml(&s, "S-1-5-21-1", r"C:\A & B\OmniTune.exe", "2026-01-02");
        assert!(xml.contains("<Friday/>"));
        assert!(xml.contains("C:\\A &amp; B\\OmniTune.exe"));
        assert!(xml.contains("<Arguments>--scheduled</Arguments>"));
        assert!(xml.contains("2026-01-02T18:00:00"));
    }

    #[test]
    fn sid_is_readable() {
        assert!(task_user().unwrap().starts_with("S-1-"));
    }

    #[test]
    fn a_task_that_survives_deletion_is_an_error() {
        assert!(deleted(Ok(false)).is_ok());
        assert!(deleted(Ok(true)).is_err());
        assert!(deleted(Err("x".into())).is_err());
    }
}
