//! ASUS has no command line. The support web API used by the asus.com pages is read with plain
//! GET requests (unofficial, may change any day). DriverHub's local web service is never
//! contacted (CVE-2025-3462/3463). This file: parsing, version comparison, matching.
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::inventory::{Driver, Machine, Program};

#[derive(Debug, Default, Clone)]
pub struct File {
    pub category: String,
    pub title: String,
    pub version: String,
    /// (year, month, day)
    pub date: Option<(i32, u32, u32)>,
    pub url: String,
    pub sha256: String,
}

/// Parses a GetPDDrivers / GetPDBIOS answer. `None` for FAIL answers or unreadable text.
pub fn parse_response(json: &str) -> Option<Vec<File>> {
    let root: Value = serde_json::from_str(json.trim_start_matches('\u{feff}').trim()).ok()?;
    if root.get("Status")?.as_str()? != "SUCCESS" {
        return None;
    }
    let result = root.get("Result").filter(|r| !r.is_null())?;
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let list = |v: &Value, k: &str| v.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
    let mut out = Vec::new();
    for cat in list(result, "Obj") {
        let category = text(&cat, "Name");
        for f in list(&cat, "Files") {
            let url = match f.get("DownloadUrl") {
                Some(Value::String(s)) => s.trim().to_string(),
                Some(d) => text(d, "Global"),
                None => String::new(),
            };
            out.push(File {
                category: category.clone(),
                title: text(&f, "Title"),
                version: text(&f, "Version"),
                date: parse_date(&text(&f, "ReleaseDate")),
                url,
                sha256: text(&f, "sha256"),
            });
        }
    }
    Some(out)
}

fn parse_date(s: &str) -> Option<(i32, u32, u32)> {
    let mut it = s.split(['/', '-']);
    let y: i32 = it.next()?.parse().ok()?;
    let m: u32 = it.next()?.parse().ok()?;
    let d: u32 = it.next()?.parse().ok()?;
    ((1980..3000).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d) && it.next().is_none())
        .then_some((y, m, d))
}

