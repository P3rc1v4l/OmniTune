//! Read only snapshot of the security posture. A check that cannot be read is neutral "unknown",
//! never good or critical.
use omni_core::{Ctx, Item, ScanResult, Severity, Text, t};
use windows::Win32::NetworkManagement::WindowsFirewall::{
    INetFwPolicy2, NET_FW_PROFILE2_DOMAIN, NET_FW_PROFILE2_PRIVATE, NET_FW_PROFILE2_PUBLIC,
    NetFwPolicy2,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::TpmBaseServices::Tbsi_GetDeviceInfo;
use windows::Win32::System::UpdateAgent::{IUpdateSession, UpdateSession, orcSucceeded, uoInstallation};
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE, USERS};

use super::{parse, wmi};
use crate::optimize::native;

pub const DEFENDER: &str = r"root\Microsoft\Windows\Defender";

/// (severity, explanation, settings page)
type Check = (Severity, Text, &'static str);

fn unknown() -> Check {
    (Severity::Neutral, t!("Nicht lesbar", "Not readable"), "")
}

fn needs_admin() -> Check {
    (Severity::Neutral, t!("Nur mit Administratorrechten lesbar", "Readable with administrator rights only"), "")
}

fn good(text: Text) -> Check {
    (Severity::Good, text, "")
}

fn warn(text: Text, uri: &'static str) -> Check {
    (Severity::Warn, text, uri)
}

fn critical(text: Text, uri: &'static str) -> Check {
    (Severity::Critical, text, uri)
}

fn on() -> Check {
    good(t!("Eingeschaltet", "On"))
}

fn dword(root: &Key, path: &str, name: &str) -> Option<u32> {
    root.open(path).and_then(|k| k.get_u32(name)).ok()
}

fn item(id: &str, group: Text, title: Text, check: Check) -> Item {
    let (severity, text, uri) = check;
    let tag = match severity {
        Severity::Good => t!("OK", "OK"),
        Severity::Warn => t!("Prüfen", "Check"),
        Severity::Critical => t!("Kritisch", "Critical"),
        Severity::Neutral => t!("Info", "Info"),
    };
    let mut details = vec![(t!("Ergebnis", "Result"), text.clone())];
    if !uri.is_empty() {
        details.push((t!("Einstellung", "Setting"), Text::raw(uri)));
    }
    Item {
        id: id.into(),
        group,
        title,
        subtitle: text,
        details,
        tag: Some((severity, tag)),
        ..Item::default()
    }
}

/// Active antivirus products; `None` when the Security Center cannot be asked.
fn antivirus_products() -> Option<Vec<(String, bool)>> {
    let rows = wmi::query(r"root\SecurityCenter2", "SELECT * FROM AntiVirusProduct").ok()?;
    Some(
        rows.iter()
            .map(|r| {
                let name = r.text("displayName").unwrap_or_default();
                // Bit 0x1000 of productState: the product is switched on.
                let on = r.number("productState").is_some_and(|s| s & 0x1000 != 0);
                (name, on)
            })
            .collect(),
    )
}

fn third_party(products: &Option<Vec<(String, bool)>>) -> Vec<String> {
    products
        .iter()
        .flatten()
        .filter(|(n, on)| {
            let n = n.to_lowercase();
            *on && !n.contains("windows defender") && !n.contains("microsoft defender")
        })
        .map(|(n, _)| n.clone())
        .collect()
}

fn defender_status() -> Option<wmi::Row> {
    wmi::query(DEFENDER, "SELECT * FROM MSFT_MpComputerStatus").ok()?.into_iter().next()
}

fn runs_passive(status: &Option<wmi::Row>) -> bool {
    status
        .as_ref()
        .and_then(|s| s.text("AMRunningMode"))
        .is_some_and(|m| m.to_lowercase().contains("passive"))
}

/// Another antivirus is active, so Defender only runs passively.
pub fn defender_passive() -> bool {
    let _com = wmi::Com::new();
    !third_party(&antivirus_products()).is_empty() || runs_passive(&defender_status())
}

/// uint32 "never" arrives as -1 or 4294967295.
fn valid_age(days: i64) -> bool {
    (0..4_294_967_295).contains(&days)
}

fn age_text(days: Option<i64>) -> Text {
    match days {
        Some(d) if !valid_age(d) => t!("nie", "never"),
        Some(0) => t!("heute", "today"),
        Some(1) => t!("vor 1 Tag", "1 day ago"),
        Some(d) => t!("vor {d} Tagen", "{d} days ago"),
        None => t!("unbekannt", "unknown"),
    }
}

fn defender_checks(out: &mut Vec<Item>) {
    let mut push = |id: &str, title: Text, check: Check| {
        out.push(item(id, t!("Virenschutz", "Antivirus"), title, check));
    };
    let products = antivirus_products();
    let third = third_party(&products);
    let status = defender_status();
    let passive = !third.is_empty() || runs_passive(&status);

    let antivirus = match &products {
        Some(list) => {
            let active: Vec<&str> = list.iter().filter(|p| p.1).map(|p| p.0.as_str()).collect();
            if active.is_empty() {
                critical(t!("Kein aktiver Virenschutz", "No active antivirus"), "windowsdefender://threat")
            } else {
                let names = active.join(", ");
                good(t!("Aktiv: {names}", "Active: {names}"))
            }
        }
        None => unknown(),
    };
    push("antivirus", t!("Virenschutz", "Antivirus"), antivirus);

    let realtime = if !third.is_empty() {
        let names = third.join(", ");
        good(t!("Übernimmt {names}", "Handled by {names}"))
    } else {
        match status.as_ref().and_then(|s| s.flag("RealTimeProtectionEnabled")) {
            Some(true) => on(),
            Some(false) => critical(t!("Ausgeschaltet", "Off"), "windowsdefender://threatsettings"),
            None => unknown(),
        }
    };
    push("realtime", t!("Echtzeitschutz", "Real-time protection"), realtime);

    let signatures = match status.as_ref().and_then(|s| s.number("AntivirusSignatureAge")) {
        Some(age) if valid_age(age) => {
            let text = t!("Alter: {age} Tage", "Age: {age} days");
            match age {
                0..=3 => good(text),
                4..=7 => warn(text, "ms-settings:windowsupdate"),
                _ if passive => warn(text, "ms-settings:windowsupdate"),
                _ => critical(text, "ms-settings:windowsupdate"),
            }
        }
        _ => unknown(),
    };
    push("signatures", t!("Virensignaturen", "Virus signatures"), signatures);

    let tamper = match status.as_ref().and_then(|s| s.flag("IsTamperProtected")) {
        Some(true) => on(),
        Some(false) if !passive => warn(t!("Ausgeschaltet", "Off"), "windowsdefender://threatsettings"),
        _ => unknown(),
    };
    push("tamper", t!("Manipulationsschutz", "Tamper protection"), tamper);

    let preference = wmi::query(DEFENDER, "SELECT * FROM MSFT_MpPreference")
        .ok()
        .and_then(|r| r.first().and_then(|p| p.number("PUAProtection")));
    let pua = match preference {
        Some(1) => on(),
        Some(2) => warn(t!("Nur Überwachung", "Audit only"), "windowsdefender://smartscreenpua"),
        Some(0) if !passive => warn(t!("Ausgeschaltet", "Off"), "windowsdefender://smartscreenpua"),
        _ => unknown(),
    };
    push("pua", t!("Schutz vor unerwünschten Apps", "Potentially unwanted app blocking"), pua);

    let last_scan = match &status {
        Some(s) => {
            let (quick, full) = (s.number("QuickScanAge"), s.number("FullScanAge"));
            let best = [quick, full].into_iter().flatten().filter(|d| valid_age(*d)).min();
            let (q, f) = (age_text(quick), age_text(full));
            let text = Text::new(
                format!("Schnellprüfung {}, vollständig {}", q.de, f.de),
                format!("Quick scan {}, full scan {}", q.en, f.en),
            );
            match best {
                Some(d) if d <= 7 => good(text),
                _ if passive => (Severity::Neutral, text, ""),
                _ => warn(text, "windowsdefender://threat"),
            }
        }
        None => unknown(),
    };
    push("lastscan", t!("Letzte Virenprüfung", "Last virus scan"), last_scan);
}

fn threat_history(out: &mut Vec<Item>) {
    let group = || t!("Bedrohungsverlauf (30 Tage)", "Threat history (30 days)");
    let title = t!("Funde", "Detections");
    match super::scan::detections(parse::now() - 30 * 86_400) {
        None => out.push(item("threats", group(), title, needs_admin())),
        Some(list) if list.is_empty() => {
            out.push(item("threats", group(), title, good(t!("Keine Funde", "No detections"))));
        }
        Some(mut list) => {
            list.sort_by_key(|d| std::cmp::Reverse(d.time));
            for (i, d) in list.into_iter().take(50).enumerate() {
                let day = parse::date(d.time);
                let path = d.path;
                let text = t!("{day}: {path}", "{day}: {path}");
                let check = if d.active {
                    critical(text, "windowsdefender://threat")
                } else {
                    (Severity::Neutral, text, "")
                };
                out.push(item(&format!("threat|{i}"), group(), Text::raw(d.name), check));
            }
        }
    }
}

fn firewall() -> Check {
    // SAFETY: standard COM activation and property reads.
    let state = unsafe {
        CoCreateInstance::<_, INetFwPolicy2>(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER).and_then(|p| {
            [NET_FW_PROFILE2_DOMAIN, NET_FW_PROFILE2_PRIVATE, NET_FW_PROFILE2_PUBLIC]
                .into_iter()
                .map(|profile| p.get_FirewallEnabled(profile).map(|b| b.as_bool()))
                .collect::<windows::core::Result<Vec<bool>>>()
        })
    };
    let Ok(state) = state else { return unknown() };
    let off: Vec<&str> = state
        .iter()
        .zip(["Domain", "Private", "Public"])
        .filter(|(enabled, _)| !**enabled)
        .map(|(_, name)| name)
        .collect();
    match off.len() {
        0 => good(t!("Für alle Profile aktiv", "Active for all profiles")),
        3 => critical(t!("Ausgeschaltet", "Off"), "windowsdefender://network"),
        _ => {
            let names = off.join(", ");
            warn(t!("Aus für: {names}", "Off for: {names}"), "windowsdefender://network")
        }
    }
}

fn uac() -> Check {
    match dword(LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System", "EnableLUA") {
        Some(1) => on(),
        Some(_) => critical(t!("Ausgeschaltet", "Off"), ""),
        None => unknown(),
    }
}

fn secure_boot() -> Check {
    match dword(LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\SecureBoot\State", "UEFISecureBootEnabled") {
        Some(1) => on(),
        Some(_) => warn(t!("Ausgeschaltet", "Off"), ""),
        None => warn(t!("Nicht verfügbar (alter BIOS-Modus)", "Not available (legacy BIOS mode)"), ""),
    }
}

fn tpm() -> Check {
    #[repr(C)]
    #[derive(Default)]
    struct DeviceInfo {
        struct_version: u32,
        tpm_version: u32,
        interface_type: u32,
        revision: u32,
    }
    let mut info = DeviceInfo::default();
    // SAFETY: the structure matches TPM_DEVICE_INFO and its size is passed.
    let status = unsafe { Tbsi_GetDeviceInfo(size_of::<DeviceInfo>() as u32, (&raw mut info).cast()) };
    match (status, info.tpm_version) {
        (0, 2) => good(t!("TPM 2.0 vorhanden", "TPM 2.0 present")),
        (0, _) => warn(t!("Nur TPM 1.2", "TPM 1.2 only"), "windowsdefender://devicesecurity"),
        // TBS_E_TPM_NOT_FOUND
        (0x8028_400F, _) => warn(t!("Kein TPM gefunden", "No TPM found"), "windowsdefender://devicesecurity"),
        _ => unknown(),
    }
}

fn bitlocker() -> Check {
    if !native::is_elevated() {
        return needs_admin();
    }
    let drive: String = crate::paths::windows_dir().to_string_lossy().chars().take(2).collect();
    let Ok(rows) = wmi::query(
        r"root\CIMV2\Security\MicrosoftVolumeEncryption",
        "SELECT DriveLetter, ProtectionStatus FROM Win32_EncryptableVolume",
    ) else {
        return unknown();
    };
    let system = rows.iter().find(|r| r.text("DriveLetter").is_some_and(|d| d.eq_ignore_ascii_case(&drive)));
    match system.and_then(|r| r.number("ProtectionStatus")) {
        Some(1) => good(t!("Systemlaufwerk geschützt", "System drive protected")),
        Some(0) => warn(t!("Systemlaufwerk nicht geschützt", "System drive not protected"), "ms-settings:deviceencryption"),
        _ => unknown(),
    }
}

fn smartscreen() -> Check {
    let uri = "windowsdefender://smartscreenpua";
    if dword(LOCAL_MACHINE, r"SOFTWARE\Policies\Microsoft\Windows\System", "EnableSmartScreen") == Some(0) {
        return warn(t!("Per Richtlinie ausgeschaltet", "Disabled by policy"), uri);
    }
    let explorer = LOCAL_MACHINE
        .open(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer")
        .and_then(|k| k.get_string("SmartScreenEnabled"))
        .unwrap_or_default();
    if explorer.eq_ignore_ascii_case("off") {
        return warn(t!("Ausgeschaltet", "Off"), uri);
    }
    on()
}

fn hvci(enabled: Option<u32>) -> Check {
    match enabled {
        Some(1) => on(),
        Some(_) => warn(t!("Ausgeschaltet", "Off"), "windowsdefender://coreisolation"),
        // Missing or unreadable says nothing about the real state.
        None => unknown(),
    }
}

fn memory_integrity() -> Check {
    let path = r"SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity";
    hvci(dword(LOCAL_MACHINE, path, "Enabled"))
}

fn smb1() -> Check {
    let explicit = dword(LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Services\LanmanServer\Parameters", "SMB1");
    // Without the optional feature the SMB1 client driver is not installed at all.
    let client = LOCAL_MACHINE.open(r"SYSTEM\CurrentControlSet\Services\mrxsmb10").is_ok();
    match explicit {
        Some(v) if v != 0 => critical(t!("SMB 1.0 ist aktiv", "SMB 1.0 is enabled"), ""),
        _ if client => warn(t!("SMB 1.0 ist installiert", "SMB 1.0 is installed"), ""),
        _ => good(t!("Nicht aktiv", "Not active")),
    }
}

fn rdp() -> Check {
    let base = r"SYSTEM\CurrentControlSet\Control\Terminal Server";
    let uri = "ms-settings:remotedesktop";
    match dword(LOCAL_MACHINE, base, "fDenyTSConnections") {
        None => unknown(),
        Some(0) => {
            let nla = dword(LOCAL_MACHINE, &format!(r"{base}\WinStations\RDP-Tcp"), "UserAuthentication");
            if nla == Some(1) {
                warn(t!("Remotedesktop ist eingeschaltet", "Remote Desktop is enabled"), uri)
            } else {
                critical(
                    t!("Remotedesktop ohne Authentifizierung auf Netzwerkebene", "Remote Desktop without network level authentication"),
                    uri,
                )
            }
        }
        Some(_) => good(t!("Ausgeschaltet", "Off")),
    }
}

/// Unix time of the newest successful installation in the Windows Update history.
fn last_update() -> windows::core::Result<Option<i64>> {
    // SAFETY: standard COM calls; all interfaces are owned.
    unsafe {
        let session: IUpdateSession = CoCreateInstance(&UpdateSession, None, CLSCTX_INPROC_SERVER)?;
        let searcher = session.CreateUpdateSearcher()?;
        let count = searcher.GetTotalHistoryCount()?.min(60);
        let mut newest: Option<f64> = None;
        if count > 0 {
            let history = searcher.QueryHistory(0, count)?;
            for i in 0..history.Count()? {
                let entry = history.get_Item(i)?;
                if entry.Operation()? == uoInstallation && entry.ResultCode()? == orcSucceeded {
                    let date = entry.Date()?;
                    newest = Some(newest.map_or(date, |n| n.max(date)));
                }
            }
        }
        // OLE date: days since 1899-12-30.
        Ok(newest.map(|d| ((d - 25_569.0) * 86_400.0) as i64))
    }
}

fn updates() -> Check {
    let uri = "ms-settings:windowsupdate";
    let reboot = [
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired",
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending",
    ]
    .iter()
    .any(|p| LOCAL_MACHINE.open(p).is_ok());
    let Ok(last) = last_update() else { return unknown() };
    let Some(last) = last else {
        return warn(t!("Keine installierten Updates gefunden", "No installed updates found"), uri);
    };
    let day = parse::date(last);
    if reboot {
        return warn(t!("Zuletzt {day}; Neustart ausstehend", "Last {day}; restart pending"), uri);
    }
    let text = t!("Zuletzt installiert am {day}", "Last installed on {day}");
    match (parse::now() - last) / 86_400 {
        ..=45 => good(text),
        46..=90 => warn(text, uri),
        _ => critical(text, uri),
    }
}

fn hosts_file() -> Check {
    let path = crate::paths::system32().join(r"drivers\etc\hosts");
    let text = match std::fs::metadata(&path) {
        Ok(m) if m.len() > 4 << 20 => {
            return warn(t!("Ungewöhnlich große hosts-Datei", "Unusually large hosts file"), "");
        }
        Ok(_) => match std::fs::read(&path) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(_) => return unknown(),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return unknown(),
    };
    let (count, issues) = parse::hosts(&text);
    if issues.is_empty() {
        return good(t!("{count} eigene Einträge, nichts Auffälliges", "{count} custom entries, nothing unusual"));
    }
    let protection = issues.iter().any(|i| matches!(i, parse::HostIssue::Protection(_)));
    let names = issues
        .iter()
        .take(5)
        .map(|i| match i {
            parse::HostIssue::Protection(h) | parse::HostIssue::Redirect(h) => h.as_str(),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let n = issues.len();
    if protection {
        critical(
            t!("{n} auffällige Einträge, auch Sicherheits- oder Update-Server: {names}", "{n} suspicious entries, including security or update servers: {names}"),
            "",
        )
    } else {
        warn(t!("{n} Umleitungen auf öffentliche Adressen: {names}", "{n} redirects to public addresses: {names}"), "")
    }
}

/// (value name, command) of every suspicious autorun entry.
fn suspicious_autoruns() -> Vec<(String, String)> {
    const NATIVE: &str = r"Software\Microsoft\Windows\CurrentVersion";
    const WOW: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion";
    let mut roots: Vec<(&Key, String)> = vec![(LOCAL_MACHINE, NATIVE.into()), (LOCAL_MACHINE, WOW.into())];
    match native::desktop_user_sid() {
        Some(sid) if native::is_elevated() => roots.push((USERS, format!(r"{sid}\{NATIVE}"))),
        _ => roots.push((CURRENT_USER, NATIVE.into())),
    }
    let mut out = Vec::new();
    let short = |s: String| -> String { s.chars().take(300).collect() };
    for (root, base) in roots {
        for run in ["Run", "RunOnce"] {
            let Ok(key) = root.open(format!(r"{base}\{run}")) else { continue };
            let Ok(values) = key.values() else { continue };
            for (name, value) in values {
                let Ok(command) = String::try_from(value) else { continue };
                if parse::suspicious_command(&command) {
                    out.push((name, short(command)));
                }
            }
        }
    }
    if let Ok(key) = LOCAL_MACHINE.open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon") {
        if let Ok(shell) = key.get_string("Shell")
            && !shell.trim().eq_ignore_ascii_case("explorer.exe") {
                out.push(("Winlogon Shell".into(), short(shell)));
            }
        if let Ok(init) = key.get_string("Userinit") {
            let expected = format!(r"{}\userinit.exe", crate::paths::system32().to_string_lossy());
            if !init.trim().trim_end_matches(',').eq_ignore_ascii_case(&expected) {
                out.push(("Winlogon Userinit".into(), short(init)));
            }
        }
    }
    out
}

fn autoruns(out: &mut Vec<Item>) {
    let group = || t!("System", "System");
    let found = suspicious_autoruns();
    if found.is_empty() {
        let check = good(t!("Keine auffälligen Einträge", "No suspicious entries"));
        out.push(item("autorun", group(), t!("Autostart-Hinweise", "Autostart hints"), check));
    }
    for (i, (name, command)) in found.into_iter().take(20).enumerate() {
        let check = warn(t!("Bitte prüfen: {command}", "Please check: {command}"), "");
        let title = t!("Auffälliger Autostart: {name}", "Suspicious autostart: {name}");
        out.push(item(&format!("autorun|{i}"), group(), title, check));
    }
}

pub fn collect(ctx: &Ctx) -> ScanResult {
    type Single = (&'static str, fn() -> Check, fn() -> (Text, Text));
    let singles: [Single; 11] = [
        ("firewall", firewall, || (t!("Netzwerk", "Network"), t!("Firewall", "Firewall"))),
        ("rdp", rdp, || (t!("Netzwerk", "Network"), t!("Remotedesktop", "Remote Desktop"))),
        ("smb1", smb1, || (t!("Netzwerk", "Network"), t!("Altes Netzwerkprotokoll SMB 1.0", "Legacy protocol SMB 1.0"))),
        ("uac", uac, || (t!("System", "System"), t!("Benutzerkontensteuerung", "User Account Control"))),
        ("smartscreen", smartscreen, || (t!("System", "System"), t!("SmartScreen", "SmartScreen"))),
        ("updates", updates, || (t!("System", "System"), t!("Windows-Updates", "Windows updates"))),
        ("hosts", hosts_file, || (t!("System", "System"), t!("hosts-Datei", "hosts file"))),
        ("secureboot", secure_boot, || (t!("Gerät", "Device"), t!("Sicherer Start", "Secure Boot"))),
        ("tpm", tpm, || (t!("Gerät", "Device"), t!("Sicherheitschip (TPM)", "Security chip (TPM)"))),
        ("bitlocker", bitlocker, || (t!("Gerät", "Device"), t!("Laufwerksverschlüsselung", "Drive encryption"))),
        ("hvci", memory_integrity, || (t!("Gerät", "Device"), t!("Speicher-Integrität", "Memory integrity"))),
    ];

    let _com = wmi::Com::new();
    let mut result = ScanResult::default();
    let total = (singles.len() + 3) as f32;
    let mut done = 0.0;
    let mut step = |text: Text| {
        ctx.progress(done / total, text);
        done += 1.0;
        !ctx.cancelled()
    };
    if step(t!("Virenschutz prüfen", "Checking antivirus")) {
        defender_checks(&mut result.items);
    }
    for (id, check, names) in singles {
        let (group, title) = names();
        if !step(title.clone()) {
            break;
        }
        result.items.push(item(id, group, title, check()));
    }
    if step(t!("Autostart prüfen", "Checking autostart")) {
        autoruns(&mut result.items);
    }
    if step(t!("Bedrohungsverlauf lesen", "Reading threat history")) {
        threat_history(&mut result.items);
    }
    if ctx.cancelled() {
        result.notes.push((Severity::Warn, t!("Prüfung abgebrochen", "Check cancelled")));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_memory_integrity_is_no_warning() {
        assert_eq!(hvci(Some(1)).0, Severity::Good);
        assert_eq!(hvci(Some(0)).0, Severity::Warn);
        assert_eq!(hvci(None).0, Severity::Neutral);
    }
}
