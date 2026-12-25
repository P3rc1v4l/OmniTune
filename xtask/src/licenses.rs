//! Writes THIRD_PARTY_LICENSES.txt from the licence files of all crates shipped in OmniTune.exe.
//! Run after changing dependencies.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use crate::root;

fn licence_file(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    ["LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE", "OFL", "UFL"].iter().any(|p| name.starts_with(p))
        || name.ends_with("OFL.TXT")
        || name.ends_with("UFL.TXT")
}

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, out);
        } else if licence_file(&entry.file_name().to_string_lossy()) {
            out.push(path);
        }
    }
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

pub fn run() -> Result<(), String> {
    let out = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args(["metadata", "--format-version", "1", "--filter-platform", "x86_64-pc-windows-msvc"])
        .current_dir(root())
        .output()
        .map_err(|e| e.to_string())?;
    let meta: Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    let packages: HashMap<&str, &Value> = list(&meta["packages"]).iter().map(|p| (text(&p["id"]), p)).collect();
    let nodes: HashMap<&str, &Value> = list(&meta["resolve"]["nodes"]).iter().map(|n| (text(&n["id"]), n)).collect();
    let members: HashSet<&str> = list(&meta["workspace_members"]).iter().map(text).collect();

    // Everything the program reaches through normal dependencies (no build or dev tools).
    let mut todo: Vec<&str> =
        members.iter().copied().filter(|id| packages.get(id).is_some_and(|p| p["name"] != "xtask")).collect();
    let mut seen = HashSet::new();
    while let Some(current) = todo.pop() {
        if !seen.insert(current) {
            continue;
        }
        let deps = nodes.get(current).map_or(&[] as &[Value], |n| list(&n["deps"]));
        todo.extend(
            deps.iter()
                .filter(|d| list(&d["dep_kinds"]).iter().any(|k| k["kind"].is_null()))
                .map(|d| text(&d["pkg"])),
        );
    }
    let mut shipped: Vec<&Value> =
        seen.iter().filter(|id| !members.contains(**id)).filter_map(|id| packages.get(id).copied()).collect();
    shipped.sort_by_key(|p| (text(&p["name"]), text(&p["version"])));

    let mut texts: HashMap<String, Vec<String>> = HashMap::new();
    let mut lines = vec!["OmniTune uses the following open source components.".to_string(), String::new()];
    for p in &shipped {
        let label = format!("{} {}", text(&p["name"]), text(&p["version"]));
        let authors: Vec<&str> = list(&p["authors"]).iter().map(text).collect();
        let licence = p["license"].as_str().unwrap_or("see licence text");
        let by = if authors.is_empty() { String::new() } else { format!(" ({})", authors.join(", ")) };
        lines.push(format!("- {label}: {licence}{by}"));
        let mut found = Vec::new();
        files(Path::new(text(&p["manifest_path"])).parent().ok_or("manifest without folder")?, &mut found);
        found.sort_by_key(|f| f.to_string_lossy().to_ascii_lowercase());
        for file in found {
            let content = String::from_utf8_lossy(&fs::read(&file).map_err(|e| e.to_string())?)
                .replace("\r\n", "\n")
                .trim()
                .to_string();
            let users = texts.entry(content).or_default();
            if !users.contains(&label) {
                users.push(label.clone());
            }
        }
    }
    let ordered: BTreeMap<(Vec<String>, String), ()> =
        texts.into_iter().map(|(content, users)| ((users, content), ())).collect();
    for (users, content) in ordered.keys() {
        let rule = "=".repeat(78);
        lines.extend([String::new(), rule.clone(), format!("Applies to: {}", users.join(", ")), rule, String::new(), content.clone()]);
    }
    fs::write(root().join("THIRD_PARTY_LICENSES.txt"), lines.join("\n") + "\n").map_err(|e| e.to_string())?;
    println!("{} crates, {} licence texts", shipped.len(), ordered.len());
    Ok(())
}
