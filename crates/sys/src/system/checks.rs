//! "Performance check": read only findings that commonly cost performance, each with what to do.
use omni_core::{Item, Severity, Text, t};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Graphics::Gdi::{
    DEVMODEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DISPLAY_DEVICEW, ENUM_CURRENT_SETTINGS,
    ENUM_DISPLAY_SETTINGS_MODE, EnumDisplayDevicesW, EnumDisplaySettingsW,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::core::PCWSTR;

use super::{Disk, detail, is_ssd, item, open, reg_text, sizes, wmi};

const POWER_SAVER: &str = "a1841308-3541-4fab-bc81-f71556f20b4a";
const HIGH_PERFORMANCE: &str = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";

fn group() -> Text {
    t!("Leistungs-Check", "Performance check")
}

fn finding(items: &mut Vec<Item>, id: &str, title: Text, result: Text, advice: Option<Text>) {
    let mut row = item(id, &group(), title, result);
    row.tag = Some(match &advice {
        Some(_) => (Severity::Warn, t!("prüfen", "check")),
        None => (Severity::Good, t!("in Ordnung", "fine")),
    });
    if let Some(advice) = advice {
        detail_text(&mut row, t!("Was tun", "What to do"), advice);
    }
    items.push(row);
}

fn detail_text(row: &mut Item, label: Text, value: Text) {
    row.details.push((label, value));
}

/// 59 Hz and 60 Hz are the same setting under two names.
fn refresh_too_low(current: u32, best: u32) -> bool {
    current > 1 && best > current + 1
}

fn display_mode(device: &[u16], index: ENUM_DISPLAY_SETTINGS_MODE) -> Option<DEVMODEW> {
    let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    // SAFETY: NUL terminated device name and a structure of the stated size.
    unsafe { EnumDisplaySettingsW(PCWSTR(device.as_ptr()), index, &mut mode) }.as_bool().then_some(mode)
}

/// (current, best) refresh rate of every attached screen at its current resolution.
fn screens() -> Vec<(u32, u32, u32, u32)> {
    let mut out = Vec::new();
    for n in 0..16 {
        let mut device = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
        // SAFETY: structure with its size set.
        if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), n, &mut device, 0) }.as_bool() {
            break;
        }
        if (device.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP).0 == 0 {
            continue;
        }
        let Some(now) = display_mode(&device.DeviceName, ENUM_CURRENT_SETTINGS) else { continue };
        let mut best = now.dmDisplayFrequency;
        for i in 0..2000 {
            let Some(mode) = display_mode(&device.DeviceName, ENUM_DISPLAY_SETTINGS_MODE(i)) else { break };
            if mode.dmPelsWidth == now.dmPelsWidth
                && mode.dmPelsHeight == now.dmPelsHeight
                && mode.dmBitsPerPel == now.dmBitsPerPel
            {
                best = best.max(mode.dmDisplayFrequency);
            }
        }
        out.push((now.dmPelsWidth, now.dmPelsHeight, now.dmDisplayFrequency, best));
    }
    out
}

fn screen_items(items: &mut Vec<Item>) {
    for (n, (width, height, current, best)) in screens().into_iter().enumerate() {
        let number = n + 1;
        let advice = refresh_too_low(current, best).then(|| {
            t!(
                "Einstellungen > System > Bildschirm > Erweiterte Anzeige: {best} Hz wählen.",
                "Settings > System > Display > Advanced display: choose {best} Hz."
            )
        });
        finding(
            items,
            &format!("check-screen-{n}"),
            t!("Bildwiederholrate (Bildschirm {number})", "Refresh rate (screen {number})"),
            t!(
                "{width}×{height} mit {current} Hz, möglich sind {best} Hz",
                "{width}×{height} at {current} Hz, up to {best} Hz possible"
            ),
            advice,
        );
    }
}

/// `modules`: (rated, configured) speed in MT/s; 0 when the firmware does not say.
fn memory_advice(modules: &[(u32, u32)]) -> Option<Text> {
    if modules.iter().any(|&(rated, used)| used > 0 && rated > used) {
        return Some(t!(
            "Der Speicher läuft langsamer als angegeben. Im BIOS das XMP- bzw. EXPO-Profil einschalten (die Angaben der Firmware können abweichen).",
            "Memory runs below its rated speed. Enable the XMP or EXPO profile in the BIOS (firmware values can be inaccurate)."
        ));
    }
    (modules.len() == 1).then(|| {
        t!(
            "Nur ein Speicherriegel: ein zweiter gleicher Riegel verdoppelt die Speicherbandbreite.",
            "Only one memory module: a second identical one doubles memory bandwidth."
        )
    })
}

fn memory_item(items: &mut Vec<Item>) {
    let Some(rows) = wmi::query(
        r"root\cimv2",
        "SELECT Speed, ConfiguredClockSpeed FROM Win32_PhysicalMemory",
        &["Speed", "ConfiguredClockSpeed"],
    ) else {
        return;
    };
    let modules: Vec<(u32, u32)> = rows
        .iter()
        .map(|r| {
            let number = |i: usize| r.get(i).and_then(|v| v.parse().ok()).unwrap_or(0);
            (number(0), number(1))
        })
        .collect();
    let Some(speed) = modules.iter().map(|m| m.1).max() else { return };
    let count = modules.len();
    finding(
        items,
        "check-memory",
        t!("Speichertakt", "Memory speed"),
        t!("{count} Riegel mit {speed} MT/s", "{count} modules at {speed} MT/s"),
        memory_advice(&modules),
    );
}