/// Days since 1970-01-01.
fn days((y, m, d): (i32, u32, u32)) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = i64::from((m + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

#[derive(Debug, PartialEq, Eq)]
struct Version {
    parts: [u64; 4],
    count: usize,
    major_digits: usize,
}

/// "11.28.50.1224", "v1.01.10", "2026.04.15 (Package version)", "2503".
fn parse_version(text: &str) -> Option<Version> {
    let s = text.trim_start();
    let s = s.strip_prefix(['v', 'V']).unwrap_or(s);
    let end = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
    let run = s[..end].trim_end_matches('.');
    let split: Vec<&str> = run.split('.').collect();
    if split.len() > 4 || split.iter().any(|p| p.is_empty() || p.len() > 9) {
        return None;
    }
    let mut parts = [0u64; 4];
    for (i, p) in split.iter().enumerate() {
        parts[i] = p.parse().ok()?;
    }
    Some(Version { parts, count: split.len(), major_digits: split[0].trim_start_matches('0').len().max(1) })
}

/// `None` = not comparable: the version schemes differ (part count or number of digits in the
/// first part, e.g. 11.28.50.1224 vs 1126.21.901.2024).
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    let (a, b) = (parse_version(a)?, parse_version(b)?);
    (a.count == b.count && a.major_digits == b.major_digits).then(|| a.parts.cmp(&b.parts))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Install {
    /// Signed INF package, installed with pnputil.
    Inf,
    /// Vendor setup, verified and then opened for the user.
    Installer,
}

/// Category and title of an ASUS file, and how to find its installed counterpart.
pub struct Profile {
    pub id: &'static str,
    cat: &'static str,
    title: &'static str,
    pub install: Install,
    classes: &'static [&'static str],
    provider: &'static str,
    name: &'static str,
    not_name: &'static str,
    programs: &'static str,
}

macro_rules! profile {
    ($id:literal, $cat:expr, $title:expr, $install:ident $(, $field:ident : $value:expr)*) => {
        Profile {
            $($field: $value,)*
            ..Profile {
                id: $id, cat: $cat, title: $title, install: Install::$install,
                classes: &[], provider: "", name: "", not_name: "", programs: "",
            }
        }
    };
}

const WIFI: &str = r"wi-?fi|wireless|wlan|802\.11";
const WIFI_CAT: &str = r"wireless|wi-?fi|wlan";
const AMD: &str = r"advanced micro devices|^amd\b";

/// First match wins.
static PROFILES: &[Profile] = &[
    profile!("chipset-amd", "chipset", r"\bAMD\b.*chipset", Installer, programs: "^AMD Chipset Software$"),
    profile!("chipset-intel", "chipset", "intel.*chipset", Installer, programs: r"^Intel\(R\) Chipset Device Software"),
    profile!("npu-amd", ".", r"\bAMD\b.*\bNPU\b", Installer, classes: &["COMPUTEACCELERATOR", "SYSTEM"], provider: AMD, name: r"\bNPU\b|\bIPU\b"),
    profile!("lan-realtek", "^lan", "realtek", Inf, classes: &["NET"], provider: "realtek", not_name: WIFI, programs: "^Realtek Ethernet Controller Driver"),
    profile!("lan-intel", "^lan", "intel", Inf, classes: &["NET"], provider: "^intel", not_name: WIFI, programs: r"^Intel\(R\) Network Connections"),
    profile!("lan-marvell", "^lan", "marvell|aquantia", Inf, classes: &["NET"], provider: "marvell|aquantia", not_name: WIFI),
    profile!("wifi-mtk", WIFI_CAT, r"\bMTK\b|mediatek", Inf, classes: &["NET"], provider: "mediatek", name: WIFI),
    profile!("wifi-qca", WIFI_CAT, r"\bQCA\b|qualcomm", Inf, classes: &["NET"], provider: "qualcomm", name: WIFI),
    profile!("wifi-intel", WIFI_CAT, "intel", Inf, classes: &["NET"], provider: "^intel", name: WIFI),
    profile!("wifi-realtek", WIFI_CAT, "realtek", Inf, classes: &["NET"], provider: "realtek", name: WIFI),
    profile!("bt-mtk", "bluetooth", r"\bMTK\b|mediatek", Inf, classes: &["BLUETOOTH"], provider: "mediatek"),
    profile!("bt-qca", "bluetooth", r"\bQCA\b|qualcomm", Inf, classes: &["BLUETOOTH"], provider: "qualcomm"),
    profile!("bt-intel", "bluetooth", "intel", Inf, classes: &["BLUETOOTH"], provider: "^intel"),
    profile!("bt-realtek", "bluetooth", "realtek", Inf, classes: &["BLUETOOTH"], provider: "realtek"),
    profile!("audio-realtek-usb", "audio", r"realtek.*\busb\b", Installer, classes: &["MEDIA"], provider: "realtek", name: "usb audio", programs: "^Realtek USB Audio"),
    profile!("audio-realtek-hd", "audio", "realtek", Installer, classes: &["MEDIA"], provider: "realtek", name: "realtek", not_name: r"\busb\b", programs: "^Realtek High Definition Audio"),
    profile!("vga-amd", "vga|graphic", r"\bAMD\b", Installer, classes: &["DISPLAY"], provider: AMD, programs: "^AMD Software$"),
    profile!("vga-intel", "vga|graphic", "intel", Installer, classes: &["DISPLAY"], provider: "^intel"),
    profile!("ucm-ite", "usb", r"\bITE\b.*\bUCM\b", Inf, classes: &["USB", "UCM"], provider: r"^ITE\b", name: "ucm|usb connector"),
    profile!("ucm-realtek", "usb", r"realtek.*\bUCM\b", Inf, classes: &["USB", "UCM"], provider: "realtek", name: "ucm"),
    profile!("raid-amd", "sata|raid|storage", r"\bAMD\b.*RAID driver", Installer, classes: &["SCSIADAPTER", "HDC"], provider: AMD, name: "raid"),
];

/// Case insensitive match against a static pattern; an empty pattern matches nothing.
fn is_match(pattern: &'static str, text: &str) -> bool {
    static CACHE: LazyLock<std::sync::Mutex<HashMap<&'static str, Regex>>> = LazyLock::new(Default::default);
    if pattern.is_empty() {
        return false;
    }
    let mut cache = CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    cache
        .entry(pattern)
        .or_insert_with(|| Regex::new(&format!("(?i){pattern}")).expect("static pattern"))
        .is_match(text)
}

pub fn profile_for(category: &str, title: &str) -> Option<&'static Profile> {
    PROFILES.iter().find(|p| is_match(p.cat, category) && is_match(p.title, title))
}

