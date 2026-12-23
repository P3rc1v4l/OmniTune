//! Files, folders and registry keys an uninstalled program left behind. Only items judged safe can
//! be removed: folders and shortcuts go to the recycle bin, registry keys are exported first.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use omni_core::util::format_bytes;
use omni_core::{Action, Ctx, Item, Lang, Report, Severity, Status, Text, t};
use serde::{Deserialize, Serialize};
use windows::Win32::System::SystemServices::{IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK};
use windows::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING,
    SHFILEOPSTRUCTW, SHFileOperationW,
};
use windows::core::PCWSTR;
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

use super::common::{self, lower, under};
use crate::paths;

const MAX_BYTES: u64 = 2 << 30;

/// Folder and key names that are shared roots or too generic to ever be offered for deletion.
const GENERIC: &[&str] = &[
    "common files",
    "microsoft",
    "microsoft shared",
    "windows",
    "windows nt",
    "windowsapps",
    "windows defender",
    "intel",
    "nvidia",
    "nvidia corporation",
    "amd",
    "ati",
    "google",
    "mozilla",
    "apple",
    "adobe",
    "oracle",
    "java",
    "realtek",
    "dell",
    "hp",
    "lenovo",
    "asus",
    "msi",
    "logitech",
    "steam",
    "epic games",
    "valve",
    "ubisoft",
    "electronic arts",
    "microsoft office",
    "temp",
    "tmp",
    "cache",
    "programs",
    "packages",
    "data",
    "config",
    "settings",
    "setup",
    "install",
    "installer",
    "update",
    "updates",
    "drivers",
    "system32",
    "syswow64",
    "users",
    "default",
    "public",
    "app",
    "apps",
    "bin",
    "lib",
    "software",
    "classes",
    "policies",
    "wow6432node",
    "clients",
    "registeredapplications",
    "uninstall",
    "run",
    "microsoft games",
    "modifiableqwindowsapps",
    "internet explorer",
    "windows mail",
    "windows media player",
    "windows photo viewer",
    "windows security",
    "dotnet",
    "reference assemblies",
    "msbuild",
];
const SYSTEM_VENDORS: &[&str] =
    &["microsoft", "microsoft corporation", "windows", "microsoft windows"];

/// What is remembered about an app before it is uninstalled.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Target {
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub location: String,
    pub winget: Option<String>,
    /// Per user entry: its values were under the user's control.
    pub user: bool,
}

#[derive(Clone)]
pub(crate) struct RegRoot {
    pub root: &'static Key,
    pub native: &'static str,
    /// The `Software` key below which `Publisher\Name` is looked up.
    pub base: String,
}

/// Everything the search looks at; tests point it at temporary places.
pub(crate) struct Places {
    pub roots: Vec<PathBuf>,
    pub menus: Vec<PathBuf>,
    pub registry: Vec<RegRoot>,
    pub profile: PathBuf,
    /// Settings and documents of apps live here ...
    pub user_data: Vec<PathBuf>,
    /// ... except for programs installed per user.
    pub user_programs: PathBuf,
}

impl Places {
    pub(crate) fn system() -> Self {
        let local = paths::local_app_data();
        let reg = |root, native, base: &str| RegRoot { root, native, base: base.into() };
        Self {
            roots: vec![
                paths::program_files(),
                paths::program_files_x86(),
                paths::program_data(),
                local.clone(),
                paths::roaming_app_data(),
                local.join("Programs"),
            ],
            menus: vec![paths::common_start_menu(), paths::start_menu()],
            registry: vec![
                reg(CURRENT_USER, "HKCU", "Software"),
                reg(LOCAL_MACHINE, "HKLM", "SOFTWARE"),
                reg(LOCAL_MACHINE, "HKLM", r"SOFTWARE\WOW6432Node"),
            ],
            profile: paths::profile(),
            user_data: vec![
                local.clone(),
                paths::roaming_app_data(),
                paths::profile().join(r"AppData\LocalLow"),
            ],
            user_programs: local.join("Programs"),
        }
    }

    fn is_user_data(&self, p: &Path) -> bool {
        self.user_data.iter().any(|d| under(p, d, false)) && !under(p, &self.user_programs, true)
    }
}

/// What the installed programs and services occupy.
#[derive(Default)]
pub(crate) struct Others {
    pub names: Vec<String>,
    pub locations: Vec<PathBuf>,
    /// Folders of files other apps, services and autostart entries refer to.
    pub used: Vec<PathBuf>,
    pub services: Vec<String>,
}

