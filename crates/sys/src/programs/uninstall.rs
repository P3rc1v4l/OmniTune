//! Uninstall plan and execution. The plan decides per entry what may run and with which rights.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use omni_core::{Ctx, Level, Report, Status, Text, t};

use super::apps::{self, App, Origin};
use super::common::{self, Exit};

const TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// Interpreters and script hosts are not accepted as uninstallers.
const HOSTS: &[&str] = &[
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "wscript.exe",
    "cscript.exe",
    "mshta.exe",
    "regsvr32.exe",
    "rundll32.exe",
    "wmic.exe",
    "bash.exe",
    "msiexec.exe",
    "explorer.exe",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Winget(String),
    Msi(String),
    /// A registered command, possibly with silent switches added.
    Command {
        exe: PathBuf,
        args: String,
        silent: bool,
    },
    Appx(String),
}

impl Step {
    pub(crate) fn label(&self) -> Text {
        match self {
            Self::Winget(id) => Text::raw(format!("winget uninstall {id}")),
            Self::Msi(code) => Text::raw(format!("msiexec /x {code}")),
            Self::Command { silent: true, .. } => {
                t!("stilles Deinstallationsprogramm", "silent uninstaller")
            }
            Self::Command { silent: false, .. } => {
                t!("Deinstallationsassistent des Herstellers", "vendor uninstall wizard")
            }
            Self::Appx(_) => t!("App-Paket entfernen", "remove app package"),
        }
    }
}

pub(crate) struct Plan {
    pub steps: Vec<Step>,
    /// Run the steps as the normal interactive user although this process is elevated.
    pub as_user: bool,
    /// Something was left out because a user could tamper with it.
    pub blocked: bool,
}

/// Silent switches, only when the installer technology is positively identified.
pub(crate) fn silent_switches(exe: &Path) -> Option<&'static str> {
    let leaf = exe.file_name()?.to_str()?.to_ascii_lowercase();
    // Inno Setup names its uninstaller unins000.exe.
    if leaf
        .strip_prefix("unins")
        .and_then(|s| s.strip_suffix(".exe"))
        .is_some_and(|n| n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return Some("/VERYSILENT /SUPPRESSMSGBOXES /NORESTART");
    }
    let mut head = Vec::new();
    std::io::Read::read_to_end(
        &mut std::io::Read::take(std::fs::File::open(exe).ok()?, 1 << 20),
        &mut head,
    )
    .ok()?;
    head.windows(12).any(|w| w == b"NullsoftInst").then_some("/S")
}

/// `None` for interpreters, relative, missing or non executable paths.
fn command(line: &str) -> Option<(PathBuf, String)> {
    let (exe, args) = common::split_command(line);
    let exe = common::normalize(&exe)?;
    let leaf = exe.file_name()?.to_str()?.to_ascii_lowercase();
    let executable = leaf.ends_with(".exe") || leaf.ends_with(".com");
    (executable && !HOSTS.contains(&leaf.as_str()) && exe.is_file()).then_some((exe, args))
}

fn is_msiexec(line: &str) -> bool {
    line.to_ascii_lowercase().contains("msiexec")
}

/// `elevated`: this process has administrator rights. `writable`: a normal user can tamper with a file.
pub(crate) fn plan(app: &App, elevated: bool, writable: &dyn Fn(&Path) -> bool) -> Plan {
    let mut p = Plan { steps: Vec::new(), as_user: elevated && app.user_scope(), blocked: false };
    if let Origin::Store { full, .. } = &app.origin {
        p.as_user = false;
        p.steps.push(Step::Appx(full.clone()));
        return p;
    }
    // Elevated machine entries: a registered program a user can replace must not run.
    let guard = elevated && !app.user_scope();
    let lines =
        [&app.quiet, &app.uninstall].into_iter().filter(|l| !l.is_empty() && !is_msiexec(l));
    let tainted = guard && lines.clone().any(|l| command(l).is_none_or(|(exe, _)| writable(&exe)));
    // winget starts the registered uninstaller itself, so it follows the same rule.
    if let Some(id) = app.winget.as_ref().filter(|id| omni_core::util::valid_package_id(id)) {
        if tainted { p.blocked = true } else { p.steps.push(Step::Winget(id.clone())) }
    }
    if !app.product_code.is_empty() {
        p.steps.push(Step::Msi(app.product_code.clone()));
    }
    for (line, quiet) in [(&app.quiet, true), (&app.uninstall, false)] {
        if line.is_empty() || is_msiexec(line) {
            continue;
        }
        let Some((exe, args)) = command(line) else {
            p.blocked = true;
            continue;
        };
        if guard && writable(&exe) {
            p.blocked = true;
            continue;
        }
        if !quiet
            && app.quiet.is_empty()
            && let Some(switches) = silent_switches(&exe)
        {
            let args = format!("{args} {switches}").trim().to_string();
            p.steps.push(Step::Command { exe: exe.clone(), args, silent: true });
        }
        p.steps.push(Step::Command { exe, args, silent: quiet });
    }
    p
}

