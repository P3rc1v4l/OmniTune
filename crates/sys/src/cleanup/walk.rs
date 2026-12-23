//! Handle based directory walker used for measuring and deleting.
//!
//! The process may run elevated on folders a normal user can write, so no path below the base is
//! ever resolved twice: every component is opened relative to its parent's handle without
//! following reparse points, checked on the opened handle, and deleted through that same handle.
//! Swapping a folder for a junction between listing and opening therefore only yields the junction
//! itself, which is never entered.
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use omni_core::Cancel;
use windows::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows::Wdk::Storage::FileSystem::{
    FILE_OPEN, FILE_OPEN_FOR_BACKUP_INTENT, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
    NtCreateFile,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_NO_MORE_FILES, HANDLE, NTSTATUS, OBJ_CASE_INSENSITIVE, UNICODE_STRING,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, DELETE, FILE_ACCESS_RIGHTS, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_DISPOSITION_FLAG_DELETE,
    FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX, FILE_DISPOSITION_INFO_EX_FLAGS,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_NAME_NORMALIZED,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_MODE, FILE_SHARE_NONE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_STANDARD_INFO, FILE_WRITE_DATA, FILE_TRAVERSE, FileAttributeTagInfo, FileDispositionInfo,
    FileDispositionInfoEx, FileFullDirectoryInfo, FileFullDirectoryRestartInfo, FileStandardInfo,
    GetFileInformationByHandleEx, GetFinalPathNameByHandleW, OPEN_EXISTING, SYNCHRONIZE,
    SetFileInformationByHandle,
};
use windows::Win32::System::IO::IO_STATUS_BLOCK;
use windows::core::{PCWSTR, PWSTR};

const MAX_DEPTH: u32 = 200;
const STATUS_ACCESS_DENIED: u32 = 0xC000_0022;
const STATUS_NOT_FOUND: [u32; 2] = [0xC000_0034, 0xC000_003A];

/// Where a walk starts. `user_writable` bases come from per user settings and are refused when
/// they resolve into a system location.
#[derive(Clone, Debug)]
pub struct Base {
    pub path: PathBuf,
    pub user_writable: bool,
}

#[derive(Clone, Copy)]
pub struct Rules {
    /// Files and folders must be older (creation and last write).
    pub min_age: Duration,
    pub name: Option<fn(&str) -> bool>,
    pub recurse: bool,
    /// Remove folders that end up empty.
    pub prune_dirs: bool,
    /// Delete links themselves (never their targets).
    pub remove_links: bool,
    /// Use backup/restore privileges (already enabled by the caller).
    pub backup: bool,
    /// Leave out entries directly below the start that something still needs (see [`Keep`]).
    pub guarded: bool,
}

/// Lower case full paths that must survive, together with the entry below the start they are in.
#[derive(Clone, Debug, Default)]
pub struct Keep {
    pub paths: Vec<String>,
    /// The list could not be read completely: keep everything.
    pub unknown: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            min_age: Duration::ZERO,
            name: None,
            recurse: true,
            prune_dirs: true,
            remove_links: false,
            backup: false,
            guarded: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub files: u64,
    pub bytes: u64,
    /// In use or access denied.
    pub skipped: u64,
    /// Entries left out because of [`Keep`] or a file in use inside.
    pub kept: u64,
    pub cancelled: bool,
}