/// Folders of `files`, once each.
pub(crate) fn parents(files: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    files
        .into_iter()
        .filter_map(|f| f.parent().map(Path::to_path_buf))
        .filter(|d| seen.insert(lower(d)))
        .collect()
}

pub(crate) fn service_paths() -> Vec<String> {
    let Ok(root) = LOCAL_MACHINE.open(r"SYSTEM\CurrentControlSet\Services") else {
        return Vec::new();
    };
    let Ok(names) = root.keys() else { return Vec::new() };
    names
        .filter_map(|n| root.open(n).ok()?.get_string("ImagePath").ok())
        .map(|p| common::expand_env(&p).to_lowercase())
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum What {
    Folder(PathBuf),
    Shortcut(PathBuf),
    Registry { index: usize, sub: String },
}

#[derive(Clone, Debug)]
pub(crate) struct Leftover {
    pub id: String,
    pub what: What,
    pub size: Option<u64>,
    /// `None` = safe to remove.
    pub risk: Option<Risk>,
    /// Removable, but only when ticked by hand.
    pub caution: Option<Caution>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Caution {
    UserData,
    OtherName,
}

impl Caution {
    fn text(self) -> Text {
        match self {
            Self::UserData => t!(
                "Benutzerdaten und Einstellungen des Programms; kommt in den Papierkorb",
                "user data and settings of the program; goes to the recycle bin"
            ),
            Self::OtherName => t!(
                "Ordner heißt anders als das Programm; kommt in den Papierkorb",
                "folder is not named like the program; goes to the recycle bin"
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Risk {
    Protected,
    Link,
    Generic,
    Shared,
    Inside,
    Service,
    TooLarge,
    Vendor,
    Outside,
}

impl Risk {
    fn text(self) -> Text {
        match self {
            Self::Protected => t!("Windows- oder Benutzerordner", "Windows or user folder"),
            Self::Link => {
                t!("ist eine Verknüpfung oder führt woanders hin", "is a link or leads elsewhere")
            }
            Self::Generic => t!("Name ist zu allgemein", "name is too generic"),
            Self::Shared => {
                t!("wird von einem installierten Programm benutzt", "used by an installed program")
            }
            Self::Inside => {
                t!("liegt in einem installierten Programm", "inside an installed program")
            }
            Self::Service => t!("wird von einem Dienst benutzt", "used by a service"),
            Self::TooLarge => t!(
                "größer als 2 GB, bitte selbst prüfen",
                "larger than 2 GB, please check yourself"
            ),
            Self::Vendor => t!("gehört zu Microsoft", "belongs to Microsoft"),
            Self::Outside => t!("außerhalb des Benutzerprofils", "outside the user profile"),
        }
    }
}

/// Static hard block, independent of any app.
pub(crate) fn protected_folder(p: &Path) -> bool {
    let text = lower(p);
    if p.parent().is_none() || text.len() <= 3 || text.starts_with(r"\\") {
        return true;
    }
    let (pf, pf86, data) =
        (paths::program_files(), paths::program_files_x86(), paths::program_data());
    let (local, roaming, profile) =
        (paths::local_app_data(), paths::roaming_app_data(), paths::profile());
    let drive = PathBuf::from(format!(
        r"{}\",
        paths::windows_dir().to_string_lossy().get(..2).unwrap_or("C:")
    ));
    if under(p, &paths::windows_dir(), false) {
        return true;
    }
    let mut exact = vec![
        pf.clone(),
        pf86.clone(),
        data.clone(),
        profile.clone(),
        local.clone(),
        roaming.clone(),
        drive.join("Users"),
        local.join("Programs"),
        profile.join("AppData"),
        profile.join(r"AppData\LocalLow"),
        paths::desktop(),
        paths::public_desktop(),
        paths::start_menu(),
        paths::common_start_menu(),
        paths::user_startup(),
        paths::common_startup(),
    ];
    // The user's own files; these folders may have been moved to any place.
    let personal = [
        paths::desktop(),
        paths::documents(),
        paths::downloads(),
        paths::music(),
        paths::pictures(),
        paths::videos(),
    ];
    if personal.iter().any(|k| under(p, k, false) || under(k, p, false)) {
        return true;
    }
    exact.extend(paths::public_desktop().parent().map(Path::to_path_buf));
    // Direct children of the profile are the user's own folders, never app leftovers.
    if exact.iter().any(|e| lower(e) == text)
        || p.parent().is_some_and(|d| lower(d) == lower(&profile))
    {
        return true;
    }
    let mut areas = vec![
        pf.join("WindowsApps"),
        pf.join("Common Files"),
        pf.join("Windows NT"),
        pf.join("Windows Defender"),
        pf.join("Microsoft"),
        pf.join("Microsoft Office"),
        pf86.join("Common Files"),
        pf86.join("Microsoft"),
        pf86.join("Windows NT"),
        pf86.join("Windows Defender"),
        data.join("Microsoft"),
        data.join("Packages"),
        local.join("Microsoft"),
        local.join("Packages"),
        roaming.join("Microsoft"),
        drive.join("System Volume Information"),
        drive.join("$Recycle.Bin"),
        drive.join("Recovery"),
        drive.join("Boot"),
        // This tool itself.
        paths::install_dir(),
        paths::machine_data(),
        paths::user_data(),
    ];
    areas.extend(std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)));
    areas.iter().any(|a| under(p, a, false))
}

/// Sums file sizes without following links; stops once the cap is exceeded.
pub(crate) fn folder_size(path: &Path, cap: u64) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let child = entry.path();
            if common::is_reparse(&child) {
                continue;
            }
            match entry.metadata() {
                Ok(m) if m.is_dir() => stack.push(child),
                Ok(m) => total += m.len(),
                Err(_) => {}
            }
            if total > cap {
                return total;
            }
        }
    }
    total
}

/// Short names, links and redirections make the real location differ from the written one.
fn redirected(p: &Path) -> bool {
    common::reparse_in_chain(p)
        || fs::canonicalize(p).map_or(true, |c| {
            lower(Path::new(c.to_string_lossy().trim_start_matches(r"\\?\"))) != lower(p)
        })
}

fn folder_risk(
    p: &Path,
    target: &Target,
    others: &Others,
    places: &Places,
) -> (Option<Risk>, Option<u64>) {
    let name = target.name.to_lowercase();
    let leaf = p.file_name().map(|l| l.to_string_lossy().to_lowercase()).unwrap_or_default();
    let risk = if protected_folder(p) {
        Some(Risk::Protected)
    } else if redirected(p) {
        Some(Risk::Link)
    } else if target.user && !under(p, &places.profile, true) {
        Some(Risk::Outside)
    } else if GENERIC.contains(&leaf.as_str())
        || leaf.chars().count() < 3
        || GENERIC.contains(&name.as_str())
        || name.chars().count() < 3
        // A folder directly on a drive is only acceptable when it carries exactly the app's name.
        || (p.parent().is_some_and(|d| d.parent().is_none()) && leaf != name)
    {
        Some(Risk::Generic)
    } else if others.names.iter().any(|n| n.to_lowercase() == name)
        || others.locations.iter().chain(&others.used).any(|l| under(l, p, false))
        // A folder everybody uses (Program Files, System32) says nothing about what is in it.
        || others.used.iter().any(|l| under(p, l, true) && !protected_folder(l))
    {
        Some(Risk::Shared)
    } else if others.locations.iter().any(|l| under(p, l, true)) {
        Some(Risk::Inside)
    } else {
        let needle = format!(r"{}\", lower(p));
        others.services.iter().any(|s| s.contains(&needle)).then_some(Risk::Service)
    };
    if risk.is_some() {
        return (risk, None);
    }
    let size = folder_size(p, MAX_BYTES);
    ((size > MAX_BYTES).then_some(Risk::TooLarge), Some(size))
}

/// Only `Software\<Publisher>\<App>` (or deeper), never below Microsoft, Windows or generic roots.
pub(crate) fn protected_registry(sub: &str) -> bool {
    let parts: Vec<String> = sub.split('\\').map(str::to_lowercase).collect();
    if parts.len() < 2 || parts.iter().any(|p| p.is_empty() || p == "." || p == "..") {
        return true;
    }
    SYSTEM_VENDORS.contains(&parts[0].as_str())
        || [
            "classes",
            "policies",
            "clients",
            "registeredapplications",
            "windows",
            "microsoft",
            "wow6432node",
        ]
        .contains(&parts[0].as_str())
        || GENERIC.contains(&parts[1].as_str())
}

/// A file or folder name derived from registry text; `None` when it cannot be one.
fn safe_name(s: &str) -> Option<String> {
    let clean: String = s
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .collect();
    let clean = clean.trim().trim_end_matches(['.', ' ']).to_string();
    (!clean.is_empty()).then_some(clean)
}

fn shortcuts(menu: &Path, name: &str) -> Vec<PathBuf> {
    let wanted = name.to_lowercase();
    let lnk = |dir: &Path| -> Vec<PathBuf> {
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")))
            .collect()
    };
    let mut found: Vec<PathBuf> = lnk(menu)
        .into_iter()
        .filter(|p| {
            let stem =
                p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
            stem == wanted || stem.starts_with(&format!("{wanted} "))
        })
        .collect();
    let folder = menu.join(name);
    if folder.is_dir() && !common::is_reparse(&folder) {
        found.extend(lnk(&folder));
    }
    found
}

pub(crate) fn find(target: &Target, places: &Places, others: &Others, ctx: &Ctx) -> Vec<Leftover> {
    let mut list: Vec<Leftover> = Vec::new();
    let Some(name) = safe_name(&target.name) else { return list };
    let publisher = safe_name(&target.publisher);
    let system_vendor = SYSTEM_VENDORS.contains(&target.publisher.to_lowercase().as_str());

    let mut folders: Vec<PathBuf> = common::normalize(&target.location).into_iter().collect();
    for root in &places.roots {
        folders.push(root.join(&name));
        folders.extend(publisher.as_ref().map(|p| root.join(p).join(&name)));
    }
    for (i, p) in folders.iter().enumerate() {
        if ctx.cancelled() {
            return list;
        }
        ctx.progress(
            i as f32 / folders.len() as f32,
            t!("Ordner werden gesucht", "Searching folders"),
        );
        if !p.is_dir()
            || list.iter().any(|l| matches!(&l.what, What::Folder(f) if lower(f) == lower(p)))
        {
            continue;
        }
        let (mut risk, size) = folder_risk(p, target, others, places);
        if system_vendor {
            risk = risk.or(Some(Risk::Vendor));
        }
        let named = p.file_name().is_some_and(|l| l.to_string_lossy().to_lowercase() == name.to_lowercase());
        let caution = if places.is_user_data(p) {
            Some(Caution::UserData)
        } else {
            (!named).then_some(Caution::OtherName)
        };
        list.push(Leftover {
            id: common::item_id("folder", &p.to_string_lossy()),
            what: What::Folder(p.clone()),
            size,
            risk,
            caution,
        });
    }

    // Registry: Software\Publisher\Name only; the vendor key itself is never offered.
    if let Some(publisher) = &publisher
        && !target.publisher.contains('\\')
        && !target.name.contains('\\')
    {
        let sub = format!(r"{}\{}", target.publisher, target.name);
        for (index, reg) in places.registry.iter().enumerate() {
            // Values of a per user entry must not steer deletions in the machine hive.
            if (target.user && reg.native != "HKCU")
                || reg.root.open(format!(r"{}\{sub}", reg.base)).is_err()
            {
                continue;
            }
            let risk = if protected_registry(&sub) {
                Some(if system_vendor { Risk::Vendor } else { Risk::Generic })
            } else if others.names.iter().any(|n| n.eq_ignore_ascii_case(&target.name)) {
                Some(Risk::Shared)
            } else {
                None
            };
            list.push(Leftover {
                id: common::item_id(
                    "reg",
                    &format!(r"{}\{}\{publisher}\{name}", reg.native, reg.base),
                ),
                what: What::Registry { index, sub: sub.clone() },
                size: None,
                risk,
                caution: None,
            });
        }
    }

    // Start menu shortcuts of this app whose target no longer exists.
    for menu in &places.menus {
        for p in shortcuts(menu, &name) {
            // Unknown target (packaged or advertised shortcut) is no proof of a dead link.
            let Some((goal, _)) = common::shortcut_target(&p) else { continue };
            let Some(goal) = common::normalize(&goal) else { continue };
            let drive_present = goal.ancestors().last().is_some_and(Path::exists);
            if goal.exists() || !drive_present || goal.to_string_lossy().starts_with(r"\\") {
                continue;
            }
            list.push(Leftover {
                id: common::item_id("link", &p.to_string_lossy()),
                what: What::Shortcut(p),
                size: None,
                risk: None,
                caution: None,
            });
        }
    }
    list
}

pub(crate) fn item(l: &Leftover, places: &Places) -> Item {
    let (group, title) = match &l.what {
        What::Folder(p) => (t!("Ordner", "Folders"), p.display().to_string()),
        What::Shortcut(p) => (t!("Verknüpfungen", "Shortcuts"), p.display().to_string()),
        What::Registry { index, sub } => {
            let title =
                places.registry.get(*index).map(|r| format!(r"{}\{}\{sub}", r.native, r.base));
            (t!("Registrierung", "Registry"), title.unwrap_or_else(|| sub.clone()))
        }
    };
    let safe = l.risk.is_none();
    let subtitle = match (l.risk, l.caution) {
        (Some(r), _) => r.text(),
        (None, Some(c)) => c.text(),
        _ if matches!(l.what, What::Registry { .. }) => {
            t!("wird vor dem Löschen gesichert", "backed up before deletion")
        }
        _ => t!("kommt in den Papierkorb", "goes to the recycle bin"),
    };
    let mut details = vec![(t!("Ort", "Location"), Text::raw(title.clone()))];
    if let Some(size) = l.size {
        details.push((
            t!("Größe", "Size"),
            Text::new(format_bytes(size, Lang::De), format_bytes(size, Lang::En)),
        ));
    }
    Item {
        id: l.id.clone(),
        group,
        title: Text::raw(title),
        subtitle,
        details,
        tag: Some(match (l.risk, l.caution) {
            (Some(_), _) => (Severity::Warn, t!("nur Anzeige", "information only")),
            (None, Some(Caution::UserData)) => (Severity::Warn, t!("Benutzerdaten", "user data")),
            (None, Some(Caution::OtherName)) => (Severity::Neutral, t!("bitte prüfen", "please check")),
            (None, None) => (Severity::Good, t!("sicher", "safe")),
        }),
        size: l.size,
        selectable: safe,
        preselect: safe && l.caution.is_none(),
        actions: if safe { vec![Action::Remove] } else { Vec::new() },
        ..Item::default()
    }
}

pub(crate) fn recycle(path: &Path) -> io::Result<()> {
    let mut from = common::wide(path);
    from.push(0); // the list is terminated by two NULs
    let flags =
        FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING;
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: flags.0 as u16,
        ..Default::default()
    };
    // SAFETY: the struct and the double NUL terminated path live during the call.
    let code = unsafe { SHFileOperationW(&mut op) };
    // SAFETY: the struct is packed on 32 bit targets; reading by value is fine either way.
    let aborted = op.fAnyOperationsAborted.as_bool();
    if code == 0 && !aborted && !path.exists() {
        Ok(())
    } else {
        Err(common::fail(t!(
            "Der Papierkorb hat das nicht angenommen (Fehler {code})",
            "The recycle bin refused (error {code})"
        )))
    }
}

/// Symbolic links and junctions inside `dir`. Any other kind of reparse point (cloud files, data
/// managed by a driver) is refused before anything is touched.
fn links_in(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut links = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in fs::read_dir(d)? {
            let path = entry?.path();
            if common::is_reparse(&path) {
                if !common::reparse_tag(&path)
                    .is_some_and(|t| [IO_REPARSE_TAG_SYMLINK, IO_REPARSE_TAG_MOUNT_POINT].contains(&t))
                {
                    let shown = path.display();
                    return Err(common::fail(t!(
                        "Enthält besondere Dateien (z. B. Cloud-Speicher), bitte selbst prüfen: {shown}",
                        "Contains special files (such as cloud storage), please check yourself: {shown}"
                    )));
                }
                links.push(path);
            } else if path.is_dir() {
                stack.push(path);
            }
        }
    }
    Ok(links)
}

/// Discards `dir` without its links, so nothing behind them can be touched. The links wait next to
/// the folder meanwhile and return if it stays.
fn discard_folder(dir: &Path, discard: &dyn Fn(&Path) -> io::Result<()>) -> io::Result<()> {
    let links = links_in(dir)?;
    if links.is_empty() {
        return discard(dir);
    }
    let aside = dir.with_file_name(format!("omnitune-links-{}", common::stamp()));
    fs::create_dir(&aside)?;
    let mut moved: Vec<(PathBuf, &PathBuf)> = Vec::new();
    let mut result = Ok(());
    for (n, link) in links.iter().enumerate() {
        let to = aside.join(n.to_string());
        result = fs::rename(link, &to);
        if result.is_err() {
            break;
        }
        moved.push((to, link));
    }
    let result = result.and_then(|()| discard(dir));
    for (from, to) in &moved {
        if result.is_ok() {
            // Both only remove the link itself.
            let _ = fs::remove_dir(from).or_else(|_| fs::remove_file(from));
        } else {
            let _ = fs::rename(from, to);
        }
    }
    // Fails when a link could not go back; it is kept there then.
    if fs::remove_dir(&aside).is_err() && result.is_err() {
        let aside = aside.display();
        return Err(common::fail(t!(
            "Nicht gelöscht; Verknüpfungen liegen jetzt in {aside}",
            "Not deleted; links are now in {aside}"
        )));
    }
    result
}

/// How a folder or file leaves the disk and where registry backups go.
pub(crate) struct Remover<'a> {
    pub discard: &'a dyn Fn(&Path) -> io::Result<()>,
    pub backups: &'a dyn Fn() -> io::Result<PathBuf>,
}

fn remove_one(l: &Leftover, places: &Places, remover: &Remover) -> io::Result<Text> {
    let refused = || common::fail(t!("Geschützter Ort", "Protected location"));
    match &l.what {
        What::Folder(p) => {
            if protected_folder(p) || redirected(p) {
                return Err(refused());
            }
            discard_folder(p, remover.discard)?;
            Ok(t!("in den Papierkorb verschoben", "moved to the recycle bin"))
        }
        What::Shortcut(p) => {
            let in_menu = places.menus.iter().any(|m| under(p, m, true));
            if !in_menu
                || common::reparse_in_chain(p)
                || !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
            {
                return Err(refused());
            }
            (remover.discard)(p)?;
            Ok(t!("in den Papierkorb verschoben", "moved to the recycle bin"))
        }
        What::Registry { index, sub } => {
            let reg = places.registry.get(*index).ok_or_else(refused)?;
            if protected_registry(sub) {
                return Err(refused());
            }
            let full = format!(r"{}\{sub}", reg.base);
            // No backup, no deletion.
            let file =
                common::export_reg(&format!(r"{}\{full}", reg.native), &(remover.backups)()?)?;
            reg.root.remove_tree(&full).map_err(|e| io::Error::other(e.message()))?;
            let file = file.display();
            Ok(t!("entfernt, Sicherung: {file}", "removed, backup: {file}"))
        }
    }
}

/// Removes those of `found` that are safe and listed in `ids`.
pub(crate) fn remove(
    ctx: &Ctx,
    found: &[Leftover],
    ids: &[String],
    places: &Places,
    remover: &Remover,
) -> Report {
    let mut report = Report::default();
    for (n, id) in ids.iter().enumerate() {
        ctx.progress(
            n as f32 / ids.len() as f32,
            t!("Reste werden entfernt", "Removing leftovers"),
        );
        let Some(l) = found.iter().find(|l| l.id == *id) else {
            report.push(
                Text::raw(id.clone()),
                Status::Skipped,
                t!("nicht (mehr) vorhanden", "not found (any more)"),
            );
            continue;
        };
        let title = item(l, places).title;
        if ctx.cancelled() {
            report.push(title, Status::Cancelled, t!("abgebrochen", "cancelled"));
        } else if let Some(risk) = l.risk {
            report.push(title, Status::Skipped, risk.text());
        } else if ctx.dry_run {
            report.push(title, Status::Planned, t!("würde entfernt", "would be removed"));
        } else {
            match remove_one(l, places, remover) {
                Ok(message) => {
                    report.push(title, Status::Done, message);
                    if let Some(o) = report.outcomes.last_mut() {
                        o.bytes_freed = l.size.unwrap_or(0);
                    }
                }
                Err(e) => report.push(title, Status::Failed, common::text_of(&e)),
            }
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::programs::common::testutil::Sandbox;

    fn places(s: &Sandbox) -> Places {
        Places {
            roots: vec![s.dir.join("root")],
            menus: vec![s.dir.join("menu")],
            registry: vec![RegRoot { root: CURRENT_USER, native: "HKCU", base: s.key.clone() }],
            profile: s.dir.clone(),
            user_data: vec![s.dir.join("appdata")],
            user_programs: s.dir.join(r"appdata\Programs"),
        }
    }

    fn target(name: &str, location: &Path) -> Target {
        Target {
            name: name.into(),
            publisher: "OmniVendor".into(),
            location: location.display().to_string(),
            ..Target::default()
        }
    }

    fn discard(p: &Path) -> io::Result<()> {
        if p.is_dir() { fs::remove_dir_all(p) } else { fs::remove_file(p) }
    }

    #[test]
    fn system_locations_are_never_safe() {
        for p in [
            paths::windows_dir(),
            paths::system32(),
            PathBuf::from(r"C:\"),
            paths::program_files(),
            paths::program_data(),
            paths::profile(),
            paths::local_app_data(),
            paths::desktop(),
            paths::program_files().join(r"Common Files\x"),
            paths::user_data(),
            paths::documents(),
            paths::documents().join("Omni Fake App"),
            paths::downloads().join("Omni Fake App"),
            paths::pictures().join("x"),
            paths::music().join("x"),
            paths::videos().join("x"),
            paths::desktop().join("x"),
        ] {
            assert!(protected_folder(&p), "{}", p.display());
            let found = find(
                &target("Omni Fake App", &p),
                &places(&Sandbox::new("sys")),
                &Others::default(),
                &Ctx::silent(),
            );
            assert!(found.iter().all(|l| l.risk.is_some()), "{}", p.display());
        }
        for sub in [
            "Vendor",
            r"Microsoft\Windows",
            r"Policies\X",
            r"Vendor\Common Files",
            r"Vendor\..",
            r"V\",
        ] {
            assert!(protected_registry(sub), "{sub}");
        }
        assert!(!protected_registry(r"Vendor\Tool"));
    }

    #[test]
    fn risks() {
        let s = Sandbox::new("risk");
        let own = s.dir.join("OmniOwnApp");
        fs::create_dir_all(own.join("other")).unwrap();
        fs::write(own.join("a.txt"), "x").unwrap();
        let t = target("OmniOwnApp", &own);
        let risk = |t: &Target, o: &Others| find(t, &places(&s), o, &Ctx::silent())[0].risk;
        assert_eq!(risk(&t, &Others::default()), None);
        let shared = Others { locations: vec![own.join("other")], ..Others::default() };
        assert_eq!(risk(&t, &shared), Some(Risk::Shared));
        let used = |p: PathBuf| Others { used: vec![p], ..Others::default() };
        assert_eq!(risk(&t, &used(own.join("other"))), Some(Risk::Shared));
        assert_eq!(risk(&t, &used(own.clone())), Some(Risk::Shared));
        assert_eq!(risk(&t, &used(s.dir.clone())), Some(Risk::Shared));
        assert_eq!(risk(&t, &used(paths::system32())), None);
        let inside = Others { locations: vec![s.dir.clone()], ..Others::default() };
        assert_eq!(risk(&t, &inside), Some(Risk::Inside));
        let service =
            Others { services: vec![format!(r"{}\svc.exe", lower(&own))], ..Others::default() };
        assert_eq!(risk(&t, &service), Some(Risk::Service));
        let mut google = t.clone();
        google.name = "Google".into();
        assert_eq!(risk(&google, &Others::default()), Some(Risk::Generic));
        let mut user = t.clone();
        user.user = true;
        let mut p = places(&s);
        p.profile = s.dir.join("elsewhere");
        assert_eq!(
            find(&user, &p, &Others::default(), &Ctx::silent())[0].risk,
            Some(Risk::Outside)
        );
    }

    #[test]
    fn user_data_and_foreign_names_are_not_preselected() {
        let s = Sandbox::new("caution");
        let mut p = places(&s);
        p.roots = vec![s.dir.join("appdata"), s.dir.join(r"appdata\Programs"), s.dir.join("root")];
        for dir in [r"appdata\OmniTool", r"appdata\Programs\OmniTool", r"root\OmniTool", r"root\SomeSuite"] {
            fs::create_dir_all(s.dir.join(dir)).unwrap();
        }
        let t = target("OmniTool", &s.dir.join(r"root\SomeSuite"));
        let found = find(&t, &p, &Others::default(), &Ctx::silent());
        let get = |dir: &str| {
            let path = s.dir.join(dir);
            let l = found.iter().find(|l| l.what == What::Folder(path.clone())).unwrap();
            let i = item(l, &p);
            (l.caution, i.selectable, i.preselect)
        };
        assert_eq!(get(r"appdata\OmniTool"), (Some(Caution::UserData), true, false));
        assert_eq!(get(r"root\SomeSuite"), (Some(Caution::OtherName), true, false));
        assert_eq!(get(r"appdata\Programs\OmniTool"), (None, true, true));
        assert_eq!(get(r"root\OmniTool"), (None, true, true));
    }

    #[test]
    fn links_return_when_the_folder_stays() {
        let s = Sandbox::new("links");
        let own = s.dir.join("own");
        let outside = s.dir.join("outside");
        fs::create_dir_all(own.join("sub")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep.txt"), "x").unwrap();
        crate::cleanup::testutil::junction(&own.join(r"sub\link"), &outside);
        let refuse = |p: &Path| {
            assert!(!p.join(r"sub\link").exists(), "no link may be there while deleting");
            Err(io::Error::other("bin refused"))
        };
        assert!(discard_folder(&own, &refuse).is_err());
        assert!(own.join(r"sub\link\keep.txt").exists());
        assert_eq!(fs::read_dir(&s.dir).unwrap().count(), 2, "nothing stays aside");
        discard_folder(&own, &discard).unwrap();
        assert!(!own.exists() && outside.join("keep.txt").exists());
        assert_eq!(fs::read_dir(&s.dir).unwrap().count(), 1);
    }

    #[test]
    fn finds_and_removes_folder_shortcut_and_key() {
        let s = Sandbox::new("rm");
        let p = places(&s);
        let own = s.dir.join(r"root\OmniGone");
        let outside = s.dir.join("keep");
        fs::create_dir_all(&own).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("precious.txt"), "x").unwrap();
        // A junction inside the leftover must not take its target with it.
        let link = own.join("link").display().to_string();
        let out = common::run_direct(
            &paths::tool("cmd.exe"),
            &["/c", "mklink", "/J", &link, &outside.display().to_string()],
            std::time::Duration::from_secs(20),
        )
        .unwrap();
        assert_eq!(out.code, 0);
        fs::create_dir_all(s.dir.join("menu")).unwrap();
        let lnk = s.dir.join(r"menu\OmniGone.lnk");
        common::create_shortcut(&lnk, &s.dir.join("missing.exe"), "").unwrap();
        CURRENT_USER
            .create(format!(r"{}\OmniVendor\OmniGone", s.key))
            .unwrap()
            .set_string("v", "1")
            .unwrap();

        let t = target("OmniGone", &own);
        let found = find(&t, &p, &Others::default(), &Ctx::silent());
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(
            found.iter().all(|l| l.risk.is_none() && omni_core::util::valid_item_id(&l.id)),
            "{found:?}"
        );
        let ids: Vec<String> =
            found.iter().map(|l| l.id.clone()).chain(["folder|C:\\Windows".to_string()]).collect();
        let backups = s.dir.join("backups");
        let backup_dir = || Ok(backups.clone());
        let remover = Remover { discard: &discard, backups: &backup_dir };

        let dry = Ctx::new(|_| {}, Default::default(), true);
        let r = remove(&dry, &found, &ids, &p, &remover);
        assert!(
            own.exists()
                && lnk.exists()
                && r.outcomes[..3].iter().all(|o| o.status == Status::Planned)
        );

        let r = remove(&Ctx::silent(), &found, &ids, &p, &remover);
        let states: Vec<_> = r.outcomes.iter().map(|o| o.status).collect();
        assert_eq!(
            states,
            [Status::Done, Status::Done, Status::Done, Status::Skipped],
            "{:?}",
            r.outcomes
        );
        assert!(!own.exists() && !lnk.exists());
        assert!(outside.join("precious.txt").exists());
        assert!(CURRENT_USER.open(format!(r"{}\OmniVendor\OmniGone", s.key)).is_err());
        assert_eq!(fs::read_dir(&backups).unwrap().count(), 1);
    }

    #[test]
    fn tampered_entries_are_refused() {
        let s = Sandbox::new("tamper");
        let p = places(&s);
        let bad = |what| Leftover { id: "x".into(), what, size: None, risk: None, caution: None };
        let none = || Err(io::Error::other("no backup"));
        let remover = Remover { discard: &|_| panic!("must not delete"), backups: &none };
        for l in [
            bad(What::Folder(paths::windows_dir())),
            bad(What::Shortcut(paths::windows_dir().join("notepad.exe"))),
            bad(What::Registry { index: 0, sub: "Microsoft".into() }),
        ] {
            assert!(remove_one(&l, &p, &remover).is_err(), "{:?}", l.what);
        }
        // Without a backup the key stays.
        CURRENT_USER.create(format!(r"{}\V\Tool", s.key)).unwrap();
        assert!(
            remove_one(&bad(What::Registry { index: 0, sub: r"V\Tool".into() }), &p, &remover)
                .is_err()
        );
        assert!(CURRENT_USER.open(format!(r"{}\V\Tool", s.key)).is_ok());
    }
}
