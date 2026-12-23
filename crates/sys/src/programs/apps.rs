//! Installed programs: the registry Uninstall keys, Store packages and their winget ids.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use omni_core::Cancel;
use omni_core::util::valid_package_id;
use regex::Regex;
use windows::ApplicationModel::{Package, PackageSignatureKind};
use windows::Management::Deployment::PackageManager;
use windows::core::HSTRING;
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

use super::common::{self, Com};
use super::rules::{self, EntryFlags, Reason};

/// One Uninstall key. `tag` is part of the item id and must not change.
#[derive(Clone)]
pub(crate) struct Hive {
    pub tag: &'static str,
    pub root: &'static Key,
    pub path: String,
    /// Writable by the current user without administrator rights.
    pub user: bool,
}

pub(crate) fn default_hives() -> Vec<Hive> {
    const MAIN: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
    const WOW: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";
    let hive = |tag, root, path: &str, user| Hive { tag, root, path: path.into(), user };
    vec![
        hive("hklm", LOCAL_MACHINE, MAIN, false),
        hive("hklm32", LOCAL_MACHINE, WOW, false),
        hive("hkcu", CURRENT_USER, MAIN, true),
        hive("hkcu32", CURRENT_USER, WOW, true),
    ]
}

#[derive(Clone)]
pub(crate) enum Origin {
    Registry { hive: Hive, key: String },
    Store { full: String },
}

#[derive(Clone)]
pub(crate) struct App {
    pub id: String,
    pub origin: Origin,
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub size: u64,
    pub installed: String,
    pub uninstall: String,
    pub quiet: String,
    pub product_code: String,
    pub location: String,
    pub winget: Option<String>,
    pub protected: Option<Reason>,
}

impl App {
    /// Per user entry: its commands are under the user's control.
    pub(crate) fn user_scope(&self) -> bool {
        match &self.origin {
            Origin::Registry { hive, .. } => hive.user,
            Origin::Store { .. } => true,
        }
    }
}

fn is_guid(s: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"^\{[0-9A-Fa-f]{8}(-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}\}$")
            .expect("static pattern")
    })
    .is_match(s)
}

/// MSI product code: the key name is the GUID, or the uninstall command references it.
pub(crate) fn product_code(key: &str, windows_installer: bool, uninstall: &str) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let msiexec = uninstall.to_ascii_lowercase().contains("msiexec");
    if is_guid(key) && (windows_installer || msiexec) {
        return key.to_string();
    }
    R.get_or_init(|| {
        Regex::new(r#"(?i)msiexec(\.exe)?"?\s+/[IX]\s*(\{[0-9A-F-]{36}\})"#)
            .expect("static pattern")
    })
    .captures(uninstall)
    .and_then(|c| c.get(2))
    .map(|m| m.as_str().to_string())
    .filter(|c| is_guid(c))
    .unwrap_or_default()
}

fn read_entry(hive: &Hive, key_name: &str, key: &Key) -> Option<App> {
    let text = |n: &str| key.get_string(n).map(|s| s.trim().to_string()).unwrap_or_default();
    let flag = |n: &str| key.get_u32(n).is_ok_and(|v| v == 1);
    let name = text("DisplayName");
    if name.is_empty() {
        return None;
    }
    let mut publisher = text("Publisher");
    if publisher.contains(['\\', '/']) {
        publisher.clear(); // some installers store a path here
    }
    let uninstall = text("UninstallString");
    let quiet = text("QuietUninstallString");
    let product_code = product_code(key_name, flag("WindowsInstaller"), &uninstall);
    let flags = EntryFlags {
        system_component: flag("SystemComponent"),
        no_remove: flag("NoRemove"),
        parent: !text("ParentKeyName").is_empty() || !text("ParentDisplayName").is_empty(),
        release_type: text("ReleaseType"),
        has_uninstaller: !uninstall.is_empty() || !quiet.is_empty() || !product_code.is_empty(),
    };
    let protected = rules::entry_protection(&flags, &name, &publisher);
    let mut installed = text("InstallDate");
    if installed.len() == 8 && installed.bytes().all(|b| b.is_ascii_digit()) {
        installed = format!("{}-{}-{}", &installed[..4], &installed[4..6], &installed[6..]);
    }
    Some(App {
        id: common::item_id(hive.tag, key_name),
        origin: Origin::Registry { hive: hive.clone(), key: key_name.to_string() },
        name,
        publisher,
        version: text("DisplayVersion"),
        size: u64::from(key.get_u32("EstimatedSize").unwrap_or(0)) * 1024,
        installed,
        uninstall,
        quiet,
        product_code,
        location: text("InstallLocation"),
        winget: None,
        protected,
    })
}

