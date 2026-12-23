//! Chocolatey, only from its default folder in ProgramData.
use std::path::PathBuf;
use std::time::Duration;

use omni_core::job::Source;
use omni_core::settings::MachineSettings;
use omni_core::util::valid_package_id;
use omni_core::{Cancel, Ctx, Status, Text, t};

use super::{Candidate, Run, Scanned, trust, winget};
use crate::programs::common;
use crate::{paths, proc};

struct Package {
    id: String,
    from: String,
    to: String,
}

/// `choco outdated -r`: `name|current|available|pinned`.
fn parse_outdated<S: AsRef<str>>(lines: &[S]) -> Vec<Package> {
    lines
        .iter()
        .filter_map(|line| {
            let parts: Vec<&str> = line.as_ref().trim().split('|').collect();
            match parts[..] {
                [id, from, to, pinned, ..]
                    if pinned.eq_ignore_ascii_case("false") && valid_package_id(id) =>
                {
                    Some(Package { id: id.into(), from: from.into(), to: to.into() })
                }
                _ => None,
            }
        })
        .collect()
}

/// `Ok(None)`: not installed. ProgramData lets normal users create folders, so everything on the
/// way to choco.exe has to be owned by the system or the administrators.
fn exe() -> Result<Option<PathBuf>, Text> {
    let root = paths::program_data().join("chocolatey");
    let exe = root.join("bin").join("choco.exe");
    if !exe.is_file() {
        return Ok(None);
    }
    // choco also loads settings, scripts and packages from the folders next to it.
    let protected_folders = ["config", "helpers", "extensions", "lib"]
        .iter()
        .map(|d| root.join(d))
        .filter(|d| d.exists())
        .all(|d| !common::writable_by_users(&d));
    let shim = root.join("choco.exe");
    if [&root, &root.join("bin"), &exe].iter().all(|p| trust::admin_owned(p))
        && !common::user_writable(&exe)
        && (!shim.is_file() || !common::user_writable(&shim))
        && protected_folders
    {
        Ok(Some(exe))
    } else {
        Err(t!(
            "übersprungen: Normale Benutzer können den Chocolatey-Ordner verändern",
            "skipped: normal users can change the Chocolatey folder"
        ))
    }
}

fn outdated(exe: &std::path::Path, cancel: &Cancel) -> Result<Vec<Package>, Text> {
    let args = ["outdated", "-r", "--ignore-unfound", "--ignore-pinned", "--no-color"];
    let out = proc::run(exe, &args, Duration::from_secs(900), cancel, |_| {})
        .map_err(|e| t!("choco startet nicht: {e}", "choco does not start: {e}"))?;
    let list = parse_outdated(&out.lines);
    // 2 = outdated packages found (enhanced exit codes)
    if list.is_empty() && !matches!(out.code, 0 | 2) {
        let line = out.last_line().to_string();
        return Err(t!("Abfrage fehlgeschlagen: {line}", "query failed: {line}"));
    }
    Ok(list)
}

pub(super) fn scan(ctx: &Ctx, _settings: &MachineSettings) -> Scanned {
    let Some(exe) = exe()? else { return Ok(Vec::new()) };
    Ok(outdated(&exe, &ctx.cancel)?
        .into_iter()
        .map(|p| {
            let priority = winget::package_priority(&p.id, &p.from, &p.to);
            let mut c = Candidate::new(Source::Chocolatey, &p.id, Text::raw(&p.id), priority);
            c.from = p.from;
            c.to = p.to;
            c
        })
        .collect())
}

pub(super) fn apply(run: &mut Run<'_>, ids: &[String]) {
    let list = match exe() {
        Ok(Some(exe)) => outdated(&exe, &run.ctx.cancel).map(|l| (exe, l)),
        Ok(None) => Err(t!("Chocolatey ist nicht installiert", "Chocolatey is not installed")),
        Err(e) => Err(e),
    };
    let (exe, list) = match list {
        Ok(found) => found,
        Err(e) => {
            run.fail_all(ids, Status::Failed, e);
            return;
        }
    };
    let mut ordered: Vec<&String> = ids.iter().collect();
    ordered.sort_by_key(|id| id.as_str() != "chocolatey");
    for id in ordered {
        let Some(package) = list.iter().find(|p| &p.id == id) else {
            run.gone(id);
            continue;
        };
        let title = Text::raw(&package.id);
        if !run.begin(&title) {
            continue;
        }
        let args = ["upgrade", &package.id, "-y", "-r", "--no-progress", "--no-color"];
        let timeout = Duration::from_secs(3600);
        match proc::run(&exe, &args, timeout, &Cancel::default(), |_| {}) {
            Ok(out) if out.timed_out => {
                run.finish(title, Status::Failed, t!("Zeitüberschreitung", "timed out"));
            }
            Ok(out) => match out.code {
                0 => run.finish(title, Status::Done, t!("aktualisiert", "updated")),
                1641 | 3010 => run.finish(
                    title,
                    Status::DoneRebootRequired,
                    t!("aktualisiert, Neustart nötig", "updated, restart required"),
                ),
                code => run.finish(title, Status::Failed, t!("Fehler {code}", "error {code}")),
            },
            Err(e) => run.finish(title, Status::Failed, Text::raw(e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outdated_lines() {
        let list = parse_outdated(&[
            "Chocolatey v2.7.3",
            "chocolatey|2.7.3|2.7.4|false",
            "git|2.50.0|2.51.0|true",
            "--evil|1|2|false",
            "vlc|3.0.20|3.0.21|false",
        ]);
        let ids: Vec<&str> = list.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["chocolatey", "vlc"]);
        assert_eq!(list[1].to, "3.0.21");
    }
}