impl Stats {
    pub fn add(&mut self, other: Stats) {
        self.files += other.files;
        self.bytes += other.bytes;
        self.skipped += other.skipped;
        self.kept += other.kept;
        self.cancelled |= other.cancelled;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Missing,
    Denied,
    /// A link on the way to the folder, or a base that resolves somewhere it must not.
    Unsafe,
    Io(u32),
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by this module and is closed exactly once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn status_error(status: NTSTATUS) -> Error {
    let code = status.0 as u32;
    if code == STATUS_ACCESS_DENIED {
        Error::Denied
    } else if STATUS_NOT_FOUND.contains(&code) {
        Error::Missing
    } else {
        Error::Io(code)
    }
}

/// Opens one entry below `parent` without following a reparse point.
fn open_at(
    parent: &Handle,
    name: &[u16],
    access: FILE_ACCESS_RIGHTS,
    share: FILE_SHARE_MODE,
    backup: bool,
) -> Result<Handle, Error> {
    let bytes = u16::try_from(name.len() * 2).map_err(|_| Error::Unsafe)?;
    let ustr = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: PWSTR(name.as_ptr().cast_mut()),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.0,
        ObjectName: &ustr,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: std::ptr::null(),
        SecurityQualityOfService: std::ptr::null(),
    };
    let mut options = FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
    if backup {
        options |= FILE_OPEN_FOR_BACKUP_INTENT;
    }
    let mut handle = HANDLE::default();
    let mut io = IO_STATUS_BLOCK::default();
    // SAFETY: all pointers refer to locals that outlive the call; the name is only read.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access | SYNCHRONIZE,
            &attributes,
            &mut io,
            None,
            FILE_ATTRIBUTE_NORMAL,
            share,
            FILE_OPEN,
            options,
            None,
            0,
        )
    };
    if status.0 >= 0 { Ok(Handle(handle)) } else { Err(status_error(status)) }
}

/// Folder handle, preferably able to delete and keeping others from renaming it meanwhile.
fn open_dir(parent: &Handle, name: &[u16], backup: bool) -> Result<(Handle, bool), Error> {
    let list = FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES;
    let shared = FILE_SHARE_READ | FILE_SHARE_WRITE;
    if let Ok(h) = open_at(parent, name, list | DELETE, shared, backup) {
        return Ok((h, true));
    }
    open_at(parent, name, list, shared, backup)
        .or_else(|_| open_at(parent, name, list, shared | FILE_SHARE_DELETE, backup))
        .map(|h| (h, false))
}

fn attributes(h: &Handle) -> Result<u32, Error> {
    let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
    // SAFETY: the buffer has exactly the size of the requested structure.
    unsafe {
        GetFileInformationByHandleEx(
            h.0,
            FileAttributeTagInfo,
            (&raw mut info).cast::<c_void>(),
            size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    }
    .map_err(|e| Error::Io(e.code().0 as u32))?;
    Ok(info.FileAttributes)
}

fn is_plain_dir(attrs: u32) -> bool {
    attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0 && attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0
}

fn links(h: &Handle) -> u32 {
    let mut info = FILE_STANDARD_INFO::default();
    // SAFETY: as above.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            h.0,
            FileStandardInfo,
            (&raw mut info).cast::<c_void>(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
    };
    if ok.is_ok() { info.NumberOfLinks } else { 0 }
}

/// Marks the opened entry for deletion; the name disappears when the handle closes.
fn dispose(h: &Handle) -> bool {
    let ex = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
            FILE_DISPOSITION_FLAG_DELETE.0
                | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0
                | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0,
        ),
    };
    // SAFETY: both structures are passed with their own size.
    unsafe {
        SetFileInformationByHandle(
            h.0,
            FileDispositionInfoEx,
            (&raw const ex).cast::<c_void>(),
            size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
        .is_ok()
            || {
                // File systems without the extended form (FAT, some network drives).
                let plain = FILE_DISPOSITION_INFO { DeleteFile: true };
                SetFileInformationByHandle(
                    h.0,
                    FileDispositionInfo,
                    (&raw const plain).cast::<c_void>(),
                    size_of::<FILE_DISPOSITION_INFO>() as u32,
                )
                .is_ok()
            }
    }
}

struct Entry {
    name: Vec<u16>,
    attrs: u32,
    size: u64,
    /// Newer of creation and last write, in 100 ns ticks since 1601.
    newest: u64,
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4)?.try_into().ok().map(u32::from_le_bytes)
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    b.get(at..at + 8)?.try_into().ok().map(u64::from_le_bytes)
}

