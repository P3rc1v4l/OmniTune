//! Windows Update and Microsoft Update through the Windows Update Agent COM API.
use omni_core::job::Source;
use omni_core::settings::MachineSettings;
use omni_core::{Ctx, Level, Status, Text, t};
use windows::Win32::Foundation::VARIANT_BOOL;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::UpdateAgent::{
    IUpdate, IUpdate3, IUpdateCollection, IUpdateServiceManager2, IUpdateSession,
    IWindowsDriverUpdate, IWindowsDriverUpdate3, UpdateCollection, UpdateServiceManager, UpdateSession, orcSucceeded,
    orcSucceededWithErrors, ssOthers, utDriver,
};
use windows::core::{BSTR, Interface};

use super::{Candidate, Priority, Run, Scanned};

const MICROSOFT_UPDATE: &str = "7971f918-a847-4430-9279-4a52d1efe18d";

/// COM for the current thread, released again if this call initialised it.
pub(super) struct Com(bool);

impl Com {
    pub fn init() -> Self {
        // SAFETY: balanced by Drop when successful.
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: CoInitializeEx succeeded on this thread.
            unsafe { CoUninitialize() }
        }
    }
}

/// What the filter and priority rules look at.
#[derive(Clone, Debug, Default)]
struct Info {
    update_id: String,
    title: String,
    kb: String,
    categories: Vec<String>,
    severity: String,
    driver: bool,
    driver_class: String,
    driver_date: f64,
    browse_only: bool,
    user_input: bool,
}

/// Which updates are offered at all.
fn wanted(info: &Info, settings: &MachineSettings) -> bool {
    if info.user_input {
        return false;
    }
    let title = info.title.to_lowercase();
    if info.driver {
        // Windows Update must not replace the NVIDIA driver managed directly.
        let nvidia_managed = !settings.disabled_sources.contains(&Source::Nvidia);
        return !(nvidia_managed
            && info.driver_class.eq_ignore_ascii_case("display")
            && title.contains("nvidia"));
    }
    // No optional previews and feature upgrades.
    if info.browse_only
        || ["feature update", "funktionsupdate", "upgrade to windows", "preview"]
            .iter()
            .any(|w| title.contains(w))
    {
        return false;
    }
    // Definitions belong to the Defender source.
    let definitions = info.categories.iter().any(|c| c.to_lowercase().contains("definition"));
    !(definitions && !settings.disabled_sources.contains(&Source::Defender))
}

fn priority(info: &Info) -> Priority {
    if info.driver && info.browse_only {
        return Priority::Optional;
    }
    let security = !info.severity.is_empty()
        || info.categories.iter().any(|c| {
            let c = c.to_lowercase();
            ["security", "critical", "sicherheit", "kritisch"].iter().any(|w| c.contains(w))
        });
    if security { Priority::Critical } else { Priority::Important }
}

