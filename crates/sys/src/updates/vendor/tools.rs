//! Official command line tools of Dell, Lenovo and HP: report parsers, exit codes, arguments.
//! BIOS and firmware are left out of every install call.
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use roxmltree::{Document, Node};
use serde_json::Value;

#[derive(Debug, Default, Clone)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub version: String,
    /// Category and type as reported.
    pub category: String,
}

pub fn is_firmware(category: &str, name: &str) -> bool {
    static R: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\bbios\b|\buefi\b|system firmware|\bfirmware\b|\bec firmware\b").expect("static")
    });
    R.is_match(&format!("{category} {name}"))
}

/// Ids travel between processes: letters, digits, dot, dash, underscore.
fn clean_id(id: &str, name: &str) -> String {
    let source = if id.is_empty() { name } else { id };
    let mut out = String::new();
    for c in source.chars().take(100) {
        if c.is_ascii_alphanumeric() || c == '.' || c == '_' {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

/// Text of the first matching child element or attribute.
fn field(node: Node, names: &[&str]) -> String {
    for n in names {
        let child = node
            .children()
            .filter(|c| c.is_element() && c.tag_name().name().eq_ignore_ascii_case(n))
            .find_map(|c| c.text().map(str::trim).filter(|t| !t.is_empty()));
        if let Some(t) = child {
            return t.to_string();
        }
        if let Some(a) = node.attributes().find(|a| a.name().eq_ignore_ascii_case(n) && !a.value().is_empty()) {
            return a.value().trim().to_string();
        }
    }
    String::new()
}

/// DCUApplicableUpdates.xml; any <update> element at any depth.
pub fn parse_dell(xml: &str) -> Vec<Entry> {
    let Ok(doc) = Document::parse(xml.trim_start_matches('\u{feff}').trim()) else { return Vec::new() };
    doc.descendants()
        .filter(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("update"))
        .filter_map(|u| {
            let name = field(u, &["name", "title"]);
            if name.is_empty() {
                return None;
            }
            let id = clean_id(&field(u, &["release", "releaseid", "id", "packageid"]), &name);
            let category = format!(
                "{} {}",
                field(u, &["category", "devicecategory"]),
                field(u, &["type", "updatetype"])
            );
            Some(Entry { id, version: field(u, &["version", "vendorversion"]), category: category.trim().into(), name })
        })
        .collect()
}

/// HP Image Assistant report, JSON or XML.
pub fn parse_hp(text: &str) -> Vec<Entry> {
    let t = text.trim_start_matches('\u{feff}').trim();
    let entry = |name: String, id: String, version: String, category: String| {
        (!name.is_empty()).then(|| Entry { id: clean_id(&id, &name), name, version, category })
    };
    if t.starts_with(['{', '[']) {
        let Ok(data) = serde_json::from_str::<Value>(t) else { return Vec::new() };
        let records = match &data {
            Value::Array(a) => a.clone(),
            _ => {
                let root = data.get("HPIA").unwrap_or(&data);
                match root.get("Recommendations") {
                    Some(Value::Array(a)) => a.clone(),
                    Some(o @ Value::Object(_)) => vec![o.clone()],
                    _ => Vec::new(),
                }
            }
        };
        let get = |r: &Value, keys: &[&str]| {
            keys.iter()
                .filter_map(|k| r.get(*k).and_then(Value::as_str))
                .find(|s| !s.is_empty())
                .unwrap_or("")
                .to_string()
        };
        return records
            .iter()
            .filter_map(|r| {
                entry(
                    get(r, &["Name", "Title"]),
                    get(r, &["SoftPaqId", "Id"]),
                    get(r, &["Version"]),
                    get(r, &["Category", "Type", "TargetComponent"]),
                )
            })
            .collect();
    }
    let Ok(doc) = Document::parse(t) else { return Vec::new() };
    doc.descendants()
        .filter(|n| n.is_element() && matches!(n.tag_name().name(), "Recommendation" | "Solution"))
        .filter_map(|n| {
            entry(
                field(n, &["Name", "Title"]),
                field(n, &["SoftPaqId", "Id"]),
                field(n, &["Version"]),
                field(n, &["Category", "Type", "TargetComponent"]),
            )
        })
        .collect()
}

/// Entries that the HP install call (drivers only) covers, plus firmware for its manual rows.
pub fn hp_batch_entry(e: &Entry) -> bool {
    is_firmware(&e.category, &e.name) || e.category.to_lowercase().contains("driver")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Ok,
    Reboot,
    NoUpdates,
    NoAdmin,
    Busy,
    Failed(i32),
}

pub fn dell_exit(code: i32) -> Exit {
    match code {
        0 => Exit::Ok,
        1 | 5 => Exit::Reboot,
        500 => Exit::NoUpdates,
        4 => Exit::NoAdmin,
        6 => Exit::Busy,
        c => Exit::Failed(c),
    }
}

pub fn hp_exit(code: i32) -> Exit {
    match code {
        0 => Exit::Ok,
        256 | 257 => Exit::NoUpdates,
        3010 => Exit::Reboot,
        c => Exit::Failed(c),
    }
}

pub fn lenovo_exit(code: i32) -> Exit {
    match code {
        0 => Exit::Ok,
        3010 => Exit::Reboot,
        c => Exit::Failed(c),
    }
}

fn joined(flag: &str, dir: &Path) -> String {
    format!("{flag}{}", dir.display())
}

pub fn dell_scan_args(dir: &Path) -> Vec<String> {
    vec!["/scan".into(), "-silent".into(), joined("-report=", dir), joined("-outputLog=", &dir.join("scan.log"))]
}

/// `bios` and `firmware` are deliberately missing from the update types.
pub fn dell_apply_args(dir: &Path) -> Vec<String> {
    vec![
        "/applyUpdates".into(),
        "-silent".into(),
        "-reboot=disable".into(),
        joined("-outputLog=", &dir.join("apply.log")),
        "-updateType=driver,application,others".into(),
    ]
}

/// Package types: 1 application, 2 driver (3 BIOS and 4 firmware are left out).
pub fn lenovo_apply_args() -> Vec<String> {
    ["/CM", "-search", "R", "-action", "INSTALL", "-packagetypes", "1,2", "-noicon", "-nolicense"]
        .map(String::from)
        .to_vec()
}

pub fn hp_args(dir: &Path, install: bool) -> Vec<String> {
    let mut a: Vec<String> = if install {
        ["/Operation:Analyze", "/Action:Install", "/Category:Drivers", "/Selection:All", "/Silent", "/AutoCleanup"]
            .map(String::from)
            .to_vec()
    } else {
        ["/Operation:Analyze", "/Action:List", "/Category:All", "/Silent"].map(String::from).to_vec()
    };
    a.push(joined("/ReportFolder:", dir));
    a.push(joined("/SoftpaqDownloadFolder:", dir));
    a
}

/// The report file HPIA / DCU wrote below `dir`; `prefer` picks among several.
pub fn find_report(dir: &Path, extensions: &[&str], prefer: &str) -> Option<PathBuf> {
    let files: Vec<PathBuf> = walkdir::WalkDir::new(dir)
        .sort_by_file_name()
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .filter(|p| extensions.iter().any(|x| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(x))))
        .collect();
    let preferred = files.iter().find(|p| p.to_string_lossy().to_lowercase().contains(prefer));
    preferred.or_else(|| files.first()).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DELL: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<updates>
  <update><release>ABC12</release><name>Dell Wireless Driver</name><version>22.1.0</version><type>Driver</type><category>Network</category></update>
  <update><release>XYZ99</release><name>Dell Precision BIOS 1.9.0</name><version>1.9.0</version><type>BIOS</type><category>BIOS</category></update>
  <update><name>Dell Command Update</name><version>5.4</version><category>Application</category></update>
</updates>"#;

    #[test]
    fn dell_report() {
        let e = parse_dell(DELL);
        assert_eq!(e.len(), 3);
        assert_eq!((e[0].id.as_str(), e[0].version.as_str()), ("ABC12", "22.1.0"));
        assert!(e[0].category.starts_with("Network"));
        assert_eq!(e[2].id, "Dell-Command-Update");
        assert!(!is_firmware(&e[0].category, &e[0].name));
        assert!(is_firmware(&e[1].category, &e[1].name));
        assert!(parse_dell("not xml").is_empty() && parse_dell("").is_empty());
    }

    #[test]
    fn hp_report() {
        let json = r#"{"HPIA":{"Recommendations":[{"SoftPaqId":"sp111111","Name":"HP Audio Driver","Version":"6.0.1","Category":"Driver"},{"SoftPaqId":"sp222222","Name":"HP System BIOS","Version":"01.05.00","Category":"BIOS"}]}}"#;
        let e = parse_hp(json);
        assert_eq!(e.len(), 2);
        assert_eq!((e[0].id.as_str(), e[0].version.as_str()), ("sp111111", "6.0.1"));
        assert!(is_firmware(&e[1].category, &e[1].name));
        assert_eq!(parse_hp(r#"{"HPIA":{"Recommendations":{"SoftPaqId":"sp1","Name":"X"}}}"#).len(), 1);
        assert!(parse_hp(r#"{"HPIA":{}}"#).is_empty() && parse_hp("{bad").is_empty());
        let xml = "<HPIA><Recommendations><Recommendation><SoftPaqId>sp3</SoftPaqId><Name>HP Chipset</Name></Recommendation></Recommendations></HPIA>";
        assert_eq!(parse_hp(xml)[0].id, "sp3");
        assert!(hp_batch_entry(&e[0]) && hp_batch_entry(&e[1]));
        assert!(!hp_batch_entry(&Entry { category: "Software".into(), name: "HP App".into(), ..Default::default() }));
        assert_eq!(parse_hp(r#"[{"Name":"a|\"b"}]"#)[0].id, "a-b");
    }

    #[test]
    fn exit_codes() {
        assert_eq!(dell_exit(0), Exit::Ok);
        assert_eq!(dell_exit(1), Exit::Reboot);
        assert_eq!(dell_exit(500), Exit::NoUpdates);
        assert_eq!(dell_exit(4), Exit::NoAdmin);
        assert_eq!(dell_exit(1002), Exit::Failed(1002));
        assert_eq!(hp_exit(256), Exit::NoUpdates);
        assert_eq!(hp_exit(3010), Exit::Reboot);
        assert_eq!(lenovo_exit(3010), Exit::Reboot);
    }

    #[test]
    fn install_arguments_leave_out_bios_and_firmware() {
        let dir = Path::new(r"C:\x");
        for args in [dell_apply_args(dir), lenovo_apply_args(), hp_args(dir, true)] {
            let joined = args.join(" ").to_lowercase();
            assert!(!joined.contains("bios") && !joined.contains("firmware"), "{joined}");
        }
        assert!(lenovo_apply_args().contains(&"1,2".to_string()));
    }
}