/// Parses a chain of `FILE_FULL_DIR_INFO` records with bounds checks.
fn parse(buf: &[u8], out: &mut Vec<Entry>) {
    let mut at = 0usize;
    loop {
        let Some(rec) = buf.get(at..) else { return };
        let (Some(next), Some(created), Some(written), Some(size), Some(attrs), Some(len)) = (
            u32_at(rec, 0),
            u64_at(rec, 8),
            u64_at(rec, 24),
            u64_at(rec, 40),
            u32_at(rec, 56),
            u32_at(rec, 60),
        ) else {
            return;
        };
        let Some(raw) = rec.get(68..68 + len as usize) else { return };
        let name: Vec<u16> =
            raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let dots = name == [46u16] || name == [46u16, 46];
        if !dots && !name.is_empty() {
            out.push(Entry { name, attrs, size, newest: created.max(written) });
        }
        if next == 0 {
            return;
        }
        at += next as usize;
    }
}

fn list(dir: &Handle) -> Result<Vec<Entry>, Error> {
    // u64 keeps the records 8 byte aligned as the API requires.
    let mut buf = vec![0u64; 8192];
    let bytes = buf.len() * 8;
    let mut out = Vec::new();
    let mut class = FileFullDirectoryRestartInfo;
    loop {
        // SAFETY: the buffer is writable for `bytes` bytes.
        let r = unsafe {
            GetFileInformationByHandleEx(dir.0, class, buf.as_mut_ptr().cast::<c_void>(), bytes as u32)
        };
        if let Err(e) = r {
            return if e.code() == ERROR_NO_MORE_FILES.to_hresult() {
                Ok(out)
            } else {
                Err(Error::Io(e.code().0 as u32))
            };
        }
        // SAFETY: viewing initialised u64 storage as bytes.
        let view = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), bytes) };
        parse(view, &mut out);
        class = FileFullDirectoryInfo;
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn final_path(h: &Handle) -> Option<String> {
    let mut buf = vec![0u16; 32_768];
    // SAFETY: writes at most buf.len() units.
    let n = unsafe { GetFinalPathNameByHandleW(h.0, &mut buf, FILE_NAME_NORMALIZED) } as usize;
    if n == 0 || n >= buf.len() {
        return None;
    }
    let s = String::from_utf16_lossy(&buf[..n]);
    Some(s.strip_prefix(r"\\?\").unwrap_or(&s).trim_end_matches('\\').to_lowercase())
}

fn inside(path: &str, root: &Path) -> bool {
    let root = root.to_string_lossy().trim_end_matches('\\').to_lowercase();
    !root.is_empty()
        && path.strip_prefix(&root).is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
}

fn system_locations() -> [PathBuf; 4] {
    [
        crate::paths::windows_dir(),
        crate::paths::program_files(),
        crate::paths::program_files_x86(),
        crate::paths::program_data(),
    ]
}

fn is_drive_root(path: &Path) -> bool {
    !path.components().any(|c| matches!(c, Component::Normal(_)))
}

fn open_base(base: &Base) -> Result<Handle, Error> {
    // An unresolved known folder is an empty path; `join` would make it relative.
    let has_drive = matches!(base.path.components().next(), Some(Component::Prefix(_)));
    if !base.path.is_absolute() || !has_drive {
        return Err(Error::Unsafe);
    }
    let name: Vec<u16> = base.path.as_os_str().encode_wide().chain(Some(0)).collect();
    // Backup semantics are required to open a folder at all.
    let flags = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS;
    let access = FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
    // SAFETY: NUL terminated path, no security attributes or template.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(name.as_ptr()),
            access.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            flags,
            None,
        )
    }
    .map(Handle)
    .map_err(|e| match (e.code().0 as u32) & 0xFFFF {
        2 | 3 => Error::Missing,
        5 => Error::Denied,
        _ => Error::Io(e.code().0 as u32),
    })?;
    if !is_plain_dir(attributes(&handle)?) {
        return Err(Error::Unsafe);
    }
    if base.user_writable {
        let real = final_path(&handle).ok_or(Error::Unsafe)?;
        if system_locations().iter().any(|p| inside(&real, p)) {
            return Err(Error::Unsafe);
        }
    }
    Ok(handle)
}

fn components(rel: &str) -> Result<Vec<&str>, Error> {
    let parts: Vec<&str> = rel.split(['\\', '/']).filter(|p| !p.is_empty()).collect();
    if parts.iter().any(|p| *p == "." || *p == ".." || p.contains(':')) {
        return Err(Error::Unsafe);
    }
    Ok(parts)
}

