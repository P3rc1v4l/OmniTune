//! Helpers shared by the program and autostart modules: paths, command lines, trust checks,
//! unelevated launch, shortcuts and backups.
use std::ffi::{OsStr, c_void};
use std::fs;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use omni_core::{Cancel, Text, t};
use sha2::{Digest, Sha256};
use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree, RPC_E_CHANGED_MODE};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
};
use windows::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, DuplicateTokenEx, GetAce,
    GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SecurityImpersonation, TOKEN_ALL_ACCESS, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_QUERY,
    TokenElevation, TokenPrimary,
};
use windows::Win32::Storage::FileSystem::{FindClose, FindFirstFileW, WIN32_FIND_DATAW};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    IPersistFile, STGM_READ,
};
use windows::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessWithTokenW, GetCurrentProcess, GetExitCodeProcess,
    LOGON_WITH_PROFILE, OpenProcess, OpenProcessToken, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{CommandLineToArgvW, IShellLinkW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};
use windows::core::{Interface, PCWSTR, PWSTR};

use crate::paths;

const REPARSE: u32 = 0x400;

pub(crate) fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

/// COM for the current thread; tolerates a thread that was already initialised differently.
pub(crate) struct Com(bool);

impl Com {
    pub(crate) fn init() -> Self {
        // SAFETY: balanced by CoUninitialize in drop when the call succeeded.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self(hr.is_ok() && hr != RPC_E_CHANGED_MODE)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: matches the successful CoInitializeEx above.
            unsafe { CoUninitialize() }
        }
    }
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: owned handle, closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub(crate) fn is_elevated() -> bool {
    // SAFETY: the token handle is closed by the guard; the buffer has the size passed in.
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let token = Handle(token);
        let mut info = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        GetTokenInformation(
            token.0,
            TokenElevation,
            Some(&mut info as *mut _ as *mut c_void),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok()
            && info.TokenIsElevated != 0
    }
}

