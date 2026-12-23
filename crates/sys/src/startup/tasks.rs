//! Scheduled tasks with a logon trigger (`\Microsoft\` is left out, like 1.x did).
use std::path::Path;

use windows::Win32::Foundation::VARIANT_BOOL;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::TaskScheduler::{
    IAction, IExecAction, IRegisteredTask, ITaskFolder, ITaskService, TASK_ACTION_EXEC,
    TASK_ENUM_HIDDEN, TASK_LOGON_SERVICE_ACCOUNT, TASK_LOGON_TYPE, TASK_RUNLEVEL_HIGHEST,
    TASK_RUNLEVEL_TYPE, TASK_TRIGGER_LOGON, TASK_TRIGGER_TYPE2, TaskScheduler,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, Interface};

use super::rules;
use crate::programs::common::Com;

pub(crate) struct Task {
    /// Full path `\Folder\Name`.
    pub path: String,
    pub name: String,
    pub image: String,
    pub command: String,
    pub enabled: bool,
    pub privileged: bool,
}

fn service() -> windows::core::Result<ITaskService> {
    // SAFETY: plain COM activation and connect with empty variants (local machine, own user).
    unsafe {
        let s: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let none = VARIANT::default();
        s.Connect(&none, &none, &none, &none)?;
        Ok(s)
    }
}

/// Program and arguments of all program actions of a task.
fn commands(task: &IRegisteredTask) -> windows::core::Result<Vec<String>> {
    let mut out = Vec::new();
    // SAFETY: COM getters writing into local out parameters.
    unsafe {
        let actions = task.Definition()?.Actions()?;
        let mut count = 0i32;
        actions.Count(&mut count)?;
        for i in 1..=count {
            // Other action types do not have this interface.
            let Ok(exec) = actions.get_Item(i)?.cast::<IExecAction>() else { continue };
            let (mut path, mut args) = (BSTR::new(), BSTR::new());
            exec.Path(&mut path)?;
            exec.Arguments(&mut args)?;
            out.push(format!("\"{}\" {args}", path.to_string().trim_matches('"')));
        }
    }
    Ok(out)
}

/// `None` for tasks without a logon trigger.
fn read(task: &IRegisteredTask) -> windows::core::Result<Option<Task>> {
    // SAFETY: COM getters writing into local out parameters.
    unsafe {
        let definition = task.Definition()?;
        let triggers = definition.Triggers()?;
        let mut count = 0i32;
        triggers.Count(&mut count)?;
        let logon = (1..=count).any(|i| {
            let mut kind = TASK_TRIGGER_TYPE2::default();
            triggers.get_Item(i).is_ok_and(|t| t.Type(&mut kind).is_ok())
                && kind == TASK_TRIGGER_LOGON
        });
        if !logon {
            return Ok(None);
        }
        let principal = definition.Principal()?;
        let (mut user, mut group) = (BSTR::new(), BSTR::new());
        let mut level = TASK_RUNLEVEL_TYPE::default();
        let mut logon_type = TASK_LOGON_TYPE::default();
        principal.UserId(&mut user)?;
        principal.GroupId(&mut group)?;
        principal.RunLevel(&mut level)?;
        principal.LogonType(&mut logon_type)?;
        let service_logon = logon_type == TASK_LOGON_SERVICE_ACCOUNT;
        let privileged = [user.to_string(), group.to_string()].iter().any(|who| {
            rules::privileged_principal(who, level == TASK_RUNLEVEL_HIGHEST, service_logon)
        });

        let actions = definition.Actions()?;
        let mut count = 0i32;
        actions.Count(&mut count)?;
        let (mut image, mut command) = (String::new(), String::new());
        if count > 0 {
            let action: IAction = actions.get_Item(1)?;
            let mut kind = Default::default();
            action.Type(&mut kind)?;
            if kind == TASK_ACTION_EXEC {
                let exec: IExecAction = action.cast()?;
                let (mut path, mut args) = (BSTR::new(), BSTR::new());
                exec.Path(&mut path)?;
                exec.Arguments(&mut args)?;
                image = crate::programs::common::expand_env(path.to_string().trim_matches('"'));
                command = format!("{path} {args}").trim().to_string();
            }
        }
        Ok(Some(Task {
            path: task.Path()?.to_string(),
            name: task.Name()?.to_string(),
            image,
            command,
            enabled: task.Enabled()?.as_bool(),
            privileged,
        }))
    }
}