/// OLE automation date (days since 1899-12-30) as "YYYY-MM-DD".
fn ole_date(days: f64) -> Option<String> {
    if !(1.0..100_000.0).contains(&days) {
        return None;
    }
    // Civil-from-days with the epoch moved to 0000-03-01.
    let z = days as i64 - 25_569 + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

fn yes(v: windows::core::Result<VARIANT_BOOL>) -> bool {
    v.is_ok_and(|b| b.as_bool())
}

fn string(v: windows::core::Result<BSTR>) -> String {
    v.map(|s| s.to_string()).unwrap_or_default()
}

fn describe(update: &IUpdate) -> windows::core::Result<Info> {
    // SAFETY: plain property reads on a valid COM object.
    unsafe {
        let mut info = Info {
            update_id: update.Identity()?.UpdateID()?.to_string(),
            title: update.Title()?.to_string(),
            severity: string(update.MsrcSeverity()),
            driver: update.Type()? == utDriver,
            user_input: update
                .InstallationBehavior()
                .is_ok_and(|b| yes(b.CanRequestUserInput())),
            ..Info::default()
        };
        // Drivers expose BrowseOnly on their own interface chain. Unknown counts as optional
        // for them, so that nothing gets preselected by accident.
        let browse_only = if info.driver {
            update
                .cast::<IWindowsDriverUpdate3>()
                .and_then(|u| u.BrowseOnly())
                .or_else(|_| update.cast::<IUpdate3>().and_then(|u| u.BrowseOnly()))
                .map_or(true, |b| b.as_bool())
        } else {
            update.cast::<IUpdate3>().is_ok_and(|u| yes(u.BrowseOnly()))
        };
        info.browse_only = browse_only;
        if let Ok(ids) = update.KBArticleIDs()
            && ids.Count().unwrap_or(0) > 0
        {
            let kb = string(ids.get_Item(0));
            if !kb.is_empty() {
                info.kb = format!("KB{kb}");
            }
        }
        if let Ok(categories) = update.Categories() {
            for i in 0..categories.Count().unwrap_or(0) {
                if let Ok(c) = categories.get_Item(i) {
                    info.categories.push(string(c.Name()));
                }
            }
        }
        if info.driver
            && let Ok(driver) = update.cast::<IWindowsDriverUpdate>()
        {
            info.driver_class = string(driver.DriverClass());
            info.driver_date = driver.DriverVerDate().unwrap_or(0.0);
        }
        Ok(info)
    }
}

fn service_manager() -> windows::core::Result<IUpdateServiceManager2> {
    // SAFETY: standard COM activation.
    unsafe { CoCreateInstance(&UpdateServiceManager, None, CLSCTX_INPROC_SERVER) }
}

fn microsoft_update_registered() -> bool {
    let check = || -> windows::core::Result<bool> {
        let manager = service_manager()?;
        // SAFETY: indexes stay below Count.
        unsafe {
            let services = manager.Services()?;
            for i in 0..services.Count()? {
                if string(services.get_Item(i)?.ServiceID()).eq_ignore_ascii_case(MICROSOFT_UPDATE) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    };
    check().unwrap_or(false)
}

/// Changes the system, so only called by a real installation run (needs administrator rights).
pub(super) fn register_microsoft_update(ctx: &Ctx) {
    let _com = Com::init();
    if microsoft_update_registered() {
        return;
    }
    let register = || -> windows::core::Result<()> {
        // SAFETY: flags 7 = allow pending and online registration, register with Automatic Updates.
        unsafe {
            service_manager()?.AddService2(&BSTR::from(MICROSOFT_UPDATE), 7, &BSTR::new())?;
        }
        Ok(())
    };
    match register() {
        Ok(()) => ctx.log(
            Level::Info,
            t!("Microsoft Update wurde aktiviert", "Microsoft Update was enabled"),
        ),
        Err(e) => {
            let e = e.message();
            ctx.log(
                Level::Warn,
                t!(
                    "Microsoft Update konnte nicht aktiviert werden: {e}",
                    "Microsoft Update could not be enabled: {e}"
                ),
            );
        }
    }
}

fn session() -> windows::core::Result<IUpdateSession> {
    // SAFETY: standard COM activation.
    unsafe {
        let session: IUpdateSession =
            CoCreateInstance(&UpdateSession, None, CLSCTX_INPROC_SERVER)?;
        session.SetClientApplicationID(&BSTR::from("OmniTune"))?;
        Ok(session)
    }
}

fn search(
    ctx: &Ctx,
    session: &IUpdateSession,
    settings: &MachineSettings,
) -> windows::core::Result<Vec<(IUpdate, Info)>> {
    let mut found = Vec::new();
    // SAFETY: COM calls on valid objects; indexes stay below Count.
    unsafe {
        let searcher = session.CreateUpdateSearcher()?;
        if microsoft_update_registered() {
            searcher.SetServerSelection(ssOthers)?;
            searcher.SetServiceID(&BSTR::from(MICROSOFT_UPDATE))?;
        }
        for criteria in [
            "IsInstalled=0 and IsHidden=0 and Type='Software'",
            "IsInstalled=0 and IsHidden=0 and Type='Driver'",
        ] {
            if ctx.cancelled() {
                break;
            }
            let updates = searcher.Search(&BSTR::from(criteria))?.Updates()?;
            for i in 0..updates.Count()? {
                let update = updates.get_Item(i)?;
                let info = describe(&update)?;
                if wanted(&info, settings) {
                    found.push((update, info));
                }
            }
        }
    }
    Ok(found)
}

fn failed(e: windows::core::Error) -> Text {
    let (code, message) = (e.code().0, e.message());
    t!(
        "Windows Update meldet {code:#010X} {message}",
        "Windows Update reports {code:#010X} {message}"
    )
}

fn candidate(info: &Info) -> Candidate {
    let mut c = Candidate::new(
        Source::WindowsUpdate,
        &info.update_id,
        Text::raw(&info.title),
        priority(info),
    );
    if info.driver {
        c.to = ole_date(info.driver_date).unwrap_or_default();
        c.subtitle = if info.browse_only {
            t!("Optionaler Treiber", "Optional driver")
        } else {
            t!("Treiber", "Driver")
        };
    } else {
        c.to = info.kb.clone();
        c.subtitle = Text::raw(&info.kb);
    }
    if !info.categories.is_empty() {
        c.details.push((t!("Kategorie", "Category"), Text::raw(info.categories.join(", "))));
    }
    if !info.severity.is_empty() {
        c.details.push((t!("Schweregrad", "Severity"), Text::raw(&info.severity)));
    }
    c
}

pub(super) fn scan(ctx: &Ctx, settings: &MachineSettings) -> Scanned {
    let _com = Com::init();
    let found = session().and_then(|s| search(ctx, &s, settings)).map_err(failed)?;
    Ok(found
        .iter()
        .map(|(_, info)| {
            let mut c = candidate(info);
            // The date of a driver is no version number: no major version warning.
            c.from = String::new();
            c
        })
        .collect())
}

/// Downloads and installs one update; returns whether a restart is needed.
fn install(session: &IUpdateSession, update: &IUpdate) -> Result<bool, Text> {
    // SAFETY: COM calls on valid objects.
    let run = || -> windows::core::Result<Result<bool, i32>> {
        unsafe {
            if !update.EulaAccepted()?.as_bool() {
                update.AcceptEula()?;
            }
            let one: IUpdateCollection =
                CoCreateInstance(&UpdateCollection, None, CLSCTX_INPROC_SERVER)?;
            one.Add(update)?;
            if !update.IsDownloaded()?.as_bool() {
                let downloader = session.CreateUpdateDownloader()?;
                downloader.SetUpdates(&one)?;
                downloader.Download()?;
            }
            let installer = session.CreateUpdateInstaller()?;
            installer.SetUpdates(&one)?;
            let result = installer.Install()?;
            let item = result.GetUpdateResult(0)?;
            let code = item.ResultCode()?;
            if code == orcSucceeded || code == orcSucceededWithErrors {
                Ok(Ok(yes(result.RebootRequired())))
            } else {
                Ok(Err(item.HResult()?))
            }
        }
    };
    match run() {
        Ok(Ok(reboot)) => Ok(reboot),
        Ok(Err(code)) => Err(t!("Fehler {code:#010X}", "error {code:#010X}")),
        Err(e) => Err(failed(e)),
    }
}

pub(super) fn apply(run: &mut Run<'_>, ids: &[String]) {
    let _com = Com::init();
    let found = session()
        .and_then(|s| search(run.ctx, &s, run.settings).map(|f| (s, f)));
    let (session, found) = match found {
        Ok(found) => found,
        Err(e) => {
            run.fail_all(ids, Status::Failed, failed(e));
            return;
        }
    };
    for id in ids {
        let Some((update, info)) = found.iter().find(|(_, i)| &i.update_id == id) else {
            run.gone(id);
            continue;
        };
        let title = Text::raw(&info.title);
        if !run.begin(&title) {
            continue;
        }
        match install(&session, update) {
            Ok(false) => run.finish(title, Status::Done, t!("installiert", "installed")),
            Ok(true) => run.finish(
                title,
                Status::DoneRebootRequired,
                t!("installiert, Neustart nötig", "installed, restart required"),
            ),
            Err(e) => run.finish(title, Status::Failed, e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn software(title: &str, categories: &[&str]) -> Info {
        Info {
            title: title.into(),
            categories: categories.iter().map(|s| s.to_string()).collect(),
            ..Info::default()
        }
    }

    #[test]
    fn filters() {
        let mut s = MachineSettings::default();
        assert!(wanted(&software("2026-12 Cumulative Update", &["Security Updates"]), &s));
        for title in ["Funktionsupdate für Windows 11", "2026-12 Preview", "Upgrade to Windows 12"] {
            assert!(!wanted(&software(title, &[]), &s), "{title}");
        }
        let definitions = software("Security Intelligence", &["Definition Updates"]);
        assert!(!wanted(&definitions, &s));
        let nvidia = Info {
            driver: true,
            driver_class: "Display".into(),
            title: "NVIDIA - Display - 32.0".into(),
            ..Info::default()
        };
        assert!(!wanted(&nvidia, &s));
        s.disabled_sources = vec![Source::Nvidia, Source::Defender];
        assert!(wanted(&nvidia, &s));
        assert!(wanted(&definitions, &s));
        let asks = Info { user_input: true, ..software("x", &[]) };
        assert!(!wanted(&asks, &s));
    }

    #[test]
    fn priorities() {
        assert_eq!(priority(&software("KB1", &["Security Updates"])), Priority::Critical);
        assert_eq!(priority(&software("KB1", &["Updates"])), Priority::Important);
        let rated = Info { severity: "Important".into(), ..Info::default() };
        assert_eq!(priority(&rated), Priority::Critical);
        let optional = Info { driver: true, browse_only: true, ..Info::default() };
        assert_eq!(priority(&optional), Priority::Optional);
    }

    #[test]
    fn dates() {
        assert_eq!(ole_date(45658.0).as_deref(), Some("2025-01-01"));
        assert_eq!(ole_date(61.0).as_deref(), Some("1900-03-01"));
        assert_eq!(ole_date(0.0), None);
    }
}