pub(crate) fn registry_apps(hives: &[Hive]) -> Vec<App> {
    let mut list = Vec::new();
    for hive in hives {
        let Ok(root) = hive.root.open(&hive.path) else { continue };
        let Ok(names) = root.keys() else { continue };
        for name in names {
            let Ok(key) = root.open(&name) else { continue };
            list.extend(read_entry(hive, &name, &key));
        }
    }
    list
}

/// 32/64 bit and user/machine duplicates: the first one wins (64 bit machine is listed first).
pub(crate) fn without_duplicates(apps: Vec<App>) -> Vec<App> {
    let mut seen = HashSet::new();
    apps.into_iter()
        .filter(|a| {
            matches!(a.origin, Origin::Store { .. })
                || seen.insert(format!("{}|{}|{}", a.name, a.version, a.publisher).to_lowercase())
        })
        .collect()
}

pub(crate) fn package_manager() -> windows::core::Result<PackageManager> {
    PackageManager::new()
}

/// Packages of the current user.
pub(crate) fn packages() -> windows::core::Result<Vec<Package>> {
    Ok(package_manager()?.FindPackagesByUserSecurityId(&HSTRING::new())?.into_iter().collect())
}

fn family(p: &Package) -> String {
    p.Id().and_then(|i| i.FamilyName()).map(|s| s.to_string()).unwrap_or_default()
}

fn read_package(p: &Package) -> Option<App> {
    if p.IsResourcePackage().unwrap_or(false) {
        return None;
    }
    let id = p.Id().ok()?;
    let raw = id.Name().ok()?.to_string();
    let family = family(p);
    let full = id.FullName().ok()?.to_string();
    let version = id
        .Version()
        .map(|v| format!("{}.{}.{}.{}", v.Major, v.Minor, v.Build, v.Revision))
        .unwrap_or_default();
    // Resource references that did not resolve are useless as a name.
    let text = |r: windows::core::Result<HSTRING>| {
        r.map(|s| s.to_string())
            .ok()
            .filter(|s| !s.is_empty() && !s.starts_with("ms-resource:"))
            .unwrap_or_default()
    };
    let entries = p.GetAppListEntries().ok();
    let protected = if p.IsFramework().unwrap_or(false) {
        Some(Reason::Framework)
    } else if p.SignatureKind().is_ok_and(|k| k == PackageSignatureKind::System)
        || rules::system_package(&raw)
        // Packages without a Start menu entry are background parts of Windows or other apps.
        || entries.as_ref().and_then(|l| l.Size().ok()) == Some(0)
    {
        Some(Reason::Windows)
    } else {
        None
    };
    let publisher = text(p.PublisherDisplayName());
    // The Start menu name is what people recognise; the package name is the fallback.
    let start = text(
        entries
            .and_then(|l| l.GetAt(0).ok())
            .map_or_else(|| Ok(HSTRING::new()), |e| e.DisplayInfo().and_then(|i| i.DisplayName())),
    );
    let name = [start, text(p.DisplayName())].into_iter().find(|n| !n.is_empty()).unwrap_or(raw);
    // The name rules apply to packages too (vendor control panels and audio consoles).
    let protected = protected.or_else(|| rules::name_protection(&name, &publisher));
    Some(App {
        id: common::item_id("appx", &family),
        origin: Origin::Store { full },
        name,
        publisher,
        version,
        size: 0,
        installed: String::new(),
        uninstall: String::new(),
        quiet: String::new(),
        product_code: String::new(),
        location: p
            .InstalledLocation()
            .and_then(|f| f.Path())
            .map(|s| s.to_string())
            .unwrap_or_default(),
        winget: None,
        protected,
    })
}

pub(crate) fn store_apps(cancel: &Cancel) -> windows::core::Result<Vec<App>> {
    let _com = Com::init();
    // Several architectures of one family share the id; only frameworks do that in practice.
    let mut seen = HashSet::new();
    Ok(packages()?
        .iter()
        .take_while(|_| !cancel.is_cancelled())
        .filter_map(read_package)
        .filter(|a| seen.insert(a.id.to_lowercase()))
        .collect())
}

/// winget.exe of the installed App Installer package, never searched through PATH.
pub(crate) fn winget_path() -> Option<PathBuf> {
    let _com = Com::init();
    let found = package_manager()
        .ok()?
        .FindPackagesByUserSecurityIdPackageFamilyName(
            &HSTRING::new(),
            &HSTRING::from("Microsoft.DesktopAppInstaller_8wekyb3d8bbwe"),
        )
        .ok()?;
    found
        .into_iter()
        .filter_map(|p| p.InstalledLocation().and_then(|f| f.Path()).ok())
        .map(|dir| Path::new(&dir.to_string()).join("winget.exe"))
        .filter(|exe| exe.is_file())
        .max()
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub name: String,
    pub id: String,
    pub source: String,
}

