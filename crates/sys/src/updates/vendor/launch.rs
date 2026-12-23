//! Starts user facing programs. An elevated process never starts them itself: it registers a one
//! shot task for the signed in user (run level "limited"), runs it and removes it again.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::VARIANT_FALSE;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SESSION, WTSDomainName, WTSFreeMemory, WTSGetActiveConsoleSessionId, WTSQuerySessionInformationW,
    WTSUserName,
};
use windows::Win32::System::TaskScheduler::{
    IExecAction, ITaskService, TASK_ACTION_EXEC, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN,
    TASK_RUNLEVEL_LUA, TASK_STATE_RUNNING, TaskScheduler,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, Interface, PWSTR};

use super::trust;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Start as a child of this process.
    Direct,
    /// Start as the signed in user through a one shot task.
    UserTask,
}

/// `user_facing` programs never run elevated; anything outside admin only folders neither.
pub fn mode(elevated: bool, trusted: bool, user_facing: bool) -> Mode {
    if !elevated || (trusted && !user_facing) { Mode::Direct } else { Mode::UserTask }
}

/// Windows command line quoting (CommandLineToArgvW rules).
pub fn quote_args(args: &[&str]) -> String {
    let mut out = String::new();
    for (i, a) in args.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        if !a.is_empty() && !a.contains([' ', '\t', '"']) {
            out.push_str(a);
            continue;
        }
        out.push('"');
        let mut slashes = 0;
        for c in a.chars() {
            match c {
                '\\' => slashes += 1,
                '"' => {
                    out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                    out.push('"');
                    slashes = 0;
                }
                _ => {
                    out.extend(std::iter::repeat_n('\\', slashes));
                    out.push(c);
                    slashes = 0;
                }
            }
        }
        out.extend(std::iter::repeat_n('\\', slashes * 2));
        out.push('"');
    }
    out
}

fn session_string(session: u32, class: windows::Win32::System::RemoteDesktop::WTS_INFO_CLASS) -> String {
    let mut p = PWSTR::null();
    let mut bytes = 0u32;
    // SAFETY: on success `p` is a NUL terminated buffer that is freed below.
    unsafe {
        if WTSQuerySessionInformationW(None, session, class, &mut p, &mut bytes).is_err() || p.is_null() {
            return String::new();
        }
        let s = p.to_string().unwrap_or_default();
        WTSFreeMemory(p.0.cast());
        s
    }
}

/// `DOMAIN\user` of this session, otherwise of the console session (scheduled runs).
pub fn interactive_user() -> Option<String> {
    // SAFETY: plain query without arguments.
    let console = unsafe { WTSGetActiveConsoleSessionId() };
    [WTS_CURRENT_SESSION, console].into_iter().find_map(|s| {
        let user = session_string(s, WTSUserName);
        if user.is_empty() {
            return None;
        }
        let domain = session_string(s, WTSDomainName);
        Some(if domain.is_empty() { user } else { format!("{domain}\\{user}") })
    })
}

#[derive(Debug)]
pub enum LaunchError {
    NoUser,
    Failed(String),
}

fn run_as_user(program: &Path, args: &[&str], user: &str) -> windows::core::Result<bool> {
    // SAFETY: COM calls with valid BSTR and VARIANT arguments; the task is deleted on every path
    // after registration.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let empty = VARIANT::default();
        service.Connect(&empty, &empty, &empty, &empty)?;
        let root = service.GetFolder(&BSTR::from("\\"))?;
        let folder = match service.GetFolder(&BSTR::from(omni_core::product::TASK_FOLDER)) {
            Ok(f) => f,
            Err(_) => root.CreateFolder(&BSTR::from(omni_core::product::TASK_FOLDER), &empty)?,
        };
        let def = service.NewTask(0)?;
        let principal = def.Principal()?;
        principal.SetUserId(&BSTR::from(user))?;
        principal.SetLogonType(TASK_LOGON_INTERACTIVE_TOKEN)?;
        principal.SetRunLevel(TASK_RUNLEVEL_LUA)?;
        let settings = def.Settings()?;
        settings.SetDisallowStartIfOnBatteries(VARIANT_FALSE)?;
        settings.SetStopIfGoingOnBatteries(VARIANT_FALSE)?;
        settings.SetExecutionTimeLimit(&BSTR::from("PT0S"))?;
        let action: IExecAction = def.Actions()?.Create(TASK_ACTION_EXEC)?.cast()?;
        action.SetPath(&BSTR::from(program.to_string_lossy().as_ref()))?;
        action.SetArguments(&BSTR::from(quote_args(args)))?;
        if let Some(dir) = program.parent() {
            action.SetWorkingDirectory(&BSTR::from(dir.to_string_lossy().as_ref()))?;
        }
        let name = BSTR::from(format!("Launch {}", std::process::id()));
        let task = folder.RegisterTaskDefinition(
            &name,
            &def,
            TASK_CREATE_OR_UPDATE.0,
            &empty,
            &empty,
            TASK_LOGON_INTERACTIVE_TOKEN,
            &empty,
        )?;
        let started = task.Run(&empty).map(|_| {
            let until = Instant::now() + Duration::from_secs(30);
            while Instant::now() < until {
                let running = task.State().is_ok_and(|s| s == TASK_STATE_RUNNING);
                // 0x41303: the task has not run yet; 0x41325: queued.
                let ran = task.LastTaskResult().is_ok_and(|r| r != 0x41303 && r != 0x41325);
                if running || ran {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            false
        });
        // Deleting the task does not end the program it already started.
        let _ = folder.DeleteTask(&name, 0);
        started
    }
}

/// Fire and forget start of a user facing program (GUI, launcher, installer). `program` must be
/// absolute. Never falls back to an elevated start.
pub fn start_as_user(program: &Path, args: &[&str]) -> Result<(), LaunchError> {
    if !program.is_absolute() || !program.is_file() {
        return Err(LaunchError::Failed("file not found".into()));
    }
    match mode(trust::is_elevated(), trust::is_trusted(program), true) {
        Mode::Direct => std::process::Command::new(program)
            .args(args)
            .current_dir(program.parent().map_or_else(PathBuf::new, Path::to_path_buf))
            .spawn()
            .map(|_| ())
            .map_err(|e| LaunchError::Failed(e.to_string())),
        Mode::UserTask => {
            let user = interactive_user().ok_or(LaunchError::NoUser)?;
            match run_as_user(program, args, &user) {
                Ok(true) => Ok(()),
                Ok(false) => Err(LaunchError::Failed("launch task did not start".into())),
                Err(e) => Err(LaunchError::Failed(e.message())),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elevated_never_runs_user_facing_or_untrusted_directly() {
        assert_eq!(mode(true, false, false), Mode::UserTask);
        assert_eq!(mode(true, true, true), Mode::UserTask);
        assert_eq!(mode(true, true, false), Mode::Direct);
        assert_eq!(mode(false, false, true), Mode::Direct);
    }

    #[test]
    fn quoting() {
        assert_eq!(quote_args(&["--processStart", "Discord.exe", "a b"]), r#"--processStart Discord.exe "a b""#);
        assert_eq!(quote_args(&[r#"x"y"#, r"C:\d ir\"]), r#""x\"y" "C:\d ir\\""#);
    }
}
