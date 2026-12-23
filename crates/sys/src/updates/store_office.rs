//! Microsoft Store (update scan through the MDM bridge) and Microsoft 365 / Office Click-to-Run.
//! Both update in the background; their items are "check and install" actions.
use std::path::PathBuf;
use std::time::{Duration, Instant};

use omni_core::job::Source;
use omni_core::settings::MachineSettings;
use omni_core::{Cancel, Ctx, Status, Text, t};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoSetProxyBlanket, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Variant::{VARIANT, VT_BSTR};
use windows::Win32::System::Wmi::{
    IWbemLocator, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_WBEM_COMPLETE, WBEM_INFINITE,
    WbemLocator,
};
use windows::core::{BSTR, w};

use super::wua::Com;
use super::{Candidate, Priority, Run, Scanned, winsys};
use crate::{paths, proc};

fn store_candidate() -> Candidate {
    let mut c = Candidate::new(
        Source::Store,
        "apps",
        t!("Microsoft-Store-Apps", "Microsoft Store apps"),
        Priority::Important,
    );
    c.subtitle = t!("Prüfen und installieren", "Check and install");
    c
}

pub(super) fn scan_store(_ctx: &Ctx, _settings: &MachineSettings) -> Scanned {
    Ok(vec![store_candidate()])
}

fn trigger_store_scan() -> windows::core::Result<bool> {
    let _com = Com::init();
    // SAFETY: documented WMI call sequence on valid objects.
    unsafe {
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
        let empty = BSTR::new();
        let services = locator.ConnectServer(
            &BSTR::from(r"root\cimv2\mdm\dmmap"),
            &empty,
            &empty,
            &empty,
            0,
            &empty,
            None,
        )?;
        // 10 = RPC_C_AUTHN_WINNT, 0 = RPC_C_AUTHZ_NONE
        CoSetProxyBlanket(
            &services,
            10,
            0,
            None,
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )?;
        let instances = services.ExecQuery(
            &BSTR::from("WQL"),
            &BSTR::from("SELECT * FROM MDM_EnterpriseModernAppManagement_AppManagement01"),
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_WBEM_COMPLETE,
            None,
        )?;
        let mut row = [None];
        let mut returned = 0;
        instances.Next(WBEM_INFINITE, &mut row, &mut returned).ok()?;
        let Some(instance) = row[0].take() else { return Ok(false) };
        let mut path = VARIANT::default();
        instance.Get(w!("__PATH"), 0, &mut path, None, None)?;
        let value = &path.Anonymous.Anonymous;
        if value.vt != VT_BSTR {
            return Ok(false);
        }
        services.ExecMethod(
            &value.Anonymous.bstrVal,
            &BSTR::from("UpdateScanMethod"),
            Default::default(),
            None,
            None,
            None,
            None,
        )?;
        Ok(true)
    }
}

pub(super) fn apply_store(run: &mut Run<'_>, ids: &[String]) {
    for id in ids {
        if id != "apps" {
            run.gone(id);
            continue;
        }
        let title = store_candidate().title;
        if !run.begin(&title) {
            continue;
        }
        match trigger_store_scan() {
            Ok(true) => run.finish(
                title,
                Status::Done,
                t!(
                    "Suche gestartet, der Store installiert im Hintergrund",
                    "scan started, the Store installs in the background"
                ),
            ),
            Ok(false) => run.finish(
                title,
                Status::Failed,
                t!("Store-Schnittstelle nicht vorhanden", "Store interface not available"),
            ),
            Err(e) => {
                let e = e.message();
                run.finish(title, Status::Failed, t!("Store-Suche: {e}", "Store scan: {e}"));
            }
        }
    }
}

fn c2r_client() -> Option<PathBuf> {
    let exe = paths::program_files()
        .join(r"Common Files\microsoft shared\ClickToRun\OfficeC2RClient.exe");
    exe.is_file().then_some(exe)
}

fn office_version() -> String {
    winsys::machine_value(
        r"SOFTWARE\Microsoft\Office\ClickToRun\Configuration",
        "VersionToReport",
    )
}

pub(super) fn scan_office(_ctx: &Ctx, _settings: &MachineSettings) -> Scanned {
    if c2r_client().is_none() {
        return Ok(Vec::new());
    }
    let mut c = Candidate::new(
        Source::Office,
        "c2r",
        Text::raw("Microsoft 365 / Office"),
        Priority::Important,
    );
    c.from = office_version();
    c.subtitle = t!("Prüfen und installieren", "Check and install");
    Ok(vec![c])
}

fn any_running(names: &[&str]) -> bool {
    winsys::processes()
        .iter()
        .any(|(n, _)| names.iter().any(|w| n.eq_ignore_ascii_case(w)))
}

/// Follows the updater until its client is gone, so the report can say what happened.
fn update_office(run: &mut Run<'_>, client: &std::path::Path, title: Text) {
    let before = office_version();
    // Open Office apps are not closed; the update is then staged until they are.
    let args = ["/update", "user", "displaylevel=false", "forceappshutdown=false"];
    if let Err(e) = proc::run(client, &args, Duration::from_secs(1500), &Cancel::default(), |_| {}) {
        run.finish(title, Status::Failed, Text::raw(e.to_string()));
        return;
    }
    let deadline = Instant::now() + Duration::from_secs(25 * 60);
    std::thread::sleep(Duration::from_secs(20));
    while Instant::now() < deadline
        && !run.ctx.cancelled()
        && any_running(&["OfficeC2RClient.exe"])
    {
        std::thread::sleep(Duration::from_secs(5));
    }
    let after = office_version();
    let message = if !after.is_empty() && !before.is_empty() && after != before {
        t!("aktualisiert: {before} auf {after}", "updated: {before} to {after}")
    } else if any_running(&[
        "WINWORD.EXE", "EXCEL.EXE", "POWERPNT.EXE", "OUTLOOK.EXE", "ONENOTE.EXE", "MSACCESS.EXE",
        "MSPUB.EXE",
    ]) {
        t!(
            "Update angestoßen, wird nach dem Schließen der Office-Programme angewendet",
            "update started, it is applied after the Office programs are closed"
        )
    } else {
        t!("Update angestoßen, keine neue Version gemeldet", "update started, no new version reported")
    };
    run.finish(title, Status::Done, message);
}

pub(super) fn apply_office(run: &mut Run<'_>, ids: &[String]) {
    for id in ids {
        let client = c2r_client().filter(|_| id == "c2r");
        let Some(client) = client else {
            run.gone(id);
            continue;
        };
        let title = Text::raw("Microsoft 365 / Office");
        if run.begin(&title) {
            update_office(run, &client, title);
        }
    }
}
