//! Named pipe between the window (server) and the elevated worker (client). Newline delimited
//! JSON. Both ends check that the other side is this very executable.
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use omni_core::job::Job;
use omni_core::{Event, Text};
use omni_sys::dispatch::JobOutput;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_SHARE_MODE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
    SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
    PIPE_NOWAIT, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, PeekNamedPipe,
    SetNamedPipeHandleState,
};
use windows::Win32::System::Threading::{
    GetProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    WaitForSingleObject,
};
use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

pub const MAX_MESSAGE: usize = 32 * 1024 * 1024;
const PREFIX: &str = r"\\.\pipe\OmniTune-";

#[derive(Serialize, Deserialize)]
pub enum ToWorker {
    Run { seq: u64, job: Job, dry_run: bool },
    Cancel,
    Quit,
}

#[derive(Serialize, Deserialize)]
pub enum ToUi {
    Event { seq: u64, event: Event },
    Done { seq: u64, output: JobOutput },
}

pub struct Pipe {
    file: File,
    pending: Vec<u8>,
}

impl Pipe {
    fn new(file: File) -> Self {
        Self { file, pending: Vec::new() }
    }

    pub fn send<T: Serialize>(&mut self, msg: &T) -> io::Result<()> {
        let mut bytes = serde_json::to_vec(msg)?;
        bytes.push(b'\n');
        self.file.write_all(&bytes)
    }

    /// Returns the messages that already arrived, without blocking. One thread does all pipe I/O,
    /// because a synchronous handle serialises reads and writes.
    pub fn poll<T: DeserializeOwned>(&mut self) -> io::Result<Vec<T>> {
        let mut available = 0u32;
        // SAFETY: valid handle, only the byte count is requested.
        unsafe {
            PeekNamedPipe(HANDLE(self.file.as_raw_handle()), None, 0, None, Some(&mut available), None)
                .map_err(|e| io::Error::other(e.message()))?;
        }
        if available > 0 {
            let start = self.pending.len();
            self.pending.resize(start + available as usize, 0);
            self.file.read_exact(&mut self.pending[start..])?;
        }
        take_messages(&mut self.pending)
    }
}

fn take_messages<T: DeserializeOwned>(pending: &mut Vec<u8>) -> io::Result<Vec<T>> {
    let mut out = Vec::new();
    let mut start = 0;
    while let Some(pos) = pending[start..].iter().position(|b| *b == b'\n') {
        out.push(serde_json::from_slice(&pending[start..start + pos])?);
        start += pos + 1;
    }
    pending.drain(..start);
    if pending.len() > MAX_MESSAGE {
        return Err(io::Error::other("message too large"));
    }
    Ok(out)
}

fn image_of(pid: u32) -> Option<PathBuf> {
    // SAFETY: handle closed after use; `len` carries the buffer size in and the text length out.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        ok.ok()?;
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
    }
}

fn is_own_exe(pid: u32) -> bool {
    let (Some(peer), Ok(own)) = (image_of(pid), std::env::current_exe()) else {
        return false;
    };
    let norm = |p: &std::path::Path| p.canonicalize().map(|p| p.to_string_lossy().to_lowercase());
    matches!((norm(&peer), norm(&own)), (Ok(a), Ok(b)) if a == b)
}

fn random_name() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    // SAFETY: fills the given buffer.
    unsafe { BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }
        .ok()
        .map_err(|e| io::Error::other(e.message()))?;
    Ok(format!("{PREFIX}{}", bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()))
}

pub struct Worker {
    pub pipe: Pipe,
    process: OwnedHandle,
}

impl Worker {
    pub fn alive(&self) -> bool {
        // SAFETY: valid process handle.
        unsafe { WaitForSingleObject(HANDLE(self.process.as_raw_handle()), 0) != WAIT_OBJECT_0 }
    }
}