/// Expands `%NAME%` from known folders only; the environment of an elevated process is not trusted.
pub(crate) fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let value = after.find('%').and_then(|end| known_variable(&after[..end]).map(|v| (v, end)));
        match value {
            Some((v, end)) => {
                out.push_str(&v.to_string_lossy());
                rest = &after[end + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn known_variable(name: &str) -> Option<PathBuf> {
    Some(match name.to_ascii_lowercase().as_str() {
        "programfiles" | "programw6432" => paths::program_files(),
        "programfiles(x86)" => paths::program_files_x86(),
        "commonprogramfiles" => paths::program_files().join("Common Files"),
        "programdata" | "allusersprofile" => paths::program_data(),
        "systemroot" | "windir" => paths::windows_dir(),
        "systemdrive" => PathBuf::from(paths::windows_dir().to_string_lossy().get(..2)?),
        "localappdata" => paths::local_app_data(),
        "appdata" => paths::roaming_app_data(),
        "userprofile" => paths::profile(),
        "public" => paths::public_desktop().parent()?.to_path_buf(),
        _ => return None,
    })
}

/// Splits like the C runtime does. The result is re-quoted by `std::process` when started.
pub(crate) fn split_args(args: &str) -> Vec<String> {
    if args.trim().is_empty() {
        return Vec::new();
    }
    // A dummy program name: the first token is parsed with different rules.
    let line = wide(format!("x {args}"));
    // SAFETY: NUL terminated input; the returned array is freed with LocalFree.
    unsafe {
        let mut count = 0i32;
        let argv = CommandLineToArgvW(PCWSTR(line.as_ptr()), &mut count);
        if argv.is_null() {
            return Vec::new();
        }
        let list = std::slice::from_raw_parts(argv, count.max(0) as usize)
            .iter()
            .skip(1)
            .map(|p| String::from_utf16_lossy(p.as_wide()))
            .collect();
        LocalFree(Some(HLOCAL(argv as *mut c_void)));
        list
    }
}

/// Splits `"C:\x y\u.exe" /S` or `C:\x y\u.exe /S` into program and argument string (variables expanded).
pub(crate) fn split_command(command: &str) -> (String, String) {
    let c = expand_env(command.trim());
    if let Some(quoted) = c.strip_prefix('"') {
        return match quoted.find('"') {
            Some(end) => (quoted[..end].to_string(), quoted[end + 1..].trim().to_string()),
            None => (quoted.to_string(), String::new()),
        };
    }
    // Unquoted paths with spaces: the program ends at the first known extension followed by a blank.
    let lower = c.to_ascii_lowercase();
    let end = [".exe", ".bat", ".cmd", ".com", ".lnk", ".msc", ".cpl", ".vbs", ".js", ".ps1"]
        .iter()
        .flat_map(|ext| {
            lower
                .match_indices(ext)
                .map(|(i, m)| i + m.len())
                .filter(|&e| lower[e..].chars().next().is_none_or(char::is_whitespace))
        })
        .min();
    match end {
        Some(e) => (c[..e].to_string(), c[e..].trim().to_string()),
        None => match c.split_once(char::is_whitespace) {
            Some((a, b)) => (a.to_string(), b.trim().to_string()),
            None => (c, String::new()),
        },
    }
}

/// Absolute local or UNC path without `..`, trailing dots/blanks or trailing separator.
pub(crate) fn normalize(path: &str) -> Option<PathBuf> {
    let p = expand_env(path.trim().trim_matches('"').trim());
    let p = p.replace('/', "\\");
    let p = Path::new(&p);
    if !p.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for part in p.components() {
        match part {
            Component::ParentDir => return None,
            Component::CurDir => {}
            Component::Normal(n) => {
                let s = n.to_string_lossy();
                if s.ends_with('.')
                    || s.ends_with(' ')
                    || s.contains(['*', '?', '<', '>', '|', '"', ':'])
                {
                    return None;
                }
                out.push(n);
            }
            other => out.push(other.as_os_str()),
        }
    }
    Some(out)
}

pub(crate) fn lower(p: &Path) -> String {
    p.to_string_lossy().trim_end_matches('\\').to_lowercase()
}

/// `path` is `root` or lies inside it (whole segments); `strict` excludes equality.
pub(crate) fn under(path: &Path, root: &Path, strict: bool) -> bool {
    let (p, r) = (lower(path), lower(root));
    if r.is_empty() {
        return false;
    }
    (!strict && p == r) || p.strip_prefix(&r).is_some_and(|rest| rest.starts_with('\\'))
}

pub(crate) fn is_reparse(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_attributes() & REPARSE != 0)
}

/// The path itself or one of its parents is a junction or symbolic link.
pub(crate) fn reparse_in_chain(path: &Path) -> bool {
    path.ancestors().filter(|a| a.parent().is_some()).any(is_reparse)
}

fn sid_string(sid: PSID) -> String {
    // SAFETY: the SID comes from a live security descriptor; the string is freed after copying.
    unsafe {
        let mut text = PWSTR::null();
        if ConvertSidToStringSidW(sid, &mut text).is_err() {
            return String::new();
        }
        let s = text.to_string().unwrap_or_default();
        LocalFree(Some(HLOCAL(text.0 as *mut c_void)));
        s
    }
}

/// SYSTEM, Administrators, TrustedInstaller and CREATOR OWNER.
fn privileged_sid(sid: &str) -> bool {
    matches!(sid, "S-1-5-18" | "S-1-5-32-544" | "S-1-3-0") || sid.starts_with("S-1-5-80-956008885-")
}

/// Some account without administrator rights holds one of the `mask` rights on `path`.
/// Unreadable security information counts as writable.
fn grants_users(path: &Path, mask: u32) -> bool {
    const ALLOWED: u8 = 0;
    const INHERIT_ONLY: u8 = 0x08;
    let name = wide(path);
    // SAFETY: all pointers point into the descriptor, which is freed at the end.
    unsafe {
        let mut owner = PSID::default();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let status = GetNamedSecurityInfoW(
            PCWSTR(name.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut dacl),
            None,
            &mut sd,
        );
        if status.is_err() {
            return true;
        }
        let mut result = dacl.is_null() || !privileged_sid(&sid_string(owner));
        if !dacl.is_null() {
            for i in 0..(*dacl).AceCount {
                let mut ace: *mut c_void = std::ptr::null_mut();
                if GetAce(dacl, u32::from(i), &mut ace).is_err() {
                    result = true;
                    break;
                }
                let header = &*(ace as *const ACE_HEADER);
                if header.AceType != ALLOWED || header.AceFlags & INHERIT_ONLY != 0 {
                    continue;
                }
                let allowed = &*(ace as *const ACCESS_ALLOWED_ACE);
                let sid = PSID(&allowed.SidStart as *const u32 as *mut c_void);
                if allowed.Mask & mask != 0 && !privileged_sid(&sid_string(sid)) {
                    result = true;
                    break;
                }
            }
        }
        LocalFree(Some(HLOCAL(sd.0)));
        result
    }
}

/// A normal user can write into `path` or change who may (owner included).
pub(crate) fn writable_by_users(path: &Path) -> bool {
    // FILE_WRITE_DATA, FILE_APPEND_DATA, FILE_DELETE_CHILD, DELETE, WRITE_DAC, WRITE_OWNER, GENERIC_*
    grants_users(path, 0x2 | 0x4 | 0x40 | 0x1_0000 | 0x4_0000 | 0x8_0000 | 0x1000_0000 | 0x4000_0000)
}

/// True when a user without administrator rights could change what starting `file` runs.
pub(crate) fn user_writable(file: &Path) -> bool {
    // FILE_WRITE_DATA, FILE_APPEND_DATA, FILE_DELETE_CHILD, DELETE, WRITE_DAC, WRITE_OWNER, GENERIC_*
    const WRITE: u32 =
        0x2 | 0x4 | 0x40 | 0x1_0000 | 0x4_0000 | 0x8_0000 | 0x1000_0000 | 0x4000_0000;
    // Higher up only the rights that allow replacing an existing child matter.
    const REPLACE: u32 = 0x40 | 0x1_0000 | 0x4_0000 | 0x8_0000 | 0x1000_0000;
    let Some(text) = file.to_str() else { return true };
    if text.starts_with(r"\\") || !file.is_file() || reparse_in_chain(file) {
        return true;
    }
    file.ancestors().enumerate().any(|(depth, p)| match depth {
        0 | 1 => grants_users(p, WRITE),
        // The drive root itself cannot be renamed or deleted.
        _ if p.parent().is_none() => false,
        _ => grants_users(p, REPLACE),
    })
}

pub(crate) fn hash(s: &str) -> String {
    Sha256::digest(s.to_lowercase().as_bytes())
        .iter()
        .take(12)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `prefix|key`, hashed when the key would not be a valid item id.
pub(crate) fn item_id(prefix: &str, key: &str) -> String {
    let id = format!("{prefix}|{key}");
    if omni_core::util::valid_item_id(&id) { id } else { format!("{prefix}|#{}", hash(key)) }
}

#[derive(Debug)]
struct Localized(Text);
impl std::fmt::Display for Localized {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.en)
    }
}
impl std::error::Error for Localized {}

/// An own error message in both languages, carried inside `io::Error`.
pub(crate) fn fail(text: Text) -> io::Error {
    io::Error::other(Localized(text))
}

/// Own messages translated, system messages as they are.
pub(crate) fn text_of(e: &io::Error) -> Text {
    e.get_ref()
        .and_then(|i| i.downcast_ref::<Localized>())
        .map_or_else(|| Text::raw(e.to_string()), |l| l.0.clone())
}

pub(crate) struct Exit {
    pub code: i32,
    pub timed_out: bool,
}

/// Starts `exe` with the token of the desktop shell, so an elevated process runs it as the normal
/// interactive user. `args` is passed verbatim.
pub(crate) fn run_as_shell_user(exe: &Path, args: &str, timeout: Duration) -> io::Result<Exit> {
    let application = wide(exe);
    let mut line = wide(format!("\"{}\" {args}", exe.display()));
    let dir = wide(exe.parent().unwrap_or(Path::new(r"C:\")));
    // SAFETY: handles are owned by guards; buffers are NUL terminated and outlive the calls.
    unsafe {
        let shell = GetShellWindow();
        let mut pid = 0u32;
        GetWindowThreadProcessId(shell, Some(&mut pid));
        if shell.is_invalid() || pid == 0 {
            return Err(fail(t!(
                "Kein angemeldeter Desktop gefunden",
                "No interactive desktop found"
            )));
        }
        let process = Handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?);
        let mut token = HANDLE::default();
        OpenProcessToken(process.0, TOKEN_DUPLICATE | TOKEN_QUERY, &mut token)?;
        let token = Handle(token);
        let mut primary = HANDLE::default();
        DuplicateTokenEx(
            token.0,
            TOKEN_ALL_ACCESS,
            None,
            SecurityImpersonation,
            TokenPrimary,
            &mut primary,
        )?;
        let primary = Handle(primary);
        let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        let mut info = PROCESS_INFORMATION::default();
        // The user's own environment: ours has a temp folder the user cannot write to.
        let mut environment: *mut c_void = std::ptr::null_mut();
        CreateEnvironmentBlock(&mut environment, Some(primary.0), false)?;
        let started = CreateProcessWithTokenW(
            primary.0,
            LOGON_WITH_PROFILE,
            PCWSTR(application.as_ptr()),
            Some(PWSTR(line.as_mut_ptr())),
            CREATE_UNICODE_ENVIRONMENT,
            Some(environment),
            PCWSTR(dir.as_ptr()),
            &startup,
            &mut info,
        );
        let _ = DestroyEnvironmentBlock(environment);
        started?;
        let _thread = Handle(info.hThread);
        let child = Handle(info.hProcess);
        let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
        if WaitForSingleObject(child.0, ms).0 != 0 {
            return Ok(Exit { code: -999, timed_out: true });
        }
        let mut code = 0u32;
        GetExitCodeProcess(child.0, &mut code)?;
        Ok(Exit { code: code as i32, timed_out: false })
    }
}

/// Runs a program directly (same rights as this process). Never cancelled and never killed:
/// stopping a vendor uninstaller half way leaves a broken installation. After `timeout` only the
/// waiting ends, so it gets no pipes that would break when this process stops listening.
pub(crate) fn run_direct(exe: &Path, args: &[&str], timeout: Duration) -> io::Result<Exit> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if !exe.is_absolute() {
        return Err(io::Error::other("program path must be absolute"));
    }
    let mut child = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Exit { code: status.code().unwrap_or(-1), timed_out: false });
        }
        if started.elapsed() >= timeout {
            return Ok(Exit { code: -999, timed_out: true });
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Existing local files a command line names: the program and absolute paths among its arguments
/// (rundll32, script hosts and launchers carry the real target there).
pub(crate) fn command_files(command: &str) -> Vec<PathBuf> {
    let command = command.trim();
    let (exe, args) = split_command(command.strip_prefix(r"\??\").unwrap_or(command));
    std::iter::once(exe)
        .chain(split_args(&args))
        .filter_map(|p| normalize(&p))
        .filter(|p| !p.to_string_lossy().starts_with(r"\\") && p.is_file())
        .collect()
}

/// The reparse tag of `path` itself; `None` for ordinary files and folders.
pub(crate) fn reparse_tag(path: &Path) -> Option<u32> {
    let name = wide(path);
    let mut data = WIN32_FIND_DATAW::default();
    // SAFETY: NUL terminated path, valid out structure; the search handle is closed.
    unsafe {
        let search = FindFirstFileW(PCWSTR(name.as_ptr()), &mut data).ok()?;
        let _ = FindClose(search);
    }
    (data.dwFileAttributes & REPARSE != 0).then_some(data.dwReserved0)
}

/// Target and arguments of a shortcut; `None` when it has no plain file target.
pub(crate) fn shortcut_target(lnk: &Path) -> Option<(String, String)> {
    let _com = Com::init();
    let name = wide(lnk);
    // SAFETY: COM calls on freshly created objects with valid buffers.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        file.Load(PCWSTR(name.as_ptr()), STGM_READ).ok()?;
        let mut path = [0u16; 1024];
        let mut data = WIN32_FIND_DATAW::default();
        // 4 = SLGP_RAWPATH: variables stay unexpanded, expand_env handles them.
        link.GetPath(&mut path, &mut data, 4).ok()?;
        let mut args = [0u16; 2048];
        let _ = link.GetArguments(&mut args);
        let text = |b: &[u16]| {
            let n = b.iter().position(|c| *c == 0).unwrap_or(b.len());
            String::from_utf16_lossy(&b[..n])
        };
        let target = expand_env(&text(&path));
        (!target.is_empty()).then(|| (target, text(&args)))
    }
}

#[cfg(test)]
pub(crate) fn create_shortcut(lnk: &Path, target: &Path, args: &str) -> windows::core::Result<()> {
    let _com = Com::init();
    let (lnk, target, args) = (wide(lnk), wide(target), wide(args));
    // SAFETY: NUL terminated strings, fresh COM object.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(PCWSTR(target.as_ptr()))?;
        link.SetArguments(PCWSTR(args.as_ptr()))?;
        link.cast::<IPersistFile>()?.Save(PCWSTR(lnk.as_ptr()), true)
    }
}

/// Where backups go: elevated processes only write into the protected machine folder.
pub(crate) fn backup_dir(elevated: bool) -> io::Result<PathBuf> {
    let base = if elevated {
        crate::store::harden(&paths::machine_data())?;
        paths::machine_data()
    } else {
        paths::user_data()
    };
    Ok(base.join("backups"))
}

pub(crate) fn file_label(s: &str) -> String {
    let clean: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' })
        .collect();
    let skip = clean.len().saturating_sub(60);
    clean[skip..].to_string()
}

pub(crate) fn stamp() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis())
}

