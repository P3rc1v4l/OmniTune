//! "Optimise Windows settings": detect, apply, verify and exactly revert catalog tweaks.
mod catalog;
mod engine;
pub(crate) mod native;

use omni_core::{Action, Ctx, Item, Level, Report, ScanResult, Severity, Status, Text, t};

use catalog::{Needs, Op, Requires, Risk, Tweak};
use engine::{Env, Prior};

use crate::system::{self, restore};
use crate::store;
pub use native::foreign_scan_text;

fn windows_build(env: &Env) -> u32 {
    env.machine
        .key
        .open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .and_then(|k| k.get_string("CurrentBuildNumber"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

/// Hidden when the build, the hardware or a missing service/task rules the tweak out.
fn applicable(env: &Env, t: &Tweak, build: u32) -> bool {
    if build < t.min_build || build > t.max_build {
        return false;
    }
    let hardware = match t.requires {
        Requires::Nothing => true,
        Requires::ExistingValue => t.ops.first().is_some_and(|op| {
            matches!(engine::read(env, op), Ok(Prior::Reg { value: Some(_), .. }))
        }),
        Requires::Hibernation => native::can_hibernate(),
    };
    hardware
        && t.ops.iter().all(|op| match op {
            Op::Service { name, .. } => matches!(native::service_start(name), Ok(Some(_))),
            Op::TaskOff { folder, name } => matches!(native::task_enabled(folder, name), Ok(Some(_))),
            Op::HighPerformancePlan => native::has_high_performance() && !system::needs_balanced_plan(),
            _ => true,
        })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    On,
    Off,
    Partial,
    Unknown,
}

fn detect(env: &Env, t: &Tweak) -> State {
    let mut on = 0;
    for op in &t.ops {
        match engine::read(env, op) {
            Ok(s) => on += usize::from(engine::is_on(op, &s)),
            Err(_) => return State::Unknown,
        }
    }
    match on {
        0 => State::Off,
        n if n == t.ops.len() => State::On,
        _ => State::Partial,
    }
}

fn needs_text(needs: Needs) -> Option<Text> {
    match needs {
        Needs::Nothing => None,
        Needs::Explorer => Some(t!("Explorer neu starten", "Restart Explorer")),
        Needs::SignOut => Some(t!("Ab- und wieder anmelden", "Sign out and in again")),
        Needs::Restart => Some(t!("Windows neu starten", "Restart Windows")),
    }
}

/// `offered` is false for a tweak this system no longer qualifies for but that has stored state.
fn item(t: &Tweak, state: State, has_state: bool, can_revert: bool, offered: bool) -> Item {
    let (risk_tag, risk) = match t.risk {
        Risk::Low => (Severity::Good, t!("Geringes Risiko", "Low risk")),
        Risk::Medium => (Severity::Warn, t!("Mittleres Risiko", "Medium risk")),
    };
    let current = match state {
        State::On => t!("Angewendet", "Applied"),
        State::Off => t!("Nicht angewendet", "Not applied"),
        State::Partial => t!("Teilweise angewendet", "Partly applied"),
        State::Unknown => t!("Nicht lesbar", "Not readable"),
    };
    let mut details = vec![
        (t!("Erklärung", "Explanation"), t.explain.clone()),
        (t!("Nebenwirkungen", "Side effects"), t.side_effects.clone()),
        (t!("Risiko", "Risk"), risk.clone()),
        (t!("Zustand", "State"), current),
    ];
    if let Some(n) = needs_text(t.needs) {
        details.push((t!("Danach nötig", "Required afterwards"), n));
    }
    let mut actions = Vec::new();
    if state != State::On && offered {
        actions.push(Action::Apply);
    }
    if !offered || (state == State::On && can_revert) || (state == State::Partial && has_state) {
        actions.push(Action::Revert);
    }
    Item {
        id: t.id.into(),
        group: t.group.title(),
        title: t.title.clone(),
        subtitle: t.explain.clone(),
        details,
        tag: Some((risk_tag, risk)),
        selectable: state != State::Unknown && !actions.is_empty(),
        preselect: offered && t.recommended && t.risk == Risk::Low && matches!(state, State::Off | State::Partial),
        on: (state != State::Unknown).then_some(state == State::On),
        changed: has_state,
        actions,
        ..Item::default()
    }
}

/// Read only.
pub fn scan(ctx: &Ctx) -> ScanResult {
    let env = Env::system();
    let build = windows_build(&env);
    let mut result = ScanResult::default();
    for t in catalog::catalog() {
        if ctx.cancelled() {
            break;
        }
        let offered = applicable(&env, &t, build);
        let has_state = env.has_state(&t);
        // A newer build or changed hardware must not strand a stored original.
        if !offered && !has_state {
            continue;
        }
        let state = detect(&env, &t);
        result.items.push(item(&t, state, has_state, env.can_revert(&t), offered));
    }
    if env.user.is_none() {
        result.notes.push((
            Severity::Warn,
            t!(
                "Benutzereinstellungen nicht lesbar: angemeldeter Benutzer unbekannt.",
                "User settings not readable: signed-in user unknown."
            ),
        ));
    }
    result
}

fn run(ctx: &Ctx, ids: &[String], reverting: bool) -> Report {
    let env = Env::system();
    let build = windows_build(&env);
    let all = catalog::catalog();
    let mut report = Report::default();
    let mut needs = Vec::new();
    // One restore point for the whole batch, only when something is really going to change.
    let changes = !reverting
        && !ctx.dry_run
        && !ctx.cancelled()
        && all.iter().any(|t| ids.iter().any(|id| id == t.id) && applicable(&env, t, build) && detect(&env, t) != State::On);
    if changes && store::machine_settings().restore_point {
        restore_point(ctx, &mut report);
    }
    for (index, id) in ids.iter().enumerate() {
        let Some(tweak) = all.iter().find(|t| t.id == id) else {
            let shown: String = id.chars().take(80).collect();
            report.push(Text::raw(shown), Status::Failed, t!("Unbekannte Optimierung", "Unknown tweak"));
            continue;
        };
        let title = tweak.title.clone();
        if ctx.cancelled() {
            report.push(title, Status::Cancelled, t!("Abgebrochen", "Cancelled"));
            continue;
        }
        ctx.progress(index as f32 / ids.len() as f32, title.clone());
        if reverting && !env.can_revert(tweak) {
            report.push(title, Status::Skipped, t!("Entspricht bereits dem Windows-Standard", "Already the Windows default"));
            continue;
        }
        // Reverting is also offered for tweaks a newer build would hide.
        if !reverting && !applicable(&env, tweak, build) {
            report.push(title, Status::Skipped, t!("Auf diesem System nicht verfügbar", "Not available on this system"));
            continue;
        }
        if !reverting && detect(&env, tweak) == State::On {
            report.push(title, Status::Skipped, t!("Bereits angewendet", "Already applied"));
            continue;
        }
        if ctx.dry_run {
            let message = if reverting {
                t!("Würde zurückgenommen", "Would be reverted")
            } else {
                t!("Würde angewendet", "Would be applied")
            };
            report.push(title, Status::Planned, message);
            continue;
        }
        let done = if reverting { engine::revert(&env, tweak) } else { engine::apply(&env, tweak) };
        match done {
            Ok(()) => {
                let status = if tweak.needs == Needs::Restart { Status::DoneRebootRequired } else { Status::Done };
                let message = if reverting {
                    t!("Zurückgenommen", "Reverted")
                } else {
                    t!("Angewendet", "Applied")
                };
                ctx.log(Level::Ok, Text::new(format!("{}: erledigt", title.de), format!("{}: done", title.en)));
                if tweak.needs != Needs::Nothing && !needs.contains(&tweak.needs) {
                    needs.push(tweak.needs);
                }
                report.push(title, status, message);
            }
            Err(e) => {
                ctx.log(Level::Error, e.clone());
                report.push(title, Status::Failed, e);
            }
        }
    }
    for n in needs {
        if let Some(text) = needs_text(n) {
            ctx.log(Level::Warn, text);
        }
    }
    ctx.progress(1.0, t!("Fertig", "Done"));
    report
}

/// The tweaks still work without one: every previous value is stored by itself.
fn restore_point(ctx: &Ctx, report: &mut Report) {
    ctx.progress(None, t!("Wiederherstellungspunkt wird erstellt", "Creating restore point"));
    let (status, message) = restore::create();
    match status {
        Status::Done => report.push(t!("Wiederherstellungspunkt", "Restore point"), status, message),
        // A point of the last 24 hours exists, or Windows protection is off.
        _ => ctx.log(Level::Warn, message),
    }
}

pub fn revert_all(ctx: &Ctx) -> Report {
    let env = Env::system();
    let ids: Vec<String> = catalog::catalog().iter().filter(|t| env.has_state(t)).map(|t| t.id.to_string()).collect();
    if ids.is_empty() {
        let mut report = Report::default();
        report.push(
            t!("Alle Optimierungen zurücknehmen", "Revert all tweaks"),
            Status::Skipped,
            t!("Nichts zurückzunehmen", "Nothing to revert"),
        );
        return report;
    }
    revert(ctx, &ids)
}

pub fn apply(ctx: &Ctx, ids: &[String]) -> Report {
    run(ctx, ids, false)
}

pub fn revert(ctx: &Ctx, ids: &[String]) -> Report {
    run(ctx, ids, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_is_read_only_and_complete() {
        let result = scan(&Ctx::silent());
        assert!(result.items.len() > 40, "{}", result.items.len());
        for i in &result.items {
            assert!(!i.title.de.is_empty() && (i.on == Some(true) || !i.actions.is_empty()), "{}", i.id);
            assert!(!(i.preselect && i.on == Some(true)));
        }
    }

    #[test]
    fn dry_run_and_unknown_ids() {
        let ctx = Ctx::new(|_| {}, Default::default(), true);
        let r = apply(&ctx, &["explorer.file_extensions".into(), "nope".into()]);
        assert!(matches!(r.outcomes[0].status, Status::Planned | Status::Skipped));
        assert_eq!(r.outcomes[1].status, Status::Failed);
        assert_eq!(revert(&ctx, &["explorer.file_extensions".into()]).outcomes[0].status, Status::Planned);
        // Game Mode is on by default: without stored state there is nothing to revert.
        let game = revert(&ctx, &["performance.game_mode".into()]).outcomes[0].status;
        assert!(matches!(game, Status::Skipped | Status::Planned));
    }

    /// Changes Windows settings. Only on a throwaway machine (the CI runner):
    /// applies every offered tweak, takes it back and expects the same states as before.
    #[test]
    #[ignore = "changes Windows settings"]
    fn live_apply_and_revert_restores_everything() {
        if std::env::var_os("OMNI_LIVE_TESTS").is_none() {
            return;
        }
        let ctx = Ctx::silent();
        let states = || -> Vec<(String, Option<bool>)> {
            scan(&ctx).items.into_iter().map(|i| (i.id, i.on)).collect()
        };
        let before = states();
        let ids: Vec<String> =
            before.iter().filter(|(_, on)| *on != Some(true)).map(|(id, _)| id.clone()).collect();
        let applied = apply(&ctx, &ids);
        let failed_apply: Vec<_> =
            applied.outcomes.iter().filter(|o| o.status == Status::Failed).collect();
        let changed: Vec<String> = ids
            .iter()
            .zip(&applied.outcomes)
            .filter(|(_, o)| matches!(o.status, Status::Done | Status::DoneRebootRequired))
            .map(|(id, _)| id.clone())
            .collect();
        let during = states();
        let reverted = revert(&ctx, &changed);
        let after = states();
        assert!(failed_apply.is_empty(), "apply failed: {failed_apply:?}");
        for id in &changed {
            let on = during.iter().find(|(i, _)| i == id).and_then(|(_, on)| *on);
            assert_eq!(on, Some(true), "{id} does not read back as applied");
        }
        assert!(reverted.outcomes.iter().all(|o| o.status != Status::Failed), "{:?}", reverted.outcomes);
        assert_eq!(before, after);

        // The same again through "undo all".
        let some: Vec<String> = changed.iter().take(5).cloned().collect();
        apply(&ctx, &some);
        let undone = revert_all(&ctx);
        assert!(undone.outcomes.iter().all(|o| o.status != Status::Failed), "{:?}", undone.outcomes);
        assert_eq!(before, states());
        let left: Vec<String> = scan(&ctx).items.into_iter().filter(|i| i.changed).map(|i| i.id).collect();
        assert!(left.is_empty(), "still marked as changed: {left:?}");
    }

    #[test]
    fn every_catalog_op_can_be_located() {
        for t in catalog::catalog() {
            for op in &t.ops {
                if let Op::Reg(r) = op {
                    assert!(!r.key.starts_with('\\') && !r.key.ends_with('\\'), "{}", t.id);
                    assert!(r.hive == catalog::Hive::User || !r.key.starts_with("HK"), "{}", t.id);
                }
            }
        }
    }
}