/// Dual CCD X3D processors rely on the balanced plan to park the cores without the extra cache.
pub(crate) fn needs_balanced_plan() -> bool {
    std::thread::available_parallelism().is_ok_and(|n| n.get() >= 24)
        && open(r"SYSTEM\CurrentControlSet\Services\amd3dvcacheSvc").is_some()
}

fn power_advice(scheme: &str, dual_ccd_x3d: bool) -> Option<Text> {
    if scheme.eq_ignore_ascii_case(POWER_SAVER) {
        return Some(t!(
            "Der Energiesparplan bremst den Prozessor. Einstellungen > System > Netzbetrieb: „Ausbalanciert“ wählen.",
            "Power saver slows the processor down. Settings > System > Power: choose \"Balanced\"."
        ));
    }
    (dual_ccd_x3d && scheme.eq_ignore_ascii_case(HIGH_PERFORMANCE)).then(|| {
        t!(
            "Dieser X3D-Prozessor braucht den Plan „Ausbalanciert“, damit Spiele auf den Kernen mit 3D V-Cache laufen.",
            "This X3D processor needs the \"Balanced\" plan so that games run on the cores with 3D V-Cache."
        )
    })
}

fn power_item(items: &mut Vec<Item>) {
    let key = open(r"SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes");
    let scheme = reg_text(&key, "ActivePowerScheme");
    if scheme.is_empty() {
        return;
    }
    let plan = open(&format!(r"SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes\{scheme}"));
    // "@%SystemRoot%\...,-15,Balanced": the readable name is the last part.
    let name = reg_text(&plan, "FriendlyName");
    let name = name.rsplit(',').next().unwrap_or_default().to_string();
    finding(
        items,
        "check-power",
        t!("Energiesparplan", "Power plan"),
        Text::raw(name),
        power_advice(&scheme, needs_balanced_plan()),
    );
}

fn disk_item(items: &mut Vec<Item>, system: &Disk) {
    if system.total == 0 {
        return;
    }
    let (de, en) = sizes(system.free);
    let low = system.free.saturating_mul(100) / system.total < 15;
    let slow = is_ssd(&system.name) == Some(false);
    let advice = if slow {
        Some(t!(
            "Windows liegt auf einer Festplatte. Ein Umzug auf eine SSD bringt den größten spürbaren Gewinn.",
            "Windows is on a hard disk. Moving it to an SSD gives the biggest noticeable gain."
        ))
    } else {
        low.then(|| {
            t!(
                "Weniger als 15 % frei. Unter „Bereinigung“ Platz schaffen oder große Programme deinstallieren.",
                "Less than 15 % free. Free space under \"Cleanup\" or uninstall large programs."
            )
        })
    };
    finding(
        items,
        "check-disk",
        t!("Systemlaufwerk", "System drive"),
        Text::new(format!("{de} frei"), format!("{en} free")),
        advice,
    );
}

/// Working set per program name, largest first.
fn memory_users() -> Vec<(String, u64)> {
    let mut totals = std::collections::HashMap::<String, u64>::new();
    // SAFETY: the snapshot and process handles are closed below; structures carry their sizes.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return Vec::new() };
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            if let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, entry.th32ProcessID) {
                let mut counters = PROCESS_MEMORY_COUNTERS::default();
                let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
                if K32GetProcessMemoryInfo(process, &mut counters, size).as_bool() {
                    let end = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                    let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                    *totals.entry(name).or_default() += counters.WorkingSetSize as u64;
                }
                let _ = CloseHandle(process);
            }
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    let mut list: Vec<_> = totals.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    list
}

fn process_item(items: &mut Vec<Item>) {
    let users = memory_users();
    let Some((name, bytes)) = users.first() else { return };
    let (de, en) = sizes(*bytes);
    let mut row = item(
        "check-processes",
        &group(),
        t!("Größter Speicherverbraucher", "Largest memory user"),
        Text::new(format!("{name} ({de})"), format!("{name} ({en})")),
    );
    for (name, bytes) in users.iter().take(8) {
        let (de, _) = sizes(*bytes);
        detail(&mut row, Text::raw(name.clone()), de);
    }
    items.push(row);
}

pub(super) fn items(items: &mut Vec<Item>, system: Option<&Disk>) {
    screen_items(items);
    memory_item(items);
    power_item(items);
    if let Some(disk) = system {
        disk_item(items, disk);
    }
    process_item(items);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdicts() {
        assert!(refresh_too_low(60, 144));
        assert!(!refresh_too_low(59, 60));
        assert!(!refresh_too_low(1, 60), "1 means hardware default");
        assert!(memory_advice(&[(6000, 4800), (6000, 4800)]).is_some());
        assert!(memory_advice(&[(4800, 6000), (4800, 6000)]).is_none(), "overclocked by EXPO");
        assert!(memory_advice(&[(0, 0), (0, 0)]).is_none());
        assert!(memory_advice(&[(5600, 5600)]).is_some(), "single module");
        assert!(power_advice(POWER_SAVER, false).is_some());
        assert!(power_advice(HIGH_PERFORMANCE, false).is_none());
        assert!(power_advice(HIGH_PERFORMANCE, true).is_some());
    }

    #[test]
    fn live_readings_are_plausible() {
        for (width, height, current, best) in screens() {
            assert!(width > 0 && height > 0 && best >= current);
        }
        assert!(memory_users().first().is_some_and(|(_, bytes)| *bytes > 0));
    }
}