pub fn profile_by_id(id: &str) -> Option<&'static Profile> {
    PROFILES.iter().find(|p| p.id == id)
}

fn is_utility(category: &str, title: &str) -> bool {
    is_match("utilit|software|armoury", category) || is_match(r"RAIDXpert|\butility\b|uninstall tool", title)
}

pub fn short_title(title: &str, fallback: &str) -> String {
    static TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\s+for\s+(windows|win)\b.*$").expect("static"));
    static WHQL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\s*\(WHQL\)\.?\s*$").expect("static"));
    let t = TAIL.replace(title, "");
    let t = WHQL.replace(&t, "");
    let t = t.trim().trim_end_matches('.');
    if t.is_empty() { fallback.to_string() } else { t.to_string() }
}

pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

#[derive(Debug, Default, Clone)]
pub struct Installed {
    pub version: String,
    pub date: Option<(i32, u32, u32)>,
}

/// What we installed with pnputil (the vendor's uninstall entry is not updated by that).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Record {
    /// Version in the ASUS scheme.
    pub version: String,
    /// Driver versions of the matching devices right after the install.
    pub pnp: Vec<String>,
}

pub type Records = BTreeMap<String, Record>;

pub fn pnp_matches<'a>(p: &Profile, drivers: &'a [Driver]) -> Vec<&'a Driver> {
    drivers
        .iter()
        .filter(|d| {
            p.classes.contains(&d.class.as_str())
                && is_match(p.provider, &d.provider)
                && (p.name.is_empty() || is_match(p.name, &d.device))
                && !is_match(p.not_name, &d.device)
                && !d.version.is_empty()
        })
        .collect()
}

pub fn installed_for(p: &Profile, drivers: &[Driver], programs: &[Program], records: &Records) -> Vec<Installed> {
    let pnp = pnp_matches(p, drivers);
    let mut list: Vec<Installed> =
        pnp.iter().map(|d| Installed { version: d.version.clone(), date: d.date }).collect();
    list.extend(
        programs
            .iter()
            .filter(|e| is_match(p.programs, &e.name) && !e.version.is_empty())
            .map(|e| Installed { version: e.version.clone(), date: None }),
    );
    // Valid only while the device still runs exactly the driver we installed.
    if let Some(r) = records.get(p.id)
        && !r.version.is_empty()
        && pnp.iter().any(|d| r.pnp.contains(&d.version))
    {
        list.push(Installed { version: r.version.clone(), date: None });
    }
    list
}

