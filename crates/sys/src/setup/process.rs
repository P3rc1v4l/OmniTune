//! What the installer needs from Windows besides files and rights.
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{
    GetExitCodeProcess, INFINITE, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SEE_MASK_NOASYNC,
    SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, SIGDN_FILESYSPATH, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowThreadProcessId, IsWindowVisible, MB_ICONERROR, MB_OK, MB_SETFOREGROUND,
    MessageBoxW, SW_SHOWNORMAL,
};
use windows::core::{HSTRING, PWSTR, w};

pub(super) fn timestamp() -> String {
    // SAFETY: only returns a value.
    let t = unsafe { GetLocalTime() };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

pub(super) fn message(text: &str) {
    // SAFETY: NUL terminated strings that outlive the call.
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("OmniTune"), MB_OK | MB_ICONERROR | MB_SETFOREGROUND) };
}

/// Windows' folder picker; `None` if it was cancelled or could not open.
pub fn pick_folder() -> Option<PathBuf> {
    // SAFETY: COM calls on a fresh object; the returned string is freed once.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        dialog.SetOptions(dialog.GetOptions().ok()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        dialog.Show(None).ok()?;
        let name = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(name.0.cast()));
        path
    }
}

fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    // Backslashes before the closing quote would escape it.
    let trailing = arg.len() - arg.trim_end_matches('\\').len();
    format!("\"{}{}\"", arg.replace('"', ""), "\\".repeat(trailing))
}

/// `None` if the prompt was declined or the program could not be started.
pub(super) fn run_elevated(args: &[String]) -> Option<i32> {
    let exe = HSTRING::from(std::env::current_exe().ok()?.as_os_str());
    let line = HSTRING::from(args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" "));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: windows::core::PCWSTR(exe.as_ptr()),
        lpParameters: windows::core::PCWSTR(line.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: the strings live until after the call; the returned handle is closed here.
    unsafe {
        ShellExecuteExW(&mut info).ok()?;
        if info.hProcess.is_invalid() {
            return None;
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 0u32;
        let got = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        got.ok().map(|()| code as i32)
    }
}

/// A visible top level window called OmniTune that belongs to one of these processes.
fn has_window(pids: &[u32]) -> bool {
    let mut previous: Option<HWND> = None;
    loop {
        // SAFETY: walks the top level windows; a stale handle only ends the walk.
        let Ok(window) = (unsafe { FindWindowExW(None, previous, None, w!("OmniTune")) }) else { return false };
        let mut pid = 0u32;
        // SAFETY: valid out pointer.
        unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
        // SAFETY: plain query.
        if pids.contains(&pid) && unsafe { IsWindowVisible(window) }.as_bool() {
            return true;
        }
        previous = Some(window);
    }
}

fn running() -> Vec<u32> {
    let mut out = Vec::new();
    // SAFETY: the snapshot handle is closed; the entry carries its size.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut next = Process32FirstW(snapshot, &mut entry);
        while next.is_ok() {
            let name = String::from_utf16_lossy(&entry.szExeFile);
            if name.trim_end_matches('\0').eq_ignore_ascii_case("OmniTune.exe")
                && entry.th32ProcessID != std::process::id()
            {
                out.push(entry.th32ProcessID);
            }
            next = Process32NextW(snapshot, &mut entry);
        }
        let _ = CloseHandle(snapshot);
    }
    out
}

/// Ends every OmniTune running from one of these folders. True if a window was open.
pub(super) fn stop_running(folders: &[&Path]) -> bool {
    let mut found = Vec::new();
    for pid in running() {
        // SAFETY: the handle is closed below; the buffer length is passed along.
        unsafe {
            let Ok(process) =
                OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE, false, pid)
            else {
                continue;
            };
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
            let path = std::path::PathBuf::from(String::from_utf16_lossy(&buf[..len as usize]));
            if ok.is_ok() && folders.iter().any(|f| crate::programs::common::under(&path, f, true)) {
                found.push((pid, process));
            } else {
                let _ = CloseHandle(process);
            }
        }
    }
    let pids: Vec<u32> = found.iter().map(|f| f.0).collect();
    let open = has_window(&pids);
    for (_, process) in found {
        // SAFETY: a handle opened above, closed once.
        unsafe {
            let _ = TerminateProcess(process, 1);
            let _ = WaitForSingleObject(process, 5000);
            let _ = CloseHandle(process);
        }
    }
    open
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_with_spaces_stay_one_argument() {
        assert_eq!(quote("--quiet"), "--quiet");
        assert_eq!(quote(r"D:\My Apps\"), r#""D:\My Apps\\""#);
    }
}