/// Starts the elevated worker (one UAC prompt) and waits for it to connect.
pub fn spawn_worker() -> Result<Worker, Text> {
    if !omni_sys::store::is_installed_copy() {
        return Err(omni_core::t!(
            "Dafür muss OmniTune installiert sein (Setup oder Install.cmd ausführen).",
            "OmniTune has to be installed for this (run the setup or Install.cmd)."
        ));
    }
    let fail = |e: String| omni_core::t!("Administrator-Prozess: {e}", "Administrator process: {e}");
    let name = random_name().map_err(|e| fail(e.to_string()))?;
    let wide = HSTRING::from(&name);
    // SAFETY: creates one instance of a local pipe; the handle is owned by `file` below.
    let file = unsafe {
        let h = CreateNamedPipeW(
            &wide,
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            1 << 16,
            1 << 16,
            0,
            None,
        );
        if h.is_invalid() {
            return Err(fail(io::Error::last_os_error().to_string()));
        }
        File::from_raw_handle(h.0)
    };
    let exe = std::env::current_exe().map_err(|e| fail(e.to_string()))?;
    let exe = HSTRING::from(exe.as_os_str());
    let params = HSTRING::from(format!("--worker {name}"));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: all strings outlive the call.
    unsafe { ShellExecuteExW(&mut info) }.map_err(|_| {
        omni_core::t!(
            "Ohne Administratorrechte nicht möglich (Abfrage abgelehnt).",
            "Not possible without administrator rights (prompt declined)."
        )
    })?;
    if info.hProcess.is_invalid() {
        return Err(fail("no process".into()));
    }
    // SAFETY: SEE_MASK_NOCLOSEPROCESS gives us ownership of the handle.
    let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess.0) };
    let handle = HANDLE(file.as_raw_handle());
    let started = Instant::now();
    loop {
        // SAFETY: valid pipe handle in non blocking mode.
        let connected = match unsafe { ConnectNamedPipe(handle, None) } {
            Ok(()) => false,
            Err(e) => e.code() == ERROR_PIPE_CONNECTED.to_hresult(),
        };
        if connected {
            break;
        }
        // SAFETY: valid process handle.
        let exited = unsafe { WaitForSingleObject(info.hProcess, 0) } == WAIT_OBJECT_0;
        if exited || started.elapsed() > Duration::from_secs(30) {
            return Err(fail("keine Verbindung / no connection".into()));
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let mut pid = 0u32;
    // SAFETY: connected pipe; mode switched back to blocking.
    unsafe {
        let mode = PIPE_WAIT;
        SetNamedPipeHandleState(handle, Some(&mode), None, None).map_err(|e| fail(e.message()))?;
        GetNamedPipeClientProcessId(handle, &mut pid).map_err(|e| fail(e.message()))?;
    }
    // Exactly the process just started, not merely any process of the same program.
    // SAFETY: valid process handle.
    let started_pid = unsafe { GetProcessId(HANDLE(process.as_raw_handle())) };
    if pid != started_pid || !is_own_exe(pid) {
        return Err(fail("fremde Gegenstelle / unknown peer".into()));
    }
    Ok(Worker { pipe: Pipe::new(file), process })
}

/// Worker side: connect and make sure the server is this executable.
pub fn connect(name: &str) -> io::Result<Pipe> {
    if !name.starts_with(PREFIX) || !name[PREFIX.len()..].chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(io::Error::other("invalid pipe name"));
    }
    let wide = HSTRING::from(name);
    // SAFETY: opens an existing pipe; SECURITY_IDENTIFICATION stops the server from
    // impersonating the elevated client.
    let file = unsafe {
        let h = CreateFileW(
            &wide,
            (GENERIC_READ | GENERIC_WRITE).0,
            FILE_SHARE_MODE(0),
            None,
            OPEN_EXISTING,
            SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            None,
        )
        .map_err(|e| io::Error::other(e.message()))?;
        File::from_raw_handle(h.0)
    };
    let mut pid = 0u32;
    // SAFETY: valid pipe handle.
    unsafe { GetNamedPipeServerProcessId(HANDLE(file.as_raw_handle()), &mut pid) }
        .map_err(|e| io::Error::other(e.message()))?;
    if !is_own_exe(pid) {
        return Err(io::Error::other("pipe server is not OmniTune"));
    }
    Ok(Pipe::new(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_split_messages() {
        let mut buf = b"1\n2\n3".to_vec();
        assert_eq!(take_messages::<u32>(&mut buf).unwrap(), [1, 2]);
        assert_eq!(buf, b"3");
        buf.extend_from_slice(b"4\n");
        assert_eq!(take_messages::<u32>(&mut buf).unwrap(), [34]);
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(take_messages::<ToWorker>(&mut b"{\"Run\":1}\n".to_vec()).is_err());
    }

    #[test]
    fn worker_refuses_foreign_pipe_names() {
        for bad in [r"\\.\pipe\other", r"\\server\pipe\OmniTune-aa", r"\\.\pipe\OmniTune-..\x"] {
            assert!(connect(bad).is_err(), "{bad}");
        }
    }
}