fn walk(folder: &ITaskFolder, visit: &mut dyn FnMut(&IRegisteredTask), depth: u8) {
    // SAFETY: COM enumeration with one based indices.
    unsafe {
        if let Ok(tasks) = folder.GetTasks(TASK_ENUM_HIDDEN.0) {
            let count = tasks.Count().unwrap_or(0);
            for i in 1..=count {
                if let Ok(task) = tasks.get_Item(&VARIANT::from(i)) {
                    visit(&task);
                }
            }
        }
        if depth == 0 {
            return;
        }
        if let Ok(folders) = folder.GetFolders(0) {
            let count = folders.Count().unwrap_or(0);
            for i in 1..=count {
                let Ok(sub) = folders.get_Item(&VARIANT::from(i)) else { continue };
                let microsoft =
                    sub.Path().is_ok_and(|p| p.to_string().eq_ignore_ascii_case(r"\Microsoft"));
                if !microsoft {
                    walk(&sub, visit, depth - 1);
                }
            }
        }
    }
}

fn visit_all(visit: &mut dyn FnMut(&IRegisteredTask)) -> windows::core::Result<()> {
    let _com = Com::init();
    // SAFETY: the root folder path is a valid BSTR.
    let root = unsafe { service()?.GetFolder(&BSTR::from("\\"))? };
    walk(&root, visit, 8);
    Ok(())
}

/// Only what this account is allowed to see.
pub(crate) fn logon_tasks() -> windows::core::Result<Vec<Task>> {
    let mut out = Vec::new();
    visit_all(&mut |task| out.extend(read(task).ok().flatten()))?;
    Ok(out)
}

/// Command lines of all visible tasks, whatever triggers them.
pub(crate) fn all_commands() -> windows::core::Result<Vec<String>> {
    let mut out = Vec::new();
    visit_all(&mut |task| out.extend(commands(task).unwrap_or_default()))?;
    Ok(out)
}

fn find(path: &str) -> windows::core::Result<(ITaskFolder, IRegisteredTask, String)> {
    let split = path.rfind('\\').unwrap_or(0);
    let folder = if split == 0 { "\\" } else { &path[..split] };
    let name = path[split..].trim_start_matches('\\').to_string();
    // SAFETY: valid BSTR arguments.
    unsafe {
        let folder = service()?.GetFolder(&BSTR::from(folder))?;
        let task = folder.GetTask(&BSTR::from(name.as_str()))?;
        Ok((folder, task, name))
    }
}

pub(crate) fn set_enabled(path: &str, enabled: bool) -> windows::core::Result<()> {
    let _com = Com::init();
    let (_, task, _) = find(path)?;
    // SAFETY: simple property setter.
    unsafe { task.SetEnabled(VARIANT_BOOL::from(enabled)) }
}

/// Writes the task definition to `backup` first; without it nothing is deleted.
pub(crate) fn delete(path: &str, backup: &Path) -> Result<(), String> {
    let _com = Com::init();
    let (folder, task, name) = find(path).map_err(|e| e.message())?;
    // SAFETY: getter and delete on the folder that owns the task.
    let xml = unsafe { task.Xml() }.map_err(|e| e.message())?.to_string();
    let units: Vec<u8> =
        std::iter::once(0xFEFF).chain(xml.encode_utf16()).flat_map(u16::to_le_bytes).collect();
    std::fs::write(backup, units).map_err(|e| e.to_string())?;
    // SAFETY: as above.
    unsafe { folder.DeleteTask(&BSTR::from(name.as_str()), 0) }.map_err(|e| e.message())
}
