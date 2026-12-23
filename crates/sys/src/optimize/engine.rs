//! Read, apply, verify and revert catalog operations. The previous raw state of every target is
//! stored before the first change.
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use omni_core::{Text, t};
use serde::{Deserialize, Serialize};
use windows::Win32::System::Registry::{HKEY, RegDeleteKeyW};
use windows::core::HSTRING;
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE, Type, USERS};

use super::catalog::{Data, Hive, Op, Reg, Tweak};
use super::native;

const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const REG_QWORD: u32 = 11;
const MAX_STATE: u64 = 1 << 20;
const MAX_VALUE: usize = 1024;

/// State of one target, both as read now and as stored for reverting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Prior {
    /// `value` is (registry type, raw bytes); `created` counts the keys that did not exist.
    Reg { value: Option<(u32, Vec<u8>)>, created: u8 },
    Service { start: u32, delayed: bool },
    Task { enabled: bool },
    Hibernate { on: bool },
    Plan { guid: String },
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct StateFile {
    version: u32,
    /// "<scope>|<tweak id>" to operation index to previous state.
    entries: BTreeMap<String, BTreeMap<usize, Prior>>,
    /// "<scope>|<registry key>" of keys that did not exist before. Several tweaks share a key, so
    /// the last one reverted removes it, whichever that is.
    #[serde(default)]
    created: BTreeSet<String>,
}

pub struct Root {
    pub key: &'static Key,
    pub prefix: String,
}

/// Where registry operations and state files live. Tests point all of it at throwaway places.
pub struct Env {
    pub machine: Root,
    /// `None` when the desktop user cannot be determined: HKCU tweaks are then refused.
    pub user: Option<Root>,
    pub sid: String,
    pub machine_state: PathBuf,
    pub user_state: PathBuf,
    pub elevated: bool,
    /// Lock down the machine data folder before writing there.
    pub harden: bool,
}