fn realtek_package(driver: &str) -> Option<String> {
    let (major, rest) = driver.split_once('.')?;
    (matches!(major, "1125" | "1126") && rest.split('.').count() == 3).then(|| format!("11.{rest}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Newer,
    /// Version schemes differ: a hint, never installable.
    Unsure,
}

fn newest_first(files: &mut [&File]) {
    files.sort_by(|a, b| {
        let v = |f: &File| parse_version(&f.version).map_or([0; 4], |v| v.parts);
        b.date.cmp(&a.date).then_with(|| v(b).cmp(&v(a)))
    });
}

/// Newest ASUS file of a group against what is installed; `None` = not applicable or up to date.
fn decide<'a>(files: &[&'a File], installed: &[Installed]) -> Option<(Kind, &'a File, String)> {
    if installed.is_empty() {
        return None;
    }
    let mut sorted = files.to_vec();
    newest_first(&mut sorted);
    let mut skipped: Option<&File> = None;
    for f in sorted {
        let best = installed
            .iter()
            .filter(|i| compare(&f.version, &i.version).is_some())
            .max_by(|a, b| compare(&a.version, &b.version).unwrap_or(Ordering::Equal));
        let Some(best) = best else {
            skipped.get_or_insert(f);
            continue;
        };
        if compare(&f.version, &best.version) == Some(Ordering::Greater) {
            return Some((Kind::Newer, f, best.version.clone()));
        }
        if skipped.is_none() {
            return None;
        }
        break;
    }
    // Not comparable: only worth a hint when the file is clearly newer than the driver date.
    let skipped = skipped?;
    let newest = installed.iter().filter_map(|i| i.date).max();
    if let (Some(release), Some(have)) = (skipped.date, newest)
        && days(have) >= days(release) - 30
    {
        return None;
    }
    let mut from: Vec<&str> = installed.iter().map(|i| i.version.as_str()).collect();
    from.dedup();
    Some((Kind::Unsure, skipped, from.join(" / ")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Driver(Install),
    Unsure,
    Utility,
    Bios,
}

#[derive(Debug, Clone)]
pub struct Candidate {
    /// Profile id, "util-<name>" or "bios".
    pub id: String,
    pub class: Class,
    pub file: File,
    pub from: String,
}

fn utility_product(title: &str) -> &str {
    static R: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\s+v?\d+(\.\d+)+|\s+for\s+windows").expect("static"));
    R.find(title).map_or(title, |m| &title[..m.start()]).trim()
}

/// Matches the ASUS lists against this machine. BIOS entries are only ever informative.
pub fn analyze(
    drivers_list: &[File],
    bios: &[File],
    machine: &Machine,
    drivers: &[Driver],
    programs: &[Program],
    records: &Records,
) -> Vec<Candidate> {
    enum Group<'a> {
        Utility(&'a str),
        Driver(&'static Profile),
    }
    let mut groups: Vec<(String, Group, Vec<&File>)> = Vec::new();
    for f in drivers_list.iter().filter(|f| !f.version.is_empty()) {
        let (id, group) = if is_utility(&f.category, &f.title) {
            let product = utility_product(&f.title);
            (format!("util-{}", slug(product)), Group::Utility(product))
        } else if let Some(p) = profile_for(&f.category, &f.title) {
            (p.id.to_string(), Group::Driver(p))
        } else {
            continue;
        };
        match groups.iter_mut().find(|g| g.0 == id) {
            Some(g) => g.2.push(f),
            None => groups.push((id, group, vec![f])),
        }
    }
    let mut out = Vec::new();
    for (id, group, files) in groups {
        let (installed, profile) = match group {
            Group::Utility(product) => {
                let prefix = product.to_lowercase();
                let list: Vec<Installed> = programs
                    .iter()
                    .filter(|e| !prefix.is_empty() && e.name.to_lowercase().starts_with(&prefix) && !e.version.is_empty())
                    .map(|e| Installed { version: e.version.clone(), date: None })
                    .collect();
                (list, None)
            }
            Group::Driver(p) => (installed_for(p, drivers, programs, records), Some(p)),
        };
        let Some((kind, file, from)) = decide(&files, &installed) else { continue };
        // Realtek LAN reports package 11.28.50.1224 as driver 1126.28.50.1224 (11 + Windows
        // variant): such a device already runs that package, even if the uninstall entry is older.
        // Only ever used to drop an offer, never to create one.
        if profile.is_some_and(|p| {
            p.id == "lan-realtek"
                && pnp_matches(p, drivers).iter().filter_map(|d| realtek_package(&d.version)).any(|have| {
                    matches!(compare(&file.version, &have), Some(Ordering::Less | Ordering::Equal))
                })
        }) {
            continue;
        }
        let class = match (profile, kind) {
            (Some(p), Kind::Newer) => Class::Driver(p.install),
            (Some(_), Kind::Unsure) => Class::Unsure,
            (None, Kind::Newer) => Class::Utility,
            (None, Kind::Unsure) => continue,
        };
        out.push(Candidate { id, class, file: file.clone(), from });
    }
    // BIOS: manual only. Firmware tools: the installed version is not readable, so not listed.
    let mut list: Vec<&File> =
        bios.iter().filter(|f| is_match("^bios", &f.category) && !f.version.is_empty()).collect();
    newest_first(&mut list);
    if let Some(latest) = list.first()
        && compare(&latest.version, &machine.bios_version) == Some(Ordering::Greater)
    {
        out.push(Candidate {
            id: "bios".into(),
            class: Class::Bios,
            file: (*latest).clone(),
            from: machine.bios_version.clone(),
        });
    }
    out
}

/// Board product first (desktops / custom PCs), then the computer model unless it is a placeholder.
pub fn model_names(m: &Machine, board_is_asus: bool) -> Vec<String> {
    let mut names = Vec::new();
    if board_is_asus && !m.board.is_empty() {
        names.push(m.board.clone());
    }
    if !m.model.is_empty()
        && !is_match("system product name|to be filled|default string", &m.model)
        && !names.contains(&m.model)
    {
        names.push(m.model.clone());
    }
    names
}

fn escape(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }
        })
        .collect()
}