struct ExitInfo {
    ok: bool,
    reboot: bool,
}

/// msiexec: 0 ok, 1605 not installed, 1641/3010 restart. winget: 0x8A150109 restart.
fn exit_info(code: i32) -> ExitInfo {
    let reboot = matches!(code, 1641 | 3010 | -1_978_334_967);
    ExitInfo { ok: code == 0 || reboot || code == 1605, reboot }
}

fn present(app: &App) -> bool {
    match &app.origin {
        Origin::Registry { hive, key } => hive.root.open(format!(r"{}\{key}", hive.path)).is_ok(),
        Origin::Store { full, .. } => {
            let _com = common::Com::init();
            apps::packages().map_or(true, |list| {
                list.iter().any(|p| {
                    p.Id().and_then(|i| i.FullName()).is_ok_and(|n| n == full.as_str())
                })
            })
        }
    }
}

/// Uninstallers often finish asynchronously; poll before judging.
fn wait_gone(app: &App, limit: Duration) -> bool {
    let end = Instant::now() + limit;
    loop {
        if !present(app) {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn run_step(app: &App, step: &Step, as_user: bool) -> Result<Exit, Text> {
    let run = |exe: &Path, args: &str| {
        let result = if as_user {
            common::run_as_shell_user(exe, args, TIMEOUT)
        } else {
            let list = common::split_args(args);
            common::run_direct(exe, &list.iter().map(String::as_str).collect::<Vec<_>>(), TIMEOUT)
        };
        result.map_err(|e| common::text_of(&e))
    };
    match step {
        Step::Winget(id) => {
            let exe = if as_user {
                Some(crate::paths::user_winget()).filter(|p| p.exists() || p.is_symlink())
            } else {
                apps::winget_path()
            }
            .ok_or_else(|| t!("winget ist nicht verfügbar", "winget is not available"))?;
            let scope = if app.user_scope() { "user" } else { "machine" };
            run(
                &exe,
                &format!(
                    "uninstall --id {id} --exact --silent --scope {scope} --accept-source-agreements --disable-interactivity"
                ),
            )
        }
        Step::Msi(code) => {
            run(&crate::paths::tool("msiexec.exe"), &format!("/x {code} /qn /norestart"))
        }
        Step::Command { exe, args, .. } => run(exe, args),
        Step::Appx(full) => {
            let _com = common::Com::init();
            let removed = apps::package_manager()
                .and_then(|m| m.RemovePackageAsync(&windows::core::HSTRING::from(full.as_str())))
                .and_then(|op| op.join())
                .map_err(|e| Text::raw(e.message()))?;
            let code = removed.ExtendedErrorCode().map_or(0, |c| c.0);
            Ok(Exit { code, timed_out: false })
        }
    }
}

/// Removes one app and records the outcome. `before` runs once right before the first step.
pub(crate) fn uninstall_app(
    ctx: &Ctx,
    report: &mut Report,
    app: &App,
    elevated: bool,
    wait: Duration,
    before: impl FnOnce(&App),
) {
    let title = Text::raw(app.name.clone());
    if let Some(reason) = app.protected {
        let why = reason.text();
        let message = Text::new(format!("Geschützt: {}", why.de), format!("Protected: {}", why.en));
        return report.push(title, Status::Skipped, message);
    }
    let plan = plan(app, elevated, &common::user_writable);
    let tampered = t!(
        "Das Deinstallationsprogramm liegt an einem Ort, den jeder Benutzer ändern kann, oder ist kein Programm. Es wird nicht mit Administratorrechten gestartet.",
        "The uninstaller is in a location any user can change, or is not a program. It is not started with administrator rights."
    );
    let Some(first) = plan.steps.first() else {
        let (status, message) = if plan.blocked {
            (Status::Failed, tampered)
        } else {
            (
                Status::Skipped,
                t!("Kein Deinstallationsprogramm eingetragen", "No uninstaller registered"),
            )
        };
        return report.push(title, status, message);
    };
    if ctx.dry_run {
        let how = first.label();
        let message = Text::new(format!("Methode: {}", how.de), format!("Method: {}", how.en));
        return report.push(title, Status::Planned, message);
    }
    if !present(app) {
        return report.push(
            title,
            Status::Skipped,
            t!("nicht mehr installiert", "no longer installed"),
        );
    }
    before(app);
    let mut last = t!("Keine Methode war erfolgreich", "No method succeeded");
    let mut reboot = false;
    for step in &plan.steps {
        // Nothing is running between the methods, so this is the safe point to cancel.
        if ctx.cancelled() {
            return report.push(title, Status::Cancelled, t!("abgebrochen", "cancelled"));
        }
        let (label, name) = (step.label(), &app.name);
        ctx.log(
            Level::Info,
            Text::new(format!("{name}: {}", label.de), format!("{name}: {}", label.en)),
        );
        let exit = match run_step(app, step, plan.as_user) {
            Ok(e) => e,
            Err(e) => {
                ctx.log(
                    Level::Warn,
                    Text::new(format!("{name}: {}", e.de), format!("{name}: {}", e.en)),
                );
                last = e;
                continue;
            }
        };
        if exit.timed_out {
            // It was not stopped; starting another method next to it would only do harm.
            return report.push(
                title,
                Status::Failed,
                t!(
                    "Das Deinstallationsprogramm läuft noch. Bitte dort abschließen und danach erneut prüfen.",
                    "The uninstaller is still running. Please finish it there, then scan again."
                ),
            );
        }
        let info = exit_info(exit.code);
        reboot |= info.reboot;
        let code = exit.code;
        // Silent and winget runs may hand over to a copy of themselves and return at once;
        // starting the wizard next to it must be the last resort.
        let detaching = matches!(step, Step::Winget(_) | Step::Command { silent: true, .. });
        if wait_gone(app, if info.ok && detaching { wait * 6 } else { wait }) {
            let status = if reboot { Status::DoneRebootRequired } else { Status::Done };
            let message =
                Text::new(format!("entfernt ({})", label.de), format!("removed ({})", label.en));
            return report.push(title, status, message);
        }
        last = if info.ok {
            t!("noch installiert", "still installed")
        } else {
            t!("Fehlercode {code}", "exit code {code}")
        };
        // The user cancelled the vendor wizard: do not start yet another uninstaller.
        if matches!(code, 1602 | 1223) {
            return report.push(
                title,
                Status::Cancelled,
                t!("im Assistenten abgebrochen", "cancelled in the wizard"),
            );
        }
    }
    report.push(title, Status::Failed, last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::programs::apps::Hive;
    use crate::programs::common::testutil::Sandbox;
    use windows_registry::CURRENT_USER;

    fn app(sandbox: &Sandbox, user: bool, uninstall: &str) -> App {
        let hive = Hive { tag: "t", root: CURRENT_USER, path: sandbox.key.clone(), user };
        let key = CURRENT_USER.create(format!(r"{}\App", sandbox.key)).unwrap();
        key.set_string("DisplayName", "OmniTest Tool").unwrap();
        key.set_string("UninstallString", uninstall).unwrap();
        apps::registry_apps(&[hive]).remove(0)
    }

    fn ping() -> String {
        format!("\"{}\" -n 1 127.0.0.1", crate::paths::tool("PING.EXE").display())
    }

    #[test]
    fn plan_order_and_trust() {
        let s = Sandbox::new("plan");
        let unins = s.dir.join("unins000.exe");
        std::fs::write(&unins, b"x").unwrap();
        let mut a = app(&s, false, &format!("\"{}\"", unins.display()));
        a.winget = Some("Acme.Tool".into());
        let trusted = plan(&a, true, &|_| false);
        assert!(!trusted.as_user && !trusted.blocked);
        assert!(matches!(trusted.steps[0], Step::Winget(_)));
        assert!(
            matches!(&trusted.steps[1], Step::Command { silent: true, args, .. } if args.starts_with("/VERYSILENT"))
        );
        assert!(matches!(trusted.steps[2], Step::Command { silent: false, .. }));
        // Machine entry pointing into a user writable place: nothing runs elevated, not even winget.
        let evil = plan(&a, true, &common::user_writable);
        assert!(evil.blocked && evil.steps.is_empty());
        // The same entry per user runs unelevated.
        let mut b = app(&s, true, &format!("\"{}\"", unins.display()));
        b.winget = Some("Acme.Tool".into());
        let user = plan(&b, true, &common::user_writable);
        assert!(user.as_user && !user.blocked && !user.steps.is_empty());
    }

    #[test]
    fn interpreters_are_refused_and_msi_uses_the_code() {
        let s = Sandbox::new("hosts");
        let cmd = crate::paths::tool("cmd.exe").display().to_string();
        let p = plan(&app(&s, true, &format!("{cmd} /c del x")), false, &|_| false);
        assert!(p.blocked && p.steps.is_empty());
        let mut a = app(&s, false, "MsiExec.exe /I{11111111-2222-3333-4444-555555555555}");
        a.product_code = "{11111111-2222-3333-4444-555555555555}".into();
        let p = plan(&a, true, &common::user_writable);
        assert_eq!(p.steps, [Step::Msi(a.product_code.clone())]);
    }

    #[test]
    fn dry_run_protected_and_missing() {
        let s = Sandbox::new("dry");
        let mut a = app(&s, true, &ping());
        let ctx = Ctx::new(|_| {}, Default::default(), true);
        let mut r = Report::default();
        uninstall_app(&ctx, &mut r, &a, false, Duration::ZERO, |_| panic!("dry run"));
        a.protected = Some(crate::programs::rules::Reason::Driver);
        uninstall_app(&Ctx::silent(), &mut r, &a, false, Duration::ZERO, |_| panic!("protected"));
        a.protected = None;
        CURRENT_USER.remove_tree(format!(r"{}\App", s.key)).unwrap();
        uninstall_app(&Ctx::silent(), &mut r, &a, false, Duration::ZERO, |_| panic!("missing"));
        let states: Vec<_> = r.outcomes.iter().map(|o| o.status).collect();
        assert_eq!(states, [Status::Planned, Status::Skipped, Status::Skipped]);
    }

    #[test]
    fn harmless_stand_in_uninstaller_is_verified() {
        // ping.exe plays the vendor uninstaller; the throwaway key disappears meanwhile.
        let s = Sandbox::new("run");
        let a = app(&s, true, &ping().replace("-n 1", "-n 3"));
        let key = format!(r"{}\App", s.key);
        let remover = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            CURRENT_USER.remove_tree(key).unwrap();
        });
        let mut r = Report::default();
        let mut started = false;
        uninstall_app(&Ctx::silent(), &mut r, &a, false, Duration::from_secs(10), |_| {
            started = true
        });
        remover.join().unwrap();
        assert!(started);
        assert_eq!(r.outcomes[0].status, Status::Done);
    }

    #[test]
    fn still_installed_is_a_failure() {
        let s = Sandbox::new("fail");
        let a = app(&s, true, &ping());
        let mut r = Report::default();
        uninstall_app(&Ctx::silent(), &mut r, &a, false, Duration::ZERO, |_| {});
        assert_eq!(r.outcomes[0].status, Status::Failed);
    }

    #[test]
    fn cancel_before_the_first_method() {
        let s = Sandbox::new("cancel");
        let a = app(&s, true, &ping());
        let ctx = Ctx::silent();
        ctx.cancel.cancel();
        let mut r = Report::default();
        uninstall_app(&ctx, &mut r, &a, false, Duration::ZERO, |_| {});
        assert_eq!(r.outcomes[0].status, Status::Cancelled);
    }
}