/// `reg.exe export` of `key` (for example `HKCU\Software\X\Y`) into `dir`.
pub(crate) fn export_reg(key: &str, dir: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let file = dir.join(format!("{}-{}.reg", stamp(), file_label(key)));
    let target = file.to_string_lossy().into_owned();
    let out = crate::proc::run(
        &paths::tool("reg.exe"),
        &["export", key, &target, "/y", "/reg:64"],
        Duration::from_secs(120),
        &Cancel::default(),
        |_| {},
    )?;
    if out.ok() && file.is_file() {
        Ok(file)
    } else {
        let line = out.last_line();
        Err(fail(t!(
            "Sicherung der Registrierung fehlgeschlagen: {line}",
            "Registry backup failed: {line}"
        )))
    }
}

#[cfg(test)]
pub(crate) mod testutil {
    //! Throwaway registry key and folder, removed on drop.
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};
    use windows_registry::CURRENT_USER;

    static NEXT: AtomicU32 = AtomicU32::new(0);

    pub(crate) struct Sandbox {
        pub key: String,
        pub dir: PathBuf,
        base: String,
    }

    impl Sandbox {
        pub(crate) fn new(label: &str) -> Self {
            let n = NEXT.fetch_add(1, Ordering::SeqCst);
            let pid = std::process::id();
            let base = format!(r"Software\OmniTuneTest-{pid}");
            let key = format!(r"{base}\{label}{n}");
            CURRENT_USER.create(&key).unwrap();
            // Canonical form: the temp folder may be handed out with 8.3 short names.
            let tmp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
            let tmp = PathBuf::from(tmp.to_string_lossy().trim_start_matches(r"\\?\"));
            let dir = tmp.join(format!("ot-sandbox-{pid}-{label}{n}"));
            std::fs::create_dir_all(&dir).unwrap();
            Self { key, dir, base }
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = CURRENT_USER.remove_tree(&self.key);
            if CURRENT_USER
                .open(&self.base)
                .and_then(|k| k.keys().map(|mut i| i.next().is_none()))
                .unwrap_or(false)
            {
                let _ = CURRENT_USER.remove_tree(&self.base);
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines() {
        let split = |c| split_command(c);
        assert_eq!(
            split(r#""C:\Program Files\A B\app.exe" /min"#).0,
            r"C:\Program Files\A B\app.exe"
        );
        assert_eq!(
            split(r"C:\Program Files\A B\app.exe -x"),
            (r"C:\Program Files\A B\app.exe".into(), "-x".into())
        );
        assert_eq!(split(r"C:\x\y.exe").0, r"C:\x\y.exe");
        assert_eq!(split(r"C:\x.com.files\y.exe /S").0, r"C:\x.com.files\y.exe");
        assert_eq!(split("").0, "");
        assert_eq!(split_args(r#"/S "/D=C:\a b" x"#), ["/S", r"/D=C:\a b", "x"]);
        assert!(split_args(" ").is_empty());
    }

    #[test]
    fn a_timeout_leaves_the_program_running() {
        let s = testutil::Sandbox::new("wait");
        let marker = s.dir.join("done.txt");
        let line = format!("ping -n 3 127.0.0.1 >nul & echo x>{}", marker.display());
        let cmd = paths::tool("cmd.exe");
        let exit = run_direct(&cmd, &["/d", "/c", &line], Duration::from_millis(200)).unwrap();
        assert!(exit.timed_out && !marker.exists());
        let end = Instant::now() + Duration::from_secs(20);
        while !marker.exists() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(marker.exists(), "the program was stopped");
        std::thread::sleep(Duration::from_millis(300));
    }

    #[test]
    fn files_named_by_a_command() {
        let ping = paths::tool("ping.exe");
        let host = paths::tool("rundll32.exe");
        let line = format!("\"{}\" \"{}\" C:\\missing\\x.dll", host.display(), ping.display());
        assert_eq!(command_files(&line), [host, ping]);
        assert!(command_files("MsiExec.exe /X{0}").is_empty());
    }

    #[test]
    fn paths_normalise() {
        assert_eq!(normalize(r#""C:\a\b\""#).unwrap(), PathBuf::from(r"C:\a\b"));
        for bad in [r"a\b", r"C:\a\..\Windows", r"C:\a.\b", r"C:\a \b", "", r"C:\a\*"] {
            assert!(normalize(bad).is_none(), "{bad}");
        }
        assert!(under(Path::new(r"C:\A\b"), Path::new(r"c:\a"), true));
        assert!(!under(Path::new(r"C:\ab"), Path::new(r"C:\a"), false));
        assert!(!under(Path::new(r"C:\a"), Path::new(r"C:\a"), true));
    }

    #[test]
    fn variables_come_from_known_folders() {
        assert_eq!(expand_env(r"%WINDIR%\x"), format!(r"{}\x", paths::windows_dir().display()));
        assert_eq!(expand_env("%TEMP%\\100%"), "%TEMP%\\100%");
    }

    #[test]
    fn trust_follows_the_acl() {
        assert!(!user_writable(&paths::tool("ping.exe")));
        let s = testutil::Sandbox::new("acl");
        let exe = s.dir.join("u.exe");
        std::fs::write(&exe, b"x").unwrap();
        assert!(user_writable(&exe));
        assert!(user_writable(&s.dir.join("missing.exe")));
    }
}