/// Opens `base\rel` one component at a time; a link anywhere on the way is refused.
fn open_root(base: &Base, rel: &str, backup: bool) -> Result<Handle, Error> {
    let parts = components(rel)?;
    if parts.is_empty() && is_drive_root(&base.path) {
        return Err(Error::Unsafe);
    }
    let mut current = open_base(base)?;
    for part in parts {
        let access = FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES;
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let next = open_at(&current, &wide(part), access, share, backup)?;
        if !is_plain_dir(attributes(&next)?) {
            return Err(Error::Unsafe);
        }
        current = next;
    }
    Ok(current)
}

/// Names of the real (not linked) folders directly below `base\rel`; empty when unreadable.
pub fn subdirs(base: &Base, rel: &str) -> Vec<String> {
    let Ok(dir) = open_root(base, rel, false) else { return Vec::new() };
    let mut names: Vec<String> = list(&dir)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| is_plain_dir(e.attrs))
        .filter_map(|e| String::from_utf16(&e.name).ok())
        .collect();
    names.sort();
    names
}

struct Walk<'a> {
    rules: Rules,
    delete: bool,
    cancel: &'a Cancel,
    cutoff: u64,
    stats: Stats,
    tick: &'a mut dyn FnMut(&Stats),
    /// Path of the start and what to keep below it.
    keep: Option<(String, &'a Keep)>,
    /// Runs between listing an entry and opening it (race tests).
    #[cfg(test)]
    before_open: Option<&'a dyn Fn(&str)>,
}

