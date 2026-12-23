//! Runs external tools: absolute path, argument vector (no shell), hidden window, live lines,
//! timeout and cancel that kill the whole process tree.
use std::io::Read;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use omni_core::Cancel;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Globalization::{CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Default, Clone)]
pub struct Output {
    pub code: i32,
    /// stdout and stderr, one entry per line (carriage return separated progress included).
    pub lines: Vec<String>,
    pub timed_out: bool,
    pub cancelled: bool,
}

impl Output {
    pub fn ok(&self) -> bool {
        self.code == 0 && !self.timed_out && !self.cancelled
    }
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }
    /// Last meaningful line, for error messages.
    pub fn last_line(&self) -> &str {
        self.lines.iter().rev().map(|l| l.trim()).find(|l| l.chars().count() > 3).unwrap_or("")
    }
}

/// Decodes console output: UTF-16LE (sfc), UTF-8 (winget) or the OEM code page (DISM and friends).
pub fn decode(bytes: &[u8]) -> String {
    let nuls = bytes.iter().skip(1).step_by(2).filter(|b| **b == 0).count();
    if bytes.len() >= 2 && nuls > bytes.len() / 4 {
        let units: Vec<u16> =
            bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&units).replace('\u{feff}', "");
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => {
            // SAFETY: both calls get valid slices; the second buffer has the size of the first call.
            unsafe {
                let flags = MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0);
                let n = MultiByteToWideChar(CP_OEMCP, flags, bytes, None);
                let mut wide = vec![0u16; n.max(0) as usize];
                MultiByteToWideChar(CP_OEMCP, flags, bytes, Some(&mut wide));
                String::from_utf16_lossy(&wide)
            }
        }
    }
}

struct JobHandle(HANDLE);
impl Drop for JobHandle {
    fn drop(&mut self) {
        // SAFETY: handle created by CreateJobObjectW and closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn reader(mut r: impl Read + Send + 'static, tx: mpsc::Sender<Vec<u8>>) {
    std::thread::spawn(move || {
        let mut pending: Vec<u8> = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = match r.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            pending.extend_from_slice(&buf[..n]);
            // Split at CR/LF; for UTF-16 the following NUL belongs to the separator.
            while let Some(pos) = pending.iter().position(|b| *b == b'\n' || *b == b'\r') {
                let mut end = pos + 1;
                if pending.get(end) == Some(&0) {
                    end += 1;
                }
                let line: Vec<u8> = pending.drain(..end).take(pos).collect();
                if !line.is_empty() && tx.send(line).is_err() {
                    return;
                }
            }
        }
        if !pending.is_empty() {
            let _ = tx.send(pending);
        }
    });
}

/// Runs `program` with `args`. `on_line` sees every non empty line as it arrives.
pub fn run(
    program: &Path,
    args: &[&str],
    timeout: Duration,
    cancel: &Cancel,
    mut on_line: impl FnMut(&str),
) -> std::io::Result<Output> {
    if !program.is_absolute() {
        return Err(std::io::Error::other("program path must be absolute"));
    }
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    // SAFETY: the process handle is valid while `child` lives.
    let job = unsafe {
        CreateJobObjectW(None, None).ok().map(|h| {
            let _ = AssignProcessToJobObject(h, HANDLE(child.as_raw_handle()));
            JobHandle(h)
        })
    };
    let (tx, rx) = mpsc::channel();
    if let Some(o) = child.stdout.take() {
        reader(o, tx.clone());
    }
    if let Some(e) = child.stderr.take() {
        reader(e, tx.clone());
    }
    drop(tx);

    let started = Instant::now();
    let mut out = Output::default();
    let mut exited_at: Option<Instant> = None;
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(bytes) => {
                let line = decode(&bytes).trim_end().to_string();
                if !line.is_empty() {
                    on_line(&line);
                    if out.lines.len() < 20_000 {
                        out.lines.push(line);
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if exited_at.is_none() && child.try_wait()?.is_some() {
            exited_at = Some(Instant::now());
        }
        // A detached grandchild can keep the pipes open: stop waiting shortly after the exit.
        if exited_at.is_some_and(|t| t.elapsed() > Duration::from_secs(3)) {
            break;
        }
        if exited_at.is_none() && (cancel.is_cancelled() || started.elapsed() > timeout) {
            out.cancelled = cancel.is_cancelled();
            out.timed_out = !out.cancelled;
            if let Some(j) = &job {
                // SAFETY: valid job handle.
                unsafe {
                    let _ = TerminateJobObject(j.0, 1);
                }
            }
            let _ = child.kill();
            break;
        }
    }
    out.code = child.wait()?.code().unwrap_or(-1);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_lines_and_exit_code() {
        let out = run(
            &crate::paths::tool("cmd.exe"),
            &["/c", "echo one& echo two& exit 3"],
            Duration::from_secs(10),
            &Cancel::default(),
            |_| {},
        )
        .unwrap();
        assert_eq!(out.code, 3);
        assert_eq!(out.lines, ["one", "two"]);
    }

    #[test]
    fn timeout_kills() {
        let out = run(
            &crate::paths::tool("ping.exe"),
            &["-n", "30", "127.0.0.1"],
            Duration::from_millis(500),
            &Cancel::default(),
            |_| {},
        )
        .unwrap();
        assert!(out.timed_out);
    }

    #[test]
    fn utf16_decodes() {
        let bytes: Vec<u8> = "Prüfung".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(decode(&bytes), "Prüfung");
    }
}
