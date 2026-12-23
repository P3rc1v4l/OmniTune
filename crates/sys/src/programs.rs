//! Installed programs: list, uninstall, leftovers and reinstall.
pub(crate) mod common;

mod apps;
mod leftovers;
mod rules;
mod uninstall;

use std::path::{Path, PathBuf};
use std::time::Duration;

use omni_core::util::{format_bytes, valid_package_id};
use omni_core::{Action, Ctx, Item, Lang, Level, Report, ScanResult, Severity, Status, Text, t};

use self::apps::{App, Origin};
use self::leftovers::{Others, Places, Remover, Target};
use crate::optimize::native;
use crate::{paths, startup, store};

/// Registry, Store and winget ids, not yet deduplicated or sorted.
fn installed(ctx: &Ctx, notes: &mut Vec<(Severity, Text)>) -> Vec<App> {
    ctx.progress(None, t!("Installierte Programme werden gelesen", "Reading installed programs"));
    let mut list = apps::registry_apps(&apps::default_hives());
    ctx.progress(0.3, t!("Store-Apps werden gelesen", "Reading Store apps"));
    match apps::store_apps(&ctx.cancel) {
        Ok(store) => list.extend(store),
        Err(e) => {
            let m = e.message();
            notes.push((
                Severity::Warn,
                t!("Store-Apps nicht lesbar: {m}", "Cannot read Store apps: {m}"),
            ));
        }
    }
    // Deduplicate first: 32/64 bit twins would make the winget name ambiguous.
    let mut list = apps::without_duplicates(list);
    if !ctx.cancelled() {
        ctx.progress(0.7, t!("winget wird abgefragt", "Asking winget"));
        match apps::winget_rows(&ctx.cancel) {
            Some(rows) => apps::map_winget_ids(&mut list, &rows),
            None => notes.push((
                Severity::Neutral,
                t!("winget ist nicht verfügbar", "winget is not available"),
            )),
        }
    }
    list
}

/// Ids of the current user's registry and Store packages.
fn user_scope_id(id: &str) -> bool {
    id.split_once('|').is_some_and(|(tag, _)| ["hkcu", "hkcu32", "appx"].contains(&tag))
}

/// Checked before the lookup: the administrator's own list does not contain these entries.
fn wrong_account(id: &str) -> bool {
    user_scope_id(id) && native::foreign_account()
}

fn app_item(a: &App) -> Item {
    let store = matches!(a.origin, Origin::Store { .. });
    let group = if store {
        t!("Store-Apps", "Store apps")
    } else if a.user_scope() {
        t!("Programme (nur für dich)", "Programs (just for you)")
    } else {
        t!("Programme (alle Benutzer)", "Programs (all users)")
    };
    let mut details = Vec::new();
    let mut add = |label: Text, value: &str| {
        if !value.is_empty() {
            details.push((label, Text::raw(value)));
        }
    };
    add(t!("Hersteller", "Publisher"), &a.publisher);
    add(t!("Version", "Version"), &a.version);
    add(t!("Installiert am", "Installed on"), &a.installed);
    add(t!("Ordner", "Folder"), &a.location);
    add(t!("winget-Kennung", "winget id"), a.winget.as_deref().unwrap_or(""));
    if let Some(reason) = a.protected {
        details.push((t!("Geschützt", "Protected"), reason.text()));
    }
    let mut actions = Vec::new();
    if a.protected.is_none() {
        actions.push(Action::Uninstall);
    }
    if a.winget.is_some() && a.protected.is_none() {
        actions.push(Action::Reinstall);
    }
    Item {
        id: a.id.clone(),
        group,
        title: Text::raw(a.name.clone()),
        subtitle: Text::raw(a.publisher.clone()),
        details,
        tag: a.protected.map(|_| (Severity::Neutral, t!("geschützt", "protected"))),
        size: (a.size > 0).then_some(a.size),
        from: a.version.clone(),
        selectable: a.protected.is_none(),
        actions,
        ..Item::default()
    }
}