/// osid 52 = Windows 11 x64, 45 = Windows 10 x64.
pub fn drivers_url(model: &str, build: u32) -> String {
    let os = if build >= 22000 { "52" } else { "45" };
    format!(
        "https://www.asus.com/support/api/product.asmx/GetPDDrivers?website=global&model={}&osid={os}&pdhashedid=",
        escape(model)
    )
}

pub fn bios_urls(model: &str) -> [String; 2] {
    [
        format!(
            "https://rog.asus.com/support/webapi/product/GetPDBIOS?website=global&model={}&cpu=&pdid=",
            escape(&slug(model))
        ),
        format!(
            "https://www.asus.com/support/api/product.asmx/GetPDBIOS?website=global&model={}&pdhashedid=",
            escape(model)
        ),
    ]
}

/// (driver files, BIOS files) for the first model name ASUS knows.
pub fn support_data(
    models: &[String],
    build: u32,
    get: impl Fn(&str) -> Result<String, String>,
) -> Option<(Vec<File>, Vec<File>)> {
    models.iter().find_map(|model| {
        let drivers = parse_response(&get(&drivers_url(model, build)).ok()?)?;
        let bios = bios_urls(model).iter().find_map(|u| parse_response(&get(u).ok()?)).unwrap_or_default();
        Some((drivers, bios))
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    // Trimmed from GetPDDrivers?website=global&model=ROG STRIX X870E-E GAMING WIFI&osid=52 (2026-10-26).
    pub const SAMPLE: &str = r#"{"Result":{"Count":9,"Obj":[
 {"Name":"LAN","Files":[
  {"Version":"11.28.50.1224","Title":"Realtek LAN Driver V11.28.50.1224 for Windows 11 64-bit.(WHQL)","ReleaseDate":"2026/02/23","DownloadUrl":{"Global":"https://dlcdnets.asus.com/pub/ASUS/mb/04LAN/DRV_LAN_Realtek.zip?model=ROG STRIX X870E-E GAMING WIFI"},"sha256":"B4248E339E6195BE8BD0A33C1F9B69F2259DE48778B55231F8E4DFF59905E80A"},
  {"Version":"1126.21.901.2024","Title":"Realtek LAN Driver V1126.21.901.2024 for Windows 11.(WHQL)","ReleaseDate":"2025/01/09","DownloadUrl":{"Global":"https://dlcdnets.asus.com/pub/ASUS/mb/old.zip"},"sha256":""}]},
 {"Name":"Wireless","Files":[{"Version":"5.7.0.6054","Title":"MTK WiFi Driver V5.7.0.6054 for Windows 11 64-bit.","ReleaseDate":"2026/07/16","DownloadUrl":{"Global":"https://dlcdnets.asus.com/w.zip"},"sha256":"AA"}]},
 {"Name":"Chipset","Files":[{"Version":"8.09.10.2141","Title":"AMD Chipset Driver V8.09.10.2141 for Windows 10 64-bit, Windows 11 64-bit.(WHQL)","ReleaseDate":"2026/10/19","DownloadUrl":{"Global":"https://dlcdnets.asus.com/c.zip"},"sha256":"BB"}]},
 {"Name":"VGA Drivers","Files":[
  {"Version":"2026.04.15","Title":"AMD Graphics Driver V2026.04.15 (Package version)  for Windows 10 64-bit, Windows 11 64-bit.(WHQL)","ReleaseDate":"2026/06/08","DownloadUrl":{"Global":"https://dlcdnets.asus.com/v1.zip"},"sha256":"CC"},
  {"Version":"32.0.21036.18","Title":"AMD Graphics Driver V32.0.21036.18 for Windows 10 64-bit, Windows 11 64-bit.(WHQL)","ReleaseDate":"2025/12/10","DownloadUrl":{"Global":"https://dlcdnets.asus.com/v2.zip"},"sha256":"DD"}]},
 {"Name":"USB","Files":[{"Version":"10.0.28000.118","Title":"REALTEK UCM Driver V10.0.28000.118 for Windows 10/11 64-bit.","ReleaseDate":"2026/07/16","DownloadUrl":{"Global":"https://dlcdnets.asus.com/u.zip"},"sha256":"EE"}]},
 {"Name":"Bluetooth","Files":[{"Version":"3.1.0.1571","Title":"QCA Bluetooth Driver V3.1.0.1571 for Windows 11 64-bit.","ReleaseDate":"2026/05/25","DownloadUrl":{"Global":"https://dlcdnets.asus.com/b.zip"},"sha256":""}]},
 {"Name":"Software and Utility","Files":[{"Version":"1.2.9","Title":"USB Wattage Watcher V1.2.9 for Windows 11,Windows 10 64-bit.","ReleaseDate":"2024/09/09","DownloadUrl":{"Global":"https://dlcdnets.asus.com/s.zip"},"sha256":""}]}
]},"Status":"SUCCESS","Message":"SUCCESS"}"#;

    pub const BIOS: &str = r#"{"Result":{"Obj":[{"Name":"BIOS","Files":[{"Version":"2503","Title":"","ReleaseDate":"2026/09/22","DownloadUrl":{"Global":"https://dlcdnets.asus.com/bios.zip"},"sha256":"8714"}]},{"Name":"Firmware","Files":[{"Version":"4242: 250708, IT8857: 0206","Title":"ASUS 4242 and PD-GX Firmware Windows Update Tool","ReleaseDate":"2025/12/29","DownloadUrl":{"Global":"https://dlcdnets.asus.com/f.zip"},"sha256":""}]}]},"Status":"SUCCESS"}"#;

    fn drv(class: &str, provider: &str, device: &str, version: &str, date: (i32, u32, u32)) -> Driver {
        Driver { class: class.into(), provider: provider.into(), device: device.into(), version: version.into(), date: Some(date) }
    }

    pub fn fake_drivers() -> Vec<Driver> {
        vec![
            drv("NET", "Realtek", "Realtek PCIe 5GbE Family Controller", "1126.21.901.2024", (2024, 3, 9)),
            drv("NET", "MediaTek, Inc.", "MediaTek Wi-Fi 7 MT7927 Wireless LAN Card", "5.7.0.6054", (2026, 6, 11)),
            drv("DISPLAY", "Advanced Micro Devices, Inc.", "AMD Radeon(TM) Graphics", "32.0.21042.62", (2026, 4, 17)),
            drv("USB", "Realtek Semiconductor Corp.", "Realtek UcmCx Client Device", "10.0.26100.117", (2024, 9, 18)),
            drv("DISPLAY", "NVIDIA", "NVIDIA GeForce RTX 5070 Ti", "32.0.16.2101", (2026, 10, 19)),
        ]
    }

    fn fake_programs() -> Vec<Program> {
        [
            ("Realtek Ethernet Controller Driver", "11.21.0901.2024"),
            ("AMD Chipset Software", "8.03.25.247"),
            ("AMD Software", "2026.04.15"),
            ("USB Wattage Watcher", "1.2.14"),
        ]
        .map(|(n, v)| Program { name: n.into(), version: v.into(), location: String::new() })
        .to_vec()
    }

    fn run(programs: &[Program], drivers: &[Driver], bios: &str, records: &Records) -> Vec<Candidate> {
        let m = Machine { bios_version: bios.into(), ..Default::default() };
        analyze(&parse_response(SAMPLE).unwrap(), &parse_response(BIOS).unwrap(), &m, drivers, programs, records)
    }

    fn get<'a>(c: &'a [Candidate], id: &str) -> Option<&'a Candidate> {
        c.iter().find(|c| c.id == id)
    }

    #[test]
    fn parses_answers() {
        let items = parse_response(SAMPLE).unwrap();
        assert_eq!(items.len(), 9);
        let f = &items[0];
        assert_eq!((f.category.as_str(), f.version.as_str(), f.date), ("LAN", "11.28.50.1224", Some((2026, 2, 23))));
        assert!(f.url.starts_with("https://dlcdnets.asus.com/pub/ASUS/mb/04LAN/"));
        assert_eq!(f.sha256.len(), 64);
        for bad in [r#"{"Result":null,"Status":"FAIL","Message":"FAIL"}"#, "<html>", "", "[1]", "{}"] {
            assert!(parse_response(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn urls() {
        assert_eq!(
            drivers_url("ROG STRIX X870E-E GAMING WIFI", 26100),
            "https://www.asus.com/support/api/product.asmx/GetPDDrivers?website=global&model=ROG%20STRIX%20X870E-E%20GAMING%20WIFI&osid=52&pdhashedid="
        );
        assert!(drivers_url("x", 19045).contains("osid=45"));
        assert!(bios_urls("ROG STRIX X870E-E GAMING WIFI")[0].contains("model=rog-strix-x870e-e-gaming-wifi&"));
    }

    #[test]
    fn version_schemes() {
        use Ordering::*;
        assert_eq!(compare("11.28.50.1224", "11.21.0901.2024"), Some(Greater));
        assert_eq!(compare("10.0.26100.117", "10.0.28000.118"), Some(Less));
        assert_eq!(compare("5.7.0.6054", "5.7.0.6054"), Some(Equal));
        assert_eq!(compare("2503", "1715"), Some(Greater));
        assert_eq!(compare("v1.01.10", "1.1.9"), Some(Greater));
        for (a, b) in [
            ("11.28.50.1224", "1126.21.901.2024"),
            ("2026.04.15", "32.0.21042.62"),
            ("4242: 250708", "1.0.0.0"),
            ("", "1.0"),
            ("abc", "def"),
            ("1.2.3.4.5", "1.2.3.4"),
        ] {
            assert_eq!(compare(a, b), None, "{a} {b}");
        }
    }

    #[test]
    fn matches_like_the_old_module() {
        let c = run(&fake_programs(), &fake_drivers(), "1715", &Records::new());
        let mut ids: Vec<&str> = c.iter().map(|c| c.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["bios", "chipset-amd", "lan-realtek", "ucm-realtek"]);
        let lan = get(&c, "lan-realtek").unwrap();
        assert_eq!(lan.class, Class::Driver(Install::Inf));
        assert_eq!((lan.from.as_str(), lan.file.version.as_str()), ("11.21.0901.2024", "11.28.50.1224"));
        let chip = get(&c, "chipset-amd").unwrap();
        assert_eq!(chip.class, Class::Driver(Install::Installer));
        assert_eq!(chip.from, "8.03.25.247");
        let bios = get(&c, "bios").unwrap();
        assert_eq!((bios.class, bios.from.as_str(), bios.file.version.as_str()), (Class::Bios, "1715", "2503"));
    }

    #[test]
    fn different_scheme_is_only_a_hint() {
        let c = run(&[], &fake_drivers(), "", &Records::new());
        assert_eq!(get(&c, "lan-realtek").unwrap().class, Class::Unsure);
        assert_eq!(get(&c, "vga-amd").unwrap().class, Class::Unsure);
        assert!(get(&c, "bios").is_none());
    }

    #[test]
    fn install_record_bridges_pnputil() {
        let mut drivers = fake_drivers();
        drivers[0] = drv("NET", "Realtek", "Realtek PCIe 5GbE Family Controller", "1128.50.1224.2026", (2026, 1, 20));
        let record = |pnp: &str| {
            Records::from([("lan-realtek".into(), Record { version: "11.28.50.1224".into(), pnp: vec![pnp.into()] })])
        };
        let with = run(&fake_programs(), &drivers, "", &record("1128.50.1224.2026"));
        assert!(get(&with, "lan-realtek").is_none());
        let stale = run(&fake_programs(), &drivers, "", &record("9.9.9.9"));
        assert_eq!(get(&stale, "lan-realtek").unwrap().class, Class::Driver(Install::Inf));
    }

    #[test]
    fn realtek_driver_version_reveals_the_installed_package() {
        let mut drivers = fake_drivers();
        drivers[0] = drv("NET", "Realtek", "Realtek PCIe 5GbE Family Controller", "1126.28.50.1224", (2025, 12, 24));
        let c = run(&fake_programs(), &drivers, "", &Records::new());
        assert!(get(&c, "lan-realtek").is_none());
    }

    #[test]
    fn titles_models_and_fallback() {
        assert_eq!(short_title("Realtek LAN Driver V1.0 for Windows 11 64-bit.(WHQL)", "x"), "Realtek LAN Driver V1.0");
        assert_eq!(short_title("", "LAN 1.0"), "LAN 1.0");
        let m = Machine { board: "B1".into(), model: "System Product Name".into(), ..Default::default() };
        assert_eq!(model_names(&m, true), ["B1"]);
        assert!(model_names(&m, false).is_empty());
        assert!(support_data(&["x".into()], 26100, |_| Err("offline".into())).is_none());
        assert!(support_data(&[], 26100, |_| panic!("must not be called")).is_none());
    }

    #[test]
    fn date_arithmetic() {
        assert_eq!(days((1970, 1, 1)), 0);
        assert_eq!(days((2024, 3, 1)) - days((2024, 2, 28)), 2);
    }
}