impl Walk<'_> {
    fn old_enough(&self, e: &Entry) -> bool {
        self.rules.min_age.is_zero() || e.newest < self.cutoff
    }

    /// Something still needs `e`, an entry directly below the start.
    fn needed(&self, dir: &Handle, e: &Entry) -> bool {
        let Some((start, keep)) = &self.keep else { return false };
        let path = format!("{start}\\{}", String::from_utf16_lossy(&e.name).to_lowercase());
        keep.unknown
            || keep.paths.iter().any(|k| inside(k, Path::new(&path)))
            // Looking for open files disturbs their owner for a moment, so not while measuring.
            || (self.delete && is_plain_dir(e.attrs) && self.in_use(dir, e, 0))
    }

    /// Whether some file below the folder `e` is open or running.
    fn in_use(&self, parent: &Handle, e: &Entry, depth: u32) -> bool {
        const SHARING_VIOLATION: u32 = 0xC000_0043;
        if self.cancel.is_cancelled() || depth > MAX_DEPTH {
            return true;
        }
        let access = FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES;
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let folder = match open_at(parent, &e.name, access, share, false) {
            Ok(h) => h,
            Err(e) => return e != Error::Missing,
        };
        if !attributes(&folder).is_ok_and(is_plain_dir) {
            return false;
        }
        let Ok(entries) = list(&folder) else { return true };
        entries.iter().any(|e| {
            if e.attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
                return false;
            }
            if e.attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
                return self.in_use(&folder, e, depth + 1);
            }
            let open = |access| open_at(&folder, &e.name, access, FILE_SHARE_NONE, false).err();
            open(DELETE | FILE_READ_ATTRIBUTES).is_some_and(|e| e != Error::Missing)
                // Running programs and loaded libraries only refuse writing.
                || open(FILE_WRITE_DATA) == Some(Error::Io(SHARING_VIOLATION))
        })
    }

    /// Returns false when cancelled.
    fn dir(&mut self, dir: &Handle, depth: u32) -> bool {
        let entries = match list(dir) {
            Ok(v) => v,
            Err(_) => {
                self.stats.skipped += 1;
                return true;
            }
        };
        for e in entries {
            if self.cancel.is_cancelled() {
                self.stats.cancelled = true;
                return false;
            }
            #[cfg(test)]
            if let Some(f) = self.before_open {
                f(&String::from_utf16_lossy(&e.name));
            }
            if depth == 0 && self.needed(dir, &e) {
                self.stats.kept += 1;
                continue;
            }
            let link = e.attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0;
            let is_dir = e.attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
            if link {
                if self.rules.remove_links && self.delete {
                    self.link(dir, &e);
                }
            } else if is_dir {
                if self.rules.recurse && depth < MAX_DEPTH && !self.child(dir, &e, depth) {
                    return false;
                }
            } else {
                self.file(dir, &e);
            }
        }
        true
    }

    fn child(&mut self, parent: &Handle, e: &Entry, depth: u32) -> bool {
        // Only a deleting walk asks for DELETE and keeps others from renaming the folder.
        let opened = if self.delete {
            open_dir(parent, &e.name, self.rules.backup)
        } else {
            let list = FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES;
            let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
            open_at(parent, &e.name, list, share, self.rules.backup).map(|h| (h, false))
        };
        let (handle, deletable) = match opened {
            Ok(h) => h,
            Err(Error::Missing) => return true,
            Err(_) => {
                self.stats.skipped += 1;
                return true;
            }
        };
        // It may have been replaced by a link since it was listed.
        if !attributes(&handle).is_ok_and(is_plain_dir) {
            return true;
        }
        if !self.dir(&handle, depth + 1) {
            return false;
        }
        if self.delete && deletable && self.rules.prune_dirs && self.old_enough(e) {
            // Fails for folders that are not empty, which is intended.
            dispose(&handle);
        }
        true
    }

    fn link(&mut self, parent: &Handle, e: &Entry) {
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        match open_at(parent, &e.name, DELETE | FILE_READ_ATTRIBUTES, share, self.rules.backup) {
            Ok(h) if dispose(&h) => {}
            _ => self.stats.skipped += 1,
        }
    }

    fn file(&mut self, parent: &Handle, e: &Entry) {
        if !self.old_enough(e) {
            return;
        }
        if let Some(wanted) = self.rules.name
            && !wanted(&String::from_utf16_lossy(&e.name))
        {
            return;
        }
        if !self.delete {
            self.stats.files += 1;
            self.stats.bytes += e.size;
            return;
        }
        // No sharing: a file somebody has open (even "share delete") counts as in use.
        let access = DELETE | FILE_READ_ATTRIBUTES;
        let handle = match open_at(parent, &e.name, access, FILE_SHARE_NONE, self.rules.backup) {
            Ok(h) => h,
            Err(Error::Missing) => return,
            Err(_) => {
                self.stats.skipped += 1;
                return;
            }
        };
        let plain = attributes(&handle).is_ok_and(|a| {
            a & (FILE_ATTRIBUTE_DIRECTORY.0 | FILE_ATTRIBUTE_REPARSE_POINT.0) == 0
        });
        if !plain {
            return;
        }
        // Removing one of several hard links frees nothing.
        let frees = links(&handle) == 1;
        if dispose(&handle) {
            self.stats.files += 1;
            if frees {
                self.stats.bytes += e.size;
            }
            (self.tick)(&self.stats);
        } else {
            self.stats.skipped += 1;
        }
    }
}

fn ticks_before_now(age: Duration) -> u64 {
    const EPOCH_1601: u64 = 11_644_473_600;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    now.saturating_sub(age)
        .as_secs()
        .saturating_add(EPOCH_1601)
        .saturating_mul(10_000_000)
}

/// Measures (`delete == false`) or deletes the contents of `base\rel`. The folder itself stays.
pub fn walk(
    base: &Base,
    rel: &str,
    rules: Rules,
    delete: bool,
    cancel: &Cancel,
    keep: Option<&Keep>,
    tick: &mut dyn FnMut(&Stats),
) -> Result<Stats, Error> {
    let root = open_root(base, rel, rules.backup)?;
    let keep = match keep {
        Some(k) => Some((final_path(&root).ok_or(Error::Unsafe)?, k)),
        None => None,
    };
    let mut w = Walk {
        rules,
        delete,
        cancel,
        cutoff: ticks_before_now(rules.min_age),
        stats: Stats::default(),
        tick,
        keep,
        #[cfg(test)]
        before_open: None,
    };
    w.dir(&root, 0);
    Ok(w.stats)
}

#[cfg(test)]
#[path = "walk_tests.rs"]
mod tests;