pub fn scan(ctx: &Ctx) -> ScanResult {
    let mut result = ScanResult::default();
    let mut list = installed(ctx, &mut result.notes);
    if native::foreign_account() {
        list.retain(|a| !a.user_scope());
        result.notes.push((Severity::Warn, native::foreign_scan_text()));
    }
    // System packages without a readable name are noise: nothing can be done with them.
    list.retain(|a| !(a.protected.is_some() && looks_like_guid(&a.name)));
    // Desktop programs first, then Store apps; inside a group removable before protected.
    list.sort_by_cached_key(|a| {
        let group = match a.origin {
            Origin::Store { .. } => 2,
            _ if a.user_scope() => 1,
            _ => 0,
        };
        (group, a.protected.is_some(), a.name.to_lowercase())
    });
    let total: u64 = list.iter().map(|a| a.size).sum();
    let count = list.len();
    let (de, en) = (format_bytes(total, Lang::De), format_bytes(total, Lang::En));
    ctx.log(
        Level::Info,
        Text::new(format!("{count} Programme, {de}"), format!("{count} programs, {en}")),
    );
    result.items = list.iter().map(app_item).collect();
    result
}

fn looks_like_guid(name: &str) -> bool {
    let name = name.trim_matches(['{', '}']);
    name.len() == 36
        && name.chars().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// Remembered before an uninstall, because the registry entry is gone afterwards.
fn snapshot_path(dir: &Path, id: &str) -> PathBuf {
    dir.join("uninstalled").join(format!("{}.json", common::hash(id)))
}

fn target(a: &App) -> Target {
    Target {
        id: a.id.clone(),
        name: a.name.clone(),
        publisher: a.publisher.clone(),
        location: a.location.clone(),
        winget: a.winget.clone(),
        user: a.user_scope(),
    }
}

fn save_snapshot(ctx: &Ctx, app: &App, elevated: bool) {
    let saved = if elevated {
        store::harden(&paths::machine_data()).and_then(|()| {
            store::write_json(&snapshot_path(&paths::machine_data(), &app.id), &target(app))
        })
    } else {
        store::write_json(&snapshot_path(&paths::user_data(), &app.id), &target(app))
    };
    if let Err(e) = saved {
        ctx.log(Level::Warn, Text::raw(format!("{}: {e}", app.name)));
    }
}

/// An elevated process never believes files a normal user can write.
fn load_snapshot(id: &str, elevated: bool) -> Option<Target> {
    let mut dirs = vec![paths::machine_data()];
    if !elevated {
        dirs.insert(0, paths::user_data());
    }
    dirs.iter()
        .map(|d| store::read_json::<Target>(&snapshot_path(d, id)))
        .find(|t| t.id == id && !t.name.is_empty())
}

pub fn uninstall(ctx: &Ctx, ids: &[String]) -> Report {
    let elevated = common::is_elevated();
    let mut report = Report::default();
    let list = installed(ctx, &mut Vec::new());
    for (n, id) in ids.iter().enumerate() {
        if ctx.cancelled() {
            report.push(Text::raw(id.clone()), Status::Cancelled, t!("abgebrochen", "cancelled"));
            continue;
        }
        if wrong_account(id) {
            report.push(Text::raw(id.clone()), Status::Skipped, native::foreign_text());
            continue;
        }
        let Some(app) = list.iter().find(|a| a.id == *id) else {
            report.push(
                Text::raw(id.clone()),
                Status::Skipped,
                t!("nicht installiert", "not installed"),
            );
            continue;
        };
        let name = &app.name;
        ctx.progress(
            n as f32 / ids.len() as f32,
            t!("{name} wird deinstalliert", "Uninstalling {name}"),
        );
        uninstall::uninstall_app(ctx, &mut report, app, elevated, Duration::from_secs(20), |a| {
            save_snapshot(ctx, a, elevated);
        });
    }
    report
}

pub fn reinstall(ctx: &Ctx, id: &str) -> Report {
    let elevated = common::is_elevated();
    let mut report = Report::default();
    if wrong_account(id) {
        report.push(Text::raw(id), Status::Skipped, native::foreign_text());
        return report;
    }
    let list = installed(ctx, &mut Vec::new());
    let current = list.iter().find(|a| a.id == id);
    let Some(t) = current.map(target).or_else(|| load_snapshot(id, elevated)) else {
        report.push(Text::raw(id), Status::Skipped, t!("unbekanntes Programm", "unknown program"));
        return report;
    };
    let title = Text::raw(t.name.clone());
    if current.is_some_and(|a| a.protected.is_some()) {
        report.push(title, Status::Skipped, t!("geschützt", "protected"));
        return report;
    }
    let Some(package) = t.winget.filter(|p| valid_package_id(p)) else {
        report.push(
            title,
            Status::Skipped,
            t!("keine winget-Kennung bekannt", "no winget id known"),
        );
        return report;
    };
    if ctx.dry_run {
        report.push(title, Status::Planned, Text::raw(format!("winget install {package}")));
        return report;
    }
    let Some(winget) = apps::winget_path() else {
        report.push(
            title,
            Status::Failed,
            t!("winget ist nicht verfügbar", "winget is not available"),
        );
        return report;
    };
    let scope = if t.user { "user" } else { "machine" };
    let mut args = vec![
        "install",
        "--id",
        &package,
        "--exact",
        "--silent",
        "--scope",
        scope,
        "--accept-package-agreements",
        "--accept-source-agreements",
        "--disable-interactivity",
    ];
    if current.is_some() {
        args.push("--force");
    }
    let name = &t.name;
    ctx.progress(None, t!("{name} wird installiert", "Installing {name}"));
    let timeout = Duration::from_secs(60 * 60);
    // Per user packages are installed with the user's own rights.
    let start = |args: &[&str]| {
        if t.user && elevated {
            common::run_as_shell_user(&paths::user_winget(), &args.join(" "), timeout)
        } else {
            common::run_direct(&winget, args, timeout)
        }
    };
    let mut exit = start(&args);
    // 0x8A150010: no applicable installer. Some manifests declare no scope at all.
    if exit.as_ref().is_ok_and(|e| e.code == -1_978_335_216)
        && let Some(i) = args.iter().position(|a| *a == "--scope")
    {
        args.drain(i..i + 2);
        exit = start(&args);
    }
    match exit {
        Ok(e) if e.timed_out => {
            report.push(title, Status::Failed, t!("Zeitüberschreitung", "Timed out"))
        }
        Ok(e) if e.code == 0 => report.push(title, Status::Done, t!("installiert", "installed")),
        // 0x8A150109: a restart finishes the installation.
        Ok(e) if e.code == -1_978_334_967 => {
            report.push(
                title,
                Status::DoneRebootRequired,
                t!("installiert, Neustart nötig", "installed, restart required"),
            );
        }
        Ok(e) => {
            let code = format!("0x{:08X}", e.code);
            report.push(title, Status::Failed, t!("winget-Fehler {code}", "winget error {code}"));
        }
        Err(e) => report.push(title, Status::Failed, common::text_of(&e)),
    }
    report
}

/// The leftover candidates of an app that is no longer installed.
fn candidates(
    ctx: &Ctx,
    app_id: &str,
    elevated: bool,
    places: &Places,
) -> Result<Vec<leftovers::Leftover>, Text> {
    // The programs of the signed-in user are invisible then: "used by another one" is unknown.
    if native::foreign_account() {
        return Err(native::foreign_text());
    }
    let mut list = apps::registry_apps(&apps::default_hives());
    match apps::store_apps(&ctx.cancel) {
        Ok(store) => list.extend(store),
        // Without the full list "used by another program" cannot be judged.
        Err(e) => return Err(Text::raw(e.message())),
    }
    if list.iter().any(|a| a.id == app_id) {
        return Err(t!("Das Programm ist noch installiert.", "The program is still installed."));
    }
    let Some(target) = load_snapshot(app_id, elevated) else {
        return Err(t!(
            "Zu diesem Programm ist nichts gespeichert (nicht mit OmniTune deinstalliert).",
            "Nothing is recorded for this program (not uninstalled with OmniTune)."
        ));
    };
    let services = leftovers::service_paths();
    // As above: without the scheduled tasks nothing can be judged.
    let started = startup::commands().map_err(|e| Text::raw(e.message()))?;
    let commands = services.iter().chain(&started).flat_map(|c| common::command_files(c));
    let used = leftovers::parents(list.iter().flat_map(App::files).chain(commands));
    let others = Others {
        names: list.iter().map(|a| a.name.clone()).collect(),
        locations: list.iter().filter_map(|a| common::normalize(&a.location)).collect(),
        used,
        services,
    };
    Ok(leftovers::find(&target, places, &others, ctx))
}

/// Read only. Items are files, folders and registry keys left behind by `app_id`.
pub fn leftovers(ctx: &Ctx, app_id: &str) -> ScanResult {
    let places = Places::system();
    let mut result = ScanResult::default();
    match candidates(ctx, app_id, common::is_elevated(), &places) {
        Ok(found) => result.items = found.iter().map(|l| leftovers::item(l, &places)).collect(),
        Err(why) => result.notes.push((Severity::Neutral, why)),
    }
    result
}

pub fn remove_leftovers(ctx: &Ctx, app_id: &str, ids: &[String]) -> Report {
    let elevated = common::is_elevated();
    let places = Places::system();
    match candidates(ctx, app_id, elevated, &places) {
        Ok(found) => {
            let backups = || common::backup_dir(elevated);
            let remover = Remover { discard: &leftovers::recycle, backups: &backups };
            leftovers::remove(ctx, &found, ids, &places, &remover)
        }
        Err(why) => {
            let mut report = Report::default();
            report.push(t!("Reste entfernen", "Remove leftovers"), Status::Skipped, why);
            report
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read only scan of the real machine.
    #[test]
    fn real_scan_is_consistent() {
        let result = scan(&Ctx::silent());
        assert!(!result.items.is_empty());
        let mut ids = std::collections::HashSet::new();
        for i in &result.items {
            assert!(omni_core::util::valid_item_id(&i.id), "{}", i.id);
            assert!(ids.insert(i.id.clone()), "duplicate {}", i.id);
            let title = &i.title.de;
            if ["Redistributable", "WebView2", ".NET Runtime"].iter().any(|n| title.contains(n)) {
                assert!(!i.selectable, "{title}");
            }
        }
        let protected = result.items.iter().filter(|i| !i.selectable).count();
        println!("{} apps, {protected} protected, notes {:?}", result.items.len(), result.notes);
        for i in result.items.iter().filter(|i| i.selectable) {
            println!("  {} | {} | {}", i.group.de, i.title.de, i.actions.len());
        }
    }

    #[test]
    fn user_scope_ids_match_the_hives() {
        for h in apps::default_hives() {
            assert_eq!(user_scope_id(&format!("{}|x", h.tag)), h.user, "{}", h.tag);
        }
        assert!(user_scope_id("appx|Vendor.App_123"));
    }

    #[test]
    fn guid_names() {
        assert!(looks_like_guid("1527c705-839a-4832-9118-54d4Bd6a0c89"));
        assert!(looks_like_guid("{1527C705-839A-4832-9118-54D4BD6A0C89}"));
        assert!(!looks_like_guid("App-Installer"));
    }

    #[test]
    fn unknown_ids_change_nothing() {
        let id = "hklm|omnitune-does-not-exist".to_string();
        assert_eq!(
            uninstall(&Ctx::silent(), std::slice::from_ref(&id)).outcomes[0].status,
            Status::Skipped
        );
        assert_eq!(reinstall(&Ctx::silent(), &id).outcomes[0].status, Status::Skipped);
        assert!(leftovers(&Ctx::silent(), &id).items.is_empty());
    }
}