impl Env {
    pub fn system() -> Env {
        let elevated = native::is_elevated();
        let sid = native::desktop_user_sid();
        let user = if elevated {
            sid.as_ref().map(|s| Root { key: USERS, prefix: format!(r"{s}\") })
        } else {
            Some(Root { key: CURRENT_USER, prefix: String::new() })
        };
        Env {
            machine: Root { key: LOCAL_MACHINE, prefix: String::new() },
            user,
            sid: sid.unwrap_or_else(|| "current".into()),
            machine_state: crate::paths::machine_data().join("tweaks-state.json"),
            user_state: crate::paths::user_data().join("tweaks-state.json"),
            elevated,
            harden: true,
        }
    }

    fn locate(&self, r: &Reg) -> Result<(&'static Key, String), Text> {
        let root = match r.hive {
            Hive::Machine => &self.machine,
            Hive::User => self.user.as_ref().ok_or_else(|| {
                t!("Der angemeldete Benutzer konnte nicht ermittelt werden", "The signed-in user could not be determined")
            })?,
        };
        Ok((root.key, format!("{}{}", root.prefix, r.key)))
    }

    fn scope(&self, op: &Op) -> String {
        match op {
            Op::Reg(r) if r.hive == Hive::User => self.sid.clone(),
            _ => "machine".into(),
        }
    }

    /// Elevated processes never take state from the user writable file.
    fn state_path(&self, op: &Op) -> &Path {
        match op {
            Op::Reg(r) if r.hive == Hive::User && !self.elevated => &self.user_state,
            _ => &self.machine_state,
        }
    }

    /// Whether reverting would do anything: something was stored, or the Windows default differs
    /// from the applied state.
    pub fn can_revert(&self, tweak: &Tweak) -> bool {
        self.has_state(tweak) || tweak.ops.iter().any(|op| !is_on(op, &windows_default(op)))
    }

    /// For display only: an unelevated scan also sees what the elevated worker stored.
    pub fn has_state(&self, tweak: &Tweak) -> bool {
        tweak.ops.iter().any(|op| {
            let key = entry_key(self, op, tweak);
            [self.state_path(op), self.machine_state.as_path()]
                .iter()
                .any(|path| load(path).is_ok_and(|s| s.entries.contains_key(&key)))
        })
    }

    fn save(&self, path: &Path, state: &StateFile) -> Result<(), Text> {
        let fail = |e: std::io::Error| {
            let e = e.to_string();
            t!("Vorheriger Zustand nicht speicherbar: {e}", "Cannot store the previous state: {e}")
        };
        if self.harden && path == self.machine_state
            && let Some(dir) = path.parent() {
                crate::store::harden(dir).map_err(fail)?;
            }
        crate::store::write_json(path, state).map_err(fail)
    }
}

fn entry_key(env: &Env, op: &Op, tweak: &Tweak) -> String {
    format!("{}|{}", env.scope(op), tweak.id)
}

/// A missing file is an empty state; an unreadable or damaged one is an error so that the stored
/// originals are never overwritten.
fn load(path: &Path) -> Result<StateFile, Text> {
    let damaged = |e: String| {
        t!("Sicherungsdatei beschädigt, es wird nichts geändert: {e}", "State file damaged, nothing is changed: {e}")
    };
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Ok(StateFile { version: 1, ..Default::default() });
        }
        Err(e) => return Err(damaged(e.to_string())),
    };
    if meta.len() > MAX_STATE {
        return Err(damaged("too large".into()));
    }
    let bytes = std::fs::read(path).map_err(|e| damaged(e.to_string()))?;
    let state: StateFile = serde_json::from_slice(&bytes).map_err(|e| damaged(e.to_string()))?;
    if state.version != 1 {
        return Err(damaged("unknown version".into()));
    }
    Ok(state)
}

/// Is `prior` something this operation may write back? Applied to stored and captured states.
fn valid(op: &Op, prior: &Prior) -> bool {
    match (op, prior) {
        (Op::Reg(r), Prior::Reg { value, created }) => {
            let depth = r.key.split('\\').count();
            let value_ok = value.as_ref().is_none_or(|(ty, bytes)| {
                bytes.len() <= MAX_VALUE
                    && match *ty {
                        REG_DWORD => bytes.len() == 4,
                        REG_QWORD => bytes.len() == 8,
                        REG_BINARY => true,
                        // No paths: a planted state file must not point anything at a program.
                        REG_SZ | REG_EXPAND_SZ => !bytes.chunks(2).any(|c| c == [b'\\', 0]),
                        _ => false,
                    }
            });
            value_ok && usize::from(*created) <= depth
        }
        (Op::Service { .. }, Prior::Service { start, .. }) => (2..=4).contains(start),
        (Op::TaskOff { .. }, Prior::Task { .. }) | (Op::HibernateOff, Prior::Hibernate { .. }) => true,
        (Op::HighPerformancePlan, Prior::Plan { guid }) => native::parse_guid(guid).is_some(),
        _ => false,
    }
}

fn raw(data: Data) -> (u32, Vec<u8>) {
    match data {
        Data::Dword(v) => (REG_DWORD, v.to_le_bytes().to_vec()),
        Data::Sz(s) => (REG_SZ, s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()),
    }
}

/// String values may or may not carry their terminating NUL.
fn same(a: &Option<(u32, Vec<u8>)>, b: &Option<(u32, Vec<u8>)>) -> bool {
    fn trimmed(ty: u32, bytes: &[u8]) -> &[u8] {
        let mut b = bytes;
        while (ty == REG_SZ || ty == REG_EXPAND_SZ) && b.ends_with(&[0, 0]) {
            b = &b[..b.len() - 2];
        }
        b
    }
    match (a, b) {
        (None, None) => true,
        (Some((ta, a)), Some((tb, b))) => ta == tb && trimmed(*ta, a) == trimmed(*tb, b),
        _ => false,
    }
}

fn not_found(e: &windows::core::HRESULT) -> bool {
    matches!(e.0 as u32, 0x8007_0002 | 0x8007_0003)
}

fn reg_error(e: impl std::fmt::Display) -> Text {
    let e = e.to_string();
    t!("Registrierung: {e}", "Registry: {e}")
}

fn read_value(key: &Key, path: &str, name: &str) -> Result<Option<(u32, Vec<u8>)>, Text> {
    let key = match key.open(path) {
        Ok(k) => k,
        Err(e) if not_found(&windows::core::HRESULT(e.code().0)) => return Ok(None),
        Err(e) => return Err(reg_error(e)),
    };
    match key.get_value(name) {
        Ok(v) => Ok(Some((u32::from(v.ty()), v.to_vec()))),
        Err(e) if not_found(&windows::core::HRESULT(e.code().0)) => Ok(None),
        Err(e) => Err(reg_error(e)),
    }
}

/// Number of trailing path components that do not exist yet.
fn missing_levels(root: &Key, path: &str) -> u8 {
    let mut parts: Vec<&str> = path.split('\\').collect();
    let mut missing = 0;
    while !parts.is_empty() && root.open(parts.join("\\")).is_err() {
        parts.pop();
        missing += 1;
    }
    missing
}

/// The catalog key and its parents, deepest first.
fn levels(key: &str) -> Vec<String> {
    let parts: Vec<&str> = key.split('\\').collect();
    (1..=parts.len()).rev().map(|n| parts[..n].join("\\")).collect()
}

fn created_key(env: &Env, op: &Op, key: &str) -> String {
    format!("{}|{}", env.scope(op), key.to_lowercase())
}

/// Removes keys created by us, deepest first, as long as they are empty. Keys still in use stay
/// recorded. Only keys of the catalog operation itself are looked at, whatever the file says.
fn remove_created(env: &Env, op: &Op, created: &mut BTreeSet<String>) -> Result<(), Text> {
    let Op::Reg(r) = op else { return Ok(()) };
    let (root, path) = env.locate(r)?;
    let prefix = &path[..path.len() - r.key.len()];
    for level in levels(r.key) {
        let record = created_key(env, op, &level);
        if !created.contains(&record) {
            break;
        }
        let current = format!("{prefix}{level}");
        if root.open(&current).is_err_and(|e| not_found(&windows::core::HRESULT(e.code().0))) {
            created.remove(&record);
            continue;
        }
        let empty = root.open(&current).is_ok_and(|k| {
            k.values().is_ok_and(|mut v| v.next().is_none()) && k.keys().is_ok_and(|mut s| s.next().is_none())
        });
        // SAFETY: valid key handle and NUL terminated path; fails on keys with subkeys.
        if !empty || unsafe { RegDeleteKeyW(HKEY(root.as_raw()), &HSTRING::from(current.as_str())) }.0 != 0 {
            break;
        }
        created.remove(&record);
    }
    Ok(())
}

/// Records the `missing` deepest levels of the key of `op` as created by us.
fn record_created(env: &Env, op: &Op, missing: u8, created: &mut BTreeSet<String>) {
    if let Op::Reg(r) = op {
        let new = levels(r.key).into_iter().take(missing.into());
        created.extend(new.map(|l| created_key(env, op, &l)));
    }
}

fn write_value(root: &Key, path: &str, name: &str, value: &Option<(u32, Vec<u8>)>) -> Result<(), Text> {
    match value {
        Some((ty, bytes)) => root
            .create(path)
            .and_then(|k| k.set_bytes(name, Type::from(*ty), bytes))
            .map_err(reg_error),
        None => {
            if read_value(root, path, name)?.is_none() {
                return Ok(());
            }
            root.options()
                .read()
                .write()
                .open(path)
                .and_then(|k| k.remove_value(name))
                .map_err(reg_error)
        }
    }
}

fn system_error(e: String) -> Text {
    Text::raw(e)
}

/// Current state of one target.
pub fn read(env: &Env, op: &Op) -> Result<Prior, Text> {
    let gone = || t!("Auf diesem System nicht vorhanden", "Not present on this system");
    Ok(match op {
        Op::Reg(r) => {
            let (root, path) = env.locate(r)?;
            Prior::Reg { value: read_value(root, &path, r.name)?, created: missing_levels(root, &path) }
        }
        Op::Service { name, .. } => {
            let (start, delayed) = native::service_start(name).map_err(system_error)?.ok_or_else(gone)?;
            Prior::Service { start, delayed }
        }
        Op::TaskOff { folder, name } => Prior::Task {
            enabled: native::task_enabled(folder, name).map_err(system_error)?.ok_or_else(gone)?,
        },
        Op::HibernateOff => {
            let path = format!(r"{}SYSTEM\CurrentControlSet\Control\Power", env.machine.prefix);
            // Never changed by the user: only the firmware dependent default value exists.
            let value = match read_value(env.machine.key, &path, "HibernateEnabled")? {
                Some(v) => Some(v),
                None => read_value(env.machine.key, &path, "HibernateEnabledDefault")?,
            };
            Prior::Hibernate { on: value.is_none_or(|(_, b)| b.iter().any(|x| *x != 0)) }
        }
        Op::HighPerformancePlan => Prior::Plan { guid: native::active_plan().map_err(system_error)? },
    })
}

pub fn is_on(op: &Op, state: &Prior) -> bool {
    match (op, state) {
        (Op::Reg(r), Prior::Reg { value, .. }) => {
            (value.is_none() && r.absent_is_on) || same(value, &Some(raw(r.on)))
        }
        (Op::Service { on, .. }, Prior::Service { start, .. }) => start == on,
        (Op::TaskOff { .. }, Prior::Task { enabled }) => !enabled,
        (Op::HibernateOff, Prior::Hibernate { on }) => !on,
        (Op::HighPerformancePlan, Prior::Plan { guid }) => *guid == native::high_performance(),
        _ => false,
    }
}

fn target(op: &Op) -> Prior {
    match op {
        Op::Reg(r) => Prior::Reg { value: Some(raw(r.on)), created: 0 },
        Op::Service { on, .. } => Prior::Service { start: *on, delayed: false },
        Op::TaskOff { .. } => Prior::Task { enabled: false },
        Op::HibernateOff => Prior::Hibernate { on: false },
        Op::HighPerformancePlan => Prior::Plan { guid: native::high_performance() },
    }
}

fn windows_default(op: &Op) -> Prior {
    match op {
        Op::Reg(r) => Prior::Reg { value: r.default.map(raw), created: 0 },
        Op::Service { default, .. } => Prior::Service { start: *default, delayed: false },
        Op::TaskOff { .. } => Prior::Task { enabled: true },
        Op::HibernateOff => Prior::Hibernate { on: true },
        Op::HighPerformancePlan => Prior::Plan { guid: native::BALANCED.into() },
    }
}

fn matches(wanted: &Prior, actual: &Prior) -> bool {
    match (wanted, actual) {
        (Prior::Reg { value: a, .. }, Prior::Reg { value: b, .. }) => same(a, b),
        (Prior::Service { start: a, delayed: x }, Prior::Service { start: b, delayed: y }) => {
            a == b && (*a != 2 || x == y)
        }
        _ => wanted == actual,
    }
}

/// Writes `state` and reads it back.
fn write(env: &Env, op: &Op, state: &Prior) -> Result<(), Text> {
    match (op, state) {
        (Op::Reg(r), Prior::Reg { value, .. }) => {
            let (root, path) = env.locate(r)?;
            write_value(root, &path, r.name, value)?;
        }
        (Op::Service { name, .. }, Prior::Service { start, delayed }) => {
            native::set_service_start(name, *start, *delayed).map_err(system_error)?;
        }
        (Op::TaskOff { folder, name }, Prior::Task { enabled }) => {
            native::set_task_enabled(folder, name, *enabled).map_err(system_error)?;
        }
        (Op::HibernateOff, Prior::Hibernate { on }) => {
            native::set_hibernation(*on).map_err(system_error)?;
        }
        (Op::HighPerformancePlan, Prior::Plan { guid }) => {
            native::set_plan(guid).map_err(system_error)?;
        }
        _ => return Err(t!("Unpassender gespeicherter Zustand", "Stored state does not fit")),
    }
    if !matches(state, &read(env, op)?) {
        return Err(t!("Die Änderung wurde von Windows nicht übernommen", "Windows did not keep the change"));
    }
    Ok(())
}

pub fn apply(env: &Env, tweak: &Tweak) -> Result<(), Text> {
    // Read everything and load every state file before touching anything.
    let mut current = Vec::with_capacity(tweak.ops.len());
    let mut files: BTreeMap<PathBuf, StateFile> = BTreeMap::new();
    let mut before: BTreeMap<PathBuf, StateFile> = BTreeMap::new();
    for (i, op) in tweak.ops.iter().enumerate() {
        let now = read(env, op)?;
        if !valid(op, &now) {
            return Err(t!(
                "Der vorhandene Wert ist ungewöhnlich und ließe sich nicht wiederherstellen",
                "The existing value is unusual and could not be restored"
            ));
        }
        let path = env.state_path(op).to_path_buf();
        if !files.contains_key(&path) {
            let file = load(&path)?;
            before.insert(path.clone(), file.clone());
            files.insert(path.clone(), file);
        }
        let file = files.get_mut(&path).expect("inserted above");
        let records = file.entries.entry(entry_key(env, op, tweak)).or_default();
        let already = matches(&target(op), &now);
        // Keep an earlier original when the target already has our value.
        if !(already && records.get(&i).is_some_and(|r| valid(op, r))) {
            records.insert(i, now.clone());
        }
        if let Prior::Reg { created, .. } = &now
            && !is_on(op, &now)
        {
            record_created(env, op, *created, &mut file.created);
        }
        current.push(now);
    }
    for (path, file) in &files {
        env.save(path, file)?;
    }
    for (i, op) in tweak.ops.iter().enumerate() {
        if is_on(op, &current[i]) {
            continue;
        }
        if let Err(e) = write(env, op, &target(op)) {
            return Err(roll_back(env, &tweak.ops[..=i], &current, &mut files, &before, e));
        }
    }
    Ok(())
}

/// Puts back what a failed run changed, including the failed operation. The stored state returns
/// to what it was before the run only when that worked completely.
fn roll_back(
    env: &Env,
    ops: &[Op],
    current: &[Prior],
    files: &mut BTreeMap<PathBuf, StateFile>,
    before: &BTreeMap<PathBuf, StateFile>,
    cause: Text,
) -> Text {
    let mut problems = Vec::new();
    for (op, prior) in ops.iter().zip(current).rev() {
        problems.extend(write(env, op, prior).err());
    }
    for op in ops.iter().rev() {
        if let Some(file) = files.get_mut(env.state_path(op)) {
            problems.extend(remove_created(env, op, &mut file.created).err());
        }
    }
    if problems.is_empty() {
        problems.extend(before.iter().filter_map(|(path, file)| env.save(path, file).err()));
    }
    rolled_back(cause, &problems)
}

fn rolled_back(cause: Text, problems: &[Text]) -> Text {
    if problems.is_empty() {
        return cause;
    }
    let de = problems.iter().map(|p| p.de.as_str()).collect::<Vec<_>>().join("; ");
    let en = problems.iter().map(|p| p.en.as_str()).collect::<Vec<_>>().join("; ");
    Text::new(
        format!("{}. Zurücksetzen unvollständig, bitte „Zurücknehmen“ ausführen: {de}", cause.de),
        format!("{}. Rollback incomplete, please run \"Revert\": {en}", cause.en),
    )
}

pub fn revert(env: &Env, tweak: &Tweak) -> Result<(), Text> {
    let mut plan = Vec::with_capacity(tweak.ops.len());
    for (i, op) in tweak.ops.iter().enumerate() {
        let file = load(env.state_path(op))?;
        let stored = file.entries.get(&entry_key(env, op, tweak)).and_then(|r| r.get(&i));
        let wanted = match stored {
            Some(p) if valid(op, p) => p.clone(),
            Some(_) => {
                return Err(t!(
                    "Gespeicherter Zustand ist ungültig, es wird nichts geändert",
                    "Stored state is invalid, nothing is changed"
                ));
            }
            None => windows_default(op),
        };
        plan.push(wanted);
    }
    for (i, op) in tweak.ops.iter().enumerate().rev() {
        write(env, op, &plan[i])?;
    }
    let mut files: BTreeMap<&Path, (StateFile, bool)> = BTreeMap::new();
    // Reverse order so that keys created for the first value are removed last.
    for (i, op) in tweak.ops.iter().enumerate().rev() {
        let path = env.state_path(op);
        if !files.contains_key(path) {
            files.insert(path, (load(path)?, false));
        }
        let (file, changed) = files.get_mut(path).expect("inserted above");
        let known = file.created.clone();
        // States stored before keys were tracked centrally only carry the count.
        if let Prior::Reg { created, .. } = &plan[i] {
            record_created(env, op, *created, &mut file.created);
        }
        remove_created(env, op, &mut file.created)?;
        *changed |= known != file.created;
        *changed |= file.entries.remove(&entry_key(env, op, tweak)).is_some();
    }
    for (path, (file, changed)) in &files {
        if *changed {
            env.save(path, file)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::optimize::catalog::{Group, Needs, Requires, Risk};

    struct Sandbox {
        key: String,
        dir: PathBuf,
        env: Env,
    }

    impl Sandbox {
        fn new(name: &str) -> Sandbox {
            let key = format!(r"Software\OmniTuneTest-{}\{name}", std::process::id());
            let dir = std::env::temp_dir().join(format!("omnitune-test-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            CURRENT_USER.create(&key).unwrap();
            let env = Env {
                machine: Root { key: CURRENT_USER, prefix: format!(r"{key}\HKLM\") },
                user: Some(Root { key: CURRENT_USER, prefix: format!(r"{key}\HKCU\") }),
                sid: "S-test".into(),
                machine_state: dir.join("machine.json"),
                user_state: dir.join("user.json"),
                elevated: false,
                harden: false,
            };
            Sandbox { key, dir, env }
        }
        fn path(&self, sub: &str) -> String {
            format!(r"{}\HKCU\{sub}", self.key)
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = CURRENT_USER.remove_tree(&self.key);
            let parent = format!(r"Software\OmniTuneTest-{}", std::process::id());
            // Succeeds only for the last sandbox.
            // SAFETY: predefined handle and NUL terminated path.
            let _ = unsafe { RegDeleteKeyW(HKEY(CURRENT_USER.as_raw()), &HSTRING::from(parent.as_str())) };
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn reg(key: &'static str, name: &'static str, on: Data, default: Option<Data>) -> Op {
        Op::Reg(Reg { hive: Hive::User, key, name, on, default, absent_is_on: false })
    }

    fn sample(ops: Vec<Op>) -> Tweak {
        Tweak {
            id: "test.sample",
            group: Group::Comfort,
            title: Text::raw("t"),
            explain: Text::raw("e"),
            side_effects: Text::raw("s"),
            risk: Risk::Low,
            needs: Needs::Nothing,
            recommended: false,
            min_build: 0,
            max_build: u32::MAX,
            requires: Requires::Nothing,
            ops,
        }
    }

    #[test]
    fn round_trip_restores_type_bytes_absence_and_keys() {
        let s = Sandbox::new("roundtrip");
        CURRENT_USER.create(s.path("A")).unwrap().set_string("x", "old").unwrap();
        let tweak = sample(vec![
            reg("A", "x", Data::Dword(1), None),
            reg("A", "y", Data::Sz("0"), Some(Data::Sz("1"))),
            reg(r"B\C\D", "", Data::Sz(""), None),
        ]);
        apply(&s.env, &tweak).unwrap();
        assert!(tweak.ops.iter().all(|o| is_on(o, &read(&s.env, o).unwrap())));
        assert!(s.env.has_state(&tweak));
        // Applying twice must not replace the originals with our own values.
        apply(&s.env, &tweak).unwrap();
        revert(&s.env, &tweak).unwrap();
        let a = CURRENT_USER.open(s.path("A")).unwrap();
        assert_eq!(a.get_string("x").unwrap(), "old");
        assert_eq!(u32::from(a.get_type("x").unwrap()), REG_SZ);
        assert!(a.get_value("y").is_err());
        assert!(CURRENT_USER.open(s.path("B")).is_err(), "created keys are removed");
        assert!(!s.env.has_state(&tweak));
    }

    #[test]
    fn a_key_shared_by_two_tweaks_goes_with_the_last_one() {
        let one = sample(vec![reg(r"P\Edge", "a", Data::Dword(0), None)]);
        let mut two = sample(vec![reg(r"P\Edge", "b", Data::Dword(0), None)]);
        two.id = "test.second";
        for (name, first, last) in [("shared1", &one, &two), ("shared2", &two, &one)] {
            let s = Sandbox::new(name);
            CURRENT_USER.create(s.path("P")).unwrap();
            apply(&s.env, &one).unwrap();
            apply(&s.env, &two).unwrap();
            revert(&s.env, first).unwrap();
            assert!(CURRENT_USER.open(s.path(r"P\Edge")).is_ok());
            revert(&s.env, last).unwrap();
            assert!(CURRENT_USER.open(s.path(r"P\Edge")).is_err(), "{name}: empty key left behind");
            assert!(CURRENT_USER.open(s.path("P")).is_ok(), "existing key stays");
            assert!(load(&s.env.user_state).unwrap().created.is_empty());
        }
    }

    #[test]
    fn state_files_without_created_keys_still_load_and_clean_up() {
        let s = Sandbox::new("oldstate");
        CURRENT_USER.create(s.path(r"N\K")).unwrap().set_u32("x", 0).unwrap();
        let old = r#"{"version":1,"entries":{"S-test|test.sample":{"0":{"Reg":{"value":null,"created":2}}}}}"#;
        std::fs::write(&s.env.user_state, old).unwrap();
        revert(&s.env, &sample(vec![reg(r"N\K", "x", Data::Dword(0), None)])).unwrap();
        assert!(CURRENT_USER.open(s.path(r"N\K")).is_err());
    }

    #[test]
    fn failed_apply_rolls_back_and_forgets_its_state() {
        let s = Sandbox::new("rollback");
        // Permanent keys cannot be created below a volatile one: reading works, writing fails.
        CURRENT_USER.options().read().write().create().volatile().open(s.path("V")).unwrap();
        let tweak = sample(vec![
            reg(r"New\Key", "x", Data::Dword(1), None),
            reg(r"V\Sub", "y", Data::Dword(1), None),
        ]);
        assert!(apply(&s.env, &tweak).is_err());
        assert!(CURRENT_USER.open(s.path(r"New\Key")).is_err());
        assert!(!s.env.has_state(&tweak));
        assert!(load(&s.env.user_state).unwrap().created.is_empty());

        let text = rolled_back(Text::raw("cause"), &[Text::raw("why")]);
        assert!(text.de.contains("cause") && text.de.contains("why"));
        assert_eq!(rolled_back(Text::raw("cause"), &[]), Text::raw("cause"));
    }

    #[test]
    fn without_state_the_default_is_restored() {
        let s = Sandbox::new("default");
        CURRENT_USER.create(s.path("A")).unwrap().set_u32("x", 0).unwrap();
        let tweak = sample(vec![reg("A", "x", Data::Dword(0), Some(Data::Dword(1)))]);
        revert(&s.env, &tweak).unwrap();
        assert_eq!(CURRENT_USER.open(s.path("A")).unwrap().get_u32("x").unwrap(), 1);
    }

    #[test]
    fn partial_tweak_keeps_the_value_that_was_already_set() {
        let s = Sandbox::new("partial");
        CURRENT_USER.create(s.path("A")).unwrap().set_u32("x", 0).unwrap();
        let tweak = sample(vec![
            reg("A", "x", Data::Dword(0), Some(Data::Dword(1))),
            reg("A", "y", Data::Dword(0), Some(Data::Dword(1))),
        ]);
        apply(&s.env, &tweak).unwrap();
        revert(&s.env, &tweak).unwrap();
        let a = CURRENT_USER.open(s.path("A")).unwrap();
        assert_eq!(a.get_u32("x").unwrap(), 0);
        assert!(a.get_value("y").is_err());
    }

    #[test]
    fn damaged_or_hostile_state_changes_nothing() {
        let s = Sandbox::new("damaged");
        CURRENT_USER.create(s.path("A")).unwrap().set_u32("x", 5).unwrap();
        let tweak = sample(vec![reg("A", "x", Data::Dword(0), None)]);
        std::fs::write(&s.env.user_state, b"{ not json").unwrap();
        assert!(apply(&s.env, &tweak).is_err());
        assert!(revert(&s.env, &tweak).is_err());
        assert_eq!(std::fs::read(&s.env.user_state).unwrap(), b"{ not json");

        let path: Vec<u8> = r"C:\x.dll".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut state = StateFile { version: 1, ..Default::default() };
        state.entries.entry("S-test|test.sample".into()).or_default().insert(
            0,
            Prior::Reg { value: Some((REG_SZ, path)), created: 0 },
        );
        crate::store::write_json(&s.env.user_state, &state).unwrap();
        assert!(revert(&s.env, &tweak).is_err());
        assert_eq!(CURRENT_USER.open(s.path("A")).unwrap().get_u32("x").unwrap(), 5);
    }

    #[test]
    fn missing_user_refuses_hkcu() {
        let mut s = Sandbox::new("nouser");
        s.env.user = None;
        assert!(apply(&s.env, &sample(vec![reg("A", "x", Data::Dword(0), None)])).is_err());
    }
}