/// `winget list` table. Cells are cut at the header positions (counted in characters) because
/// columns may be empty.
pub(crate) fn parse_winget_list<S: AsRef<str>>(lines: &[S]) -> Vec<Row> {
    let lines: Vec<&str> = lines.iter().map(|l| l.as_ref().trim_end()).collect();
    let Some(sep) = lines.iter().position(|l| l.len() >= 10 && l.bytes().all(|b| b == b'-')) else {
        return Vec::new();
    };
    let Some(header) = sep.checked_sub(1).map(|i| lines[i]) else { return Vec::new() };
    let mut starts = Vec::new();
    let mut blank = true;
    for (i, c) in header.chars().enumerate() {
        if blank && !c.is_whitespace() {
            starts.push(i);
        }
        blank = c.is_whitespace();
    }
    if starts.len() < 3 {
        return Vec::new();
    }
    lines[sep + 1..]
        .iter()
        .filter_map(|line| {
            let chars: Vec<char> = line.chars().collect();
            let cell = |c: usize| {
                let from = starts[c].min(chars.len());
                let to = starts.get(c + 1).map_or(chars.len(), |s| (*s).min(chars.len()));
                chars[from..to].iter().collect::<String>().trim().to_string()
            };
            let id = cell(1);
            (!id.is_empty()).then(|| Row { name: cell(0), id, source: cell(starts.len() - 1) })
        })
        .collect()
}

/// Only real repository ids; ambiguous names are not guessed.
pub(crate) fn map_winget_ids(apps: &mut [App], rows: &[Row]) {
    for row in rows {
        if row.source != "winget" || !valid_package_id(&row.id) {
            continue;
        }
        let cut = row.name.ends_with('\u{2026}') || row.name.ends_with("...");
        let prefix = row.name.trim_end_matches(['\u{2026}', '.']).trim().to_lowercase();
        if prefix.is_empty() {
            continue;
        }
        let hits: Vec<usize> = apps
            .iter()
            .enumerate()
            .filter(|(_, a)| {
                let name = a.name.to_lowercase();
                matches!(a.origin, Origin::Registry { .. })
                    && a.winget.is_none()
                    && name.starts_with(&prefix)
                    && (cut || name == row.name.to_lowercase())
            })
            .map(|(i, _)| i)
            .collect();
        if let [i] = hits[..] {
            apps[i].winget = Some(row.id.clone());
        }
    }
}

pub(crate) fn winget_rows(cancel: &Cancel) -> Option<Vec<Row>> {
    let exe = winget_path()?;
    let args = ["list", "--accept-source-agreements", "--disable-interactivity"];
    let out = crate::proc::run(&exe, &args, Duration::from_secs(300), cancel, |_| {}).ok()?;
    (!out.timed_out && !out.cancelled).then(|| parse_winget_list(&out.lines))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn product_codes() {
        let g = "{11111111-2222-3333-4444-555555555555}";
        assert_eq!(product_code(g, true, ""), g);
        assert_eq!(product_code("name", false, &format!("MsiExec.exe /I{g}")), g);
        assert_eq!(product_code(g, false, r"C:\x\u.exe"), "");
    }

    fn app(name: &str) -> App {
        App {
            id: name.into(),
            origin: Origin::Registry { hive: default_hives()[0].clone(), key: name.into() },
            name: name.into(),
            publisher: String::new(),
            version: String::new(),
            size: 0,
            installed: String::new(),
            uninstall: String::new(),
            quiet: String::new(),
            product_code: String::new(),
            location: String::new(),
            winget: None,
            protected: None,
        }
    }

    #[test]
    fn winget_table_maps_unambiguous_names_only() {
        let lines = [
            "Name                 ID                Version   Verfügbar Quelle",
            "-----------------------------------------------------------------",
            "Büro Tool            Acme.Buero        1.0                 winget",
            "A very long progra\u{2026}  Acme.Long         2.0                 winget",
            "Twice                Acme.Twice        1.0                 winget",
            "Local                ARP\\Machine\\X64  1.0",
        ];
        let rows = parse_winget_list(&lines);
        assert_eq!(
            rows[0],
            Row { name: "Büro Tool".into(), id: "Acme.Buero".into(), source: "winget".into() }
        );
        let mut apps = [
            app("Büro Tool"),
            app("A very long program name"),
            app("Twice"),
            app("Twice"),
            app("Local"),
        ];
        map_winget_ids(&mut apps, &rows);
        let ids: Vec<_> = apps.iter().map(|a| a.winget.as_deref().unwrap_or("-")).collect();
        assert_eq!(ids, ["Acme.Buero", "Acme.Long", "-", "-", "-"]);
    }

    #[test]
    fn duplicates() {
        assert_eq!(without_duplicates(vec![app("a"), app("A"), app("b")]).len(), 2);
    }
}
