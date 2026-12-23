//! Live metrics, hardware facts and maintenance.
use std::collections::HashMap;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, Instant};

use omni_core::job::Maintenance;
use omni_core::util::format_bytes;
use omni_core::{Ctx, Item, Lang, Report, ScanResult, Severity, Status, Text, t};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, SYSTEMTIME};
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDiskFreeSpaceExW, GetDriveTypeW,
    GetLogicalDrives, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery,
    STORAGE_PROPERTY_QUERY, StorageDeviceSeekPenaltyProperty,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::SystemInformation::{
    GetSystemTimeAsFileTime, GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::core::PCWSTR;
use windows_registry::{Key, LOCAL_MACHINE};

use crate::{paths, proc};

mod checks;
mod network;
pub(crate) mod restore;
pub(crate) mod wmi;
pub(crate) use checks::needs_balanced_plan;

/// Time of the last reading and (received, sent) bytes per interface.
type NetSample = (Instant, HashMap<u64, (u64, u64)>);

#[derive(Clone, Debug, Default)]
pub struct Disk {
    /// "C:"
    pub name: String,
    pub total: u64,
    pub free: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Metrics {
    /// 0..=100
    pub cpu: f32,
    pub mem_used: u64,
    pub mem_total: u64,
    pub disks: Vec<Disk>,
    /// bytes per second since the previous sample
    pub net_down: u64,
    pub net_up: u64,
    pub uptime_secs: u64,
    pub processes: u32,
}

/// Cheap periodic sampling (no WMI, no process spawning).
#[derive(Default)]
pub struct Sampler {
    /// Idle and total processor time of the previous sample.
    cpu: Option<(u64, u64)>,
    /// Received and sent bytes per adapter (LUID).
    net: Option<NetSample>,
}

impl Sampler {
    pub fn sample(&mut self) -> Metrics {
        let mut m = Metrics {
            disks: fixed_disks(),
            // SAFETY: no arguments.
            uptime_secs: unsafe { GetTickCount64() } / 1000,
            ..Metrics::default()
        };
        if let Some(now) = cpu_times() {
            if let Some((idle, total)) = self.cpu {
                m.cpu = cpu_percent(now.0.saturating_sub(idle), now.1.saturating_sub(total));
            }
            self.cpu = Some(now);
        }
        (m.mem_used, m.mem_total) = memory();
        m.processes = process_count();
        if let Some(now) = adapter_bytes() {
            let at = Instant::now();
            if let Some((then, before)) = &self.net {
                (m.net_down, m.net_up) = rates(before, &now, at.duration_since(*then));
            }
            self.net = Some((at, now));
        }
        m
    }
}

fn filetime(t: FILETIME) -> u64 {
    (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
}

fn cpu_times() -> Option<(u64, u64)> {
    let (mut idle, mut kernel, mut user) = Default::default();
    // SAFETY: three valid out pointers.
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    // Kernel time includes idle time.
    Some((filetime(idle), filetime(kernel) + filetime(user)))
}

fn cpu_percent(idle: u64, total: u64) -> f32 {
    if total == 0 {
        return 0.0;
    }
    (total.saturating_sub(idle) as f64 / total as f64 * 100.0).clamp(0.0, 100.0) as f32
}

/// Used and total physical memory.
fn memory() -> (u64, u64) {
    let mut status =
        MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: the structure carries its size.
    if unsafe { GlobalMemoryStatusEx(&mut status) }.is_err() {
        return (0, 0);
    }
    (status.ullTotalPhys.saturating_sub(status.ullAvailPhys), status.ullTotalPhys)
}

fn process_count() -> u32 {
    let size = size_of::<PERFORMANCE_INFORMATION>() as u32;
    let mut info = PERFORMANCE_INFORMATION { cb: size, ..Default::default() };
    // SAFETY: the buffer has the given size.
    if unsafe { GetPerformanceInfo(&mut info, size) }.is_err() {
        return 0;
    }
    info.ProcessCount
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn fixed_disks() -> Vec<Disk> {
    const DRIVE_FIXED: u32 = 3;
    // SAFETY: no arguments.
    let mask = unsafe { GetLogicalDrives() };
    (0u8..26)
        .filter(|i| mask & (1 << i) != 0)
        .filter_map(|i| {
            let name = format!("{}:", char::from(b'A' + i));
            let root = wide(Path::new(&format!("{name}\\")));
            let (mut total, mut free) = (0u64, 0u64);
            // SAFETY: NUL terminated path and valid out pointers.
            unsafe {
                if GetDriveTypeW(PCWSTR(root.as_ptr())) != DRIVE_FIXED {
                    return None;
                }
                GetDiskFreeSpaceExW(PCWSTR(root.as_ptr()), None, Some(&mut total), Some(&mut free))
                    .ok()?;
            }
            Some(Disk { name, total, free })
        })
        .collect()
}

/// Byte counters of connected hardware adapters. Virtual and filter interfaces would count the
/// same traffic again.
fn adapter_bytes() -> Option<HashMap<u64, (u64, u64)>> {
    const HARDWARE: u8 = 1;
    const FILTER: u8 = 2;
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: the table is allocated by the API, holds NumEntries rows and is freed below.
    unsafe {
        if GetIfTable2(&mut table).is_err() || table.is_null() {
            return None;
        }
        let rows = std::slice::from_raw_parts(
            (&raw const (*table).Table).cast::<windows::Win32::NetworkManagement::IpHelper::MIB_IF_ROW2>(),
            (*table).NumEntries as usize,
        );
        let out = rows
            .iter()
            .filter(|r| {
                let flags = r.InterfaceAndOperStatusFlags._bitfield;
                flags & HARDWARE != 0 && flags & FILTER == 0 && r.OperStatus.0 == 1
            })
            .map(|r| (r.InterfaceLuid.Value, (r.InOctets, r.OutOctets)))
            .collect();
        FreeMibTable(table as *const _);
        Some(out)
    }
}

fn rates(
    before: &HashMap<u64, (u64, u64)>,
    now: &HashMap<u64, (u64, u64)>,
    elapsed: Duration,
) -> (u64, u64) {
    let secs = elapsed.as_secs_f64();
    if secs <= 0.0 {
        return (0, 0);
    }
    let (mut down, mut up) = (0u64, 0u64);
    for (id, (i, o)) in now {
        if let Some((pi, po)) = before.get(id) {
            down += i.saturating_sub(*pi);
            up += o.saturating_sub(*po);
        }
    }
    ((down as f64 / secs) as u64, (up as f64 / secs) as u64)
}

/// Windows servicing or Windows Update are waiting for a restart.
pub(crate) fn pending_reboot() -> bool {
    [
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending",
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired",
    ]
    .iter()
    .any(|k| LOCAL_MACHINE.open(k).is_ok())
}

fn reg_text(key: &Option<Key>, name: &str) -> String {
    key.as_ref().and_then(|k| k.get_string(name).ok()).unwrap_or_default().trim().to_string()
}

fn open(path: &str) -> Option<Key> {
    LOCAL_MACHINE.open(path).ok()
}

/// Windows 11 still calls itself "Windows 10" in the registry.
fn product_name(registry: &str, build: u32) -> String {
    if build >= 22_000 && !registry.contains("Server") {
        registry.replace("Windows 10", "Windows 11")
    } else {
        registry.to_string()
    }
}

fn item(id: &str, group: &Text, title: Text, subtitle: Text) -> Item {
    Item { id: id.into(), group: group.clone(), title, subtitle, ..Item::default() }
}

fn detail(item: &mut Item, label: Text, value: impl Into<String>) {
    let value = value.into();
    if !value.is_empty() {
        item.details.push((label, Text::raw(value)));
    }
}

fn sizes(bytes: u64) -> (String, String) {
    (format_bytes(bytes, Lang::De), format_bytes(bytes, Lang::En))
}

fn device_items(items: &mut Vec<Item>) {
    let group = t!("Gerät", "Device");

    let key = open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let build = reg_text(&key, "CurrentBuild");
    let name = product_name(&reg_text(&key, "ProductName"), build.parse().unwrap_or(0));
    let release = reg_text(&key, "DisplayVersion");
    let patch = key.as_ref().and_then(|k| k.get_u32("UBR").ok());
    let full = patch.map_or_else(|| build.clone(), |p| format!("{build}.{p}"));
    let mut windows = item(
        "windows",
        &group,
        Text::raw(name),
        Text::raw(format!("{release} (Build {full})").trim().to_string()),
    );
    detail(&mut windows, t!("Version", "Version"), release);
    detail(&mut windows, t!("Build", "Build"), full);
    items.push(windows);

    let bios = open(r"HARDWARE\DESCRIPTION\System\BIOS");
    let maker = reg_text(&bios, "SystemManufacturer");
    let product = reg_text(&bios, "SystemProductName");
    let mut model =
        item("model", &group, t!("Computermodell", "Computer model"), Text::raw(format!("{maker} {product}").trim().to_string()));
    detail(&mut model, t!("Hersteller", "Manufacturer"), maker);
    detail(&mut model, t!("Modell", "Model"), product);
    detail(&mut model, t!("Hauptplatine", "Mainboard"), reg_text(&bios, "BaseBoardProduct"));
    items.push(model);

    let version = reg_text(&bios, "BIOSVersion");
    let mut firmware = item("bios", &group, t!("BIOS-Version", "BIOS version"), Text::raw(version.clone()));
    detail(&mut firmware, t!("Version", "Version"), version);
    detail(&mut firmware, t!("Datum", "Date"), reg_text(&bios, "BIOSReleaseDate"));
    items.push(firmware);
}

fn hardware_items(items: &mut Vec<Item>) {
    let group = t!("Hardware", "Hardware");

    let cpu = open(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0");
    let name = reg_text(&cpu, "ProcessorNameString");
    let mut processor = item("cpu", &group, t!("Prozessor", "Processor"), Text::raw(name));
    let threads = std::thread::available_parallelism().map_or(0, |n| n.get());
    detail(&mut processor, t!("Logische Prozessoren", "Logical processors"), threads.to_string());
    items.push(processor);

    let (_, total) = memory();
    let (de, en) = sizes(total);
    let mut ram = item("ram", &group, t!("Arbeitsspeicher", "Memory"), Text::new(de, en));
    ram.size = Some(total);
    items.push(ram);

    let class = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    let adapters = (0..32).filter_map(|i| open(&format!("{class}\\{i:04}")));
    let mut seen = Vec::new();
    for key in adapters.map(Some) {
        let name = reg_text(&key, "DriverDesc");
        let device = reg_text(&key, "MatchingDeviceId").to_lowercase();
        // Remote desktop and other software adapters are not hardware.
        if name.is_empty() || device.starts_with("root\\") || device.starts_with("swd\\") {
            continue;
        }
        if seen.contains(&name) {
            continue;
        }
        let mut gpu = item(
            &format!("gpu-{}", seen.len()),
            &group,
            t!("Grafikkarte", "Graphics card"),
            Text::raw(name.clone()),
        );
        detail(&mut gpu, t!("Treiberversion", "Driver version"), reg_text(&key, "DriverVersion"));
        detail(&mut gpu, t!("Treiberdatum", "Driver date"), reg_text(&key, "DriverDate"));
        items.push(gpu);
        seen.push(name);
    }
}

/// `HealthStatus` of `MSFT_PhysicalDisk`.
fn health(code: &str) -> (Severity, Text) {
    match code {
        "0" => (Severity::Good, t!("in Ordnung", "healthy")),
        "1" => (Severity::Warn, t!("Warnung", "warning")),
        "2" => (Severity::Critical, t!("fehlerhaft", "unhealthy")),
        _ => (Severity::Neutral, t!("Zustand unbekannt", "health unknown")),
    }
}

fn drive_items(items: &mut Vec<Item>, notes: &mut Vec<(Severity, Text)>) {
    let group = t!("Laufwerke", "Drives");
    let physical = wmi::query(
        r"root\Microsoft\Windows\Storage",
        "SELECT FriendlyName, MediaType, HealthStatus, Size FROM MSFT_PhysicalDisk",
        &["FriendlyName", "MediaType", "HealthStatus", "Size"],
    );
    match physical {
        Some(rows) => {
            for (i, row) in rows.iter().enumerate() {
                let [name, media, state, size] = row.as_slice() else { continue };
                let kind = match media.as_str() {
                    "3" => "HDD",
                    "4" => "SSD",
                    _ => "",
                };
                let size: u64 = size.parse().unwrap_or(0);
                let (de, en) = sizes(size);
                let mut disk = item(
                    &format!("disk-{i}"),
                    &group,
                    Text::raw(name.clone()),
                    Text::new(format!("{kind} {de}"), format!("{kind} {en}")),
                );
                disk.size = Some(size);
                let (severity, label) = health(state);
                disk.details.push((t!("Zustand", "Health"), label.clone()));
                disk.tag = Some((severity, label));
                detail(&mut disk, t!("Typ", "Type"), kind);
                items.push(disk);
            }
        }
        None => notes.push((
            Severity::Neutral,
            t!(
                "Laufwerkszustand nicht lesbar (Administratorrechte nötig).",
                "Drive health cannot be read (administrator rights needed)."
            ),
        )),
    }
    for d in fixed_disks() {
        let ((total_de, total_en), (free_de, free_en)) = (sizes(d.total), sizes(d.free));
        let name = &d.name;
        let mut volume = item(
            &format!("volume-{}", name.trim_end_matches(':')),
            &group,
            t!("Laufwerk {name}", "Drive {name}"),
            Text::new(
                format!("{free_de} von {total_de} frei"),
                format!("{free_en} of {total_en} free"),
            ),
        );
        volume.size = Some(d.total);
        if d.total > 0 && d.free < d.total / 10 {
            volume.tag = Some((Severity::Warn, t!("fast voll", "almost full")));
        }
        items.push(volume);
    }
}

fn duration_text(secs: u64) -> Text {
    let (days, hours, minutes) = (secs / 86_400, secs / 3600 % 24, secs / 60 % 60);
    t!("{days} T {hours} Std. {minutes} Min.", "{days} d {hours} h {minutes} min")
}

/// Local date and time `secs` ago.
fn local_time_ago(secs: u64) -> Option<SYSTEMTIME> {
    // SAFETY: plain value call; the conversions get valid in and out pointers.
    unsafe {
        let then = filetime(GetSystemTimeAsFileTime()).checked_sub(secs.checked_mul(10_000_000)?)?;
        let then = FILETIME { dwLowDateTime: then as u32, dwHighDateTime: (then >> 32) as u32 };
        let mut utc = SYSTEMTIME::default();
        FileTimeToSystemTime(&then, &mut utc).ok()?;
        let mut local = SYSTEMTIME::default();
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
        Some(local)
    }
}

fn state_items(items: &mut Vec<Item>) {
    let group = t!("Zustand", "State");

    let mut power = SYSTEM_POWER_STATUS::default();
    // SAFETY: valid out pointer.
    if unsafe { GetSystemPowerStatus(&mut power) }.is_ok()
        && power.BatteryFlag & 128 == 0
        && power.BatteryLifePercent <= 100
    {
        let percent = power.BatteryLifePercent;
        let source = if power.ACLineStatus == 1 {
            t!("Netzbetrieb", "plugged in")
        } else {
            t!("Akkubetrieb", "on battery")
        };
        let mut battery = item(
            "battery",
            &group,
            t!("Akku", "Battery"),
            Text::new(format!("{percent} %, {}", source.de), format!("{percent} %, {}", source.en)),
        );
        if percent < 20 && power.ACLineStatus != 1 {
            battery.tag = Some((Severity::Warn, t!("niedrig", "low")));
        }
        items.push(battery);
    }

    let pending = pending_reboot();
    let mut reboot = item(
        "reboot",
        &group,
        t!("Neustart", "Restart"),
        if pending {
            t!("Windows wartet auf einen Neustart.", "Windows is waiting for a restart.")
        } else {
            t!("Kein Neustart ausstehend.", "No restart pending.")
        },
    );
    reboot.tag = Some(if pending {
        (Severity::Warn, t!("ausstehend", "pending"))
    } else {
        (Severity::Good, t!("nicht nötig", "not needed"))
    });
    items.push(reboot);

    // SAFETY: no arguments.
    let uptime = unsafe { GetTickCount64() } / 1000;
    let subtitle = match local_time_ago(uptime) {
        Some(t) => {
            let (y, mo, d, h, mi) = (t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute);
            Text::new(
                format!("{d:02}.{mo:02}.{y} {h:02}:{mi:02}"),
                format!("{y}-{mo:02}-{d:02} {h:02}:{mi:02}"),
            )
        }
        None => duration_text(uptime),
    };
    let mut boot = item("boot", &group, t!("Letzter Start", "Last boot"), subtitle);
    boot.details.push((t!("Laufzeit", "Uptime"), duration_text(uptime)));
    items.push(boot);
}

pub fn status(ctx: &Ctx) -> ScanResult {
    let mut result = ScanResult::default();
    if !ctx.cancelled() {
        // First, because it is what can be acted on.
        let windows = paths::windows_dir();
        let disks = fixed_disks();
        let system = disks.iter().find(|d| windows.to_string_lossy().to_uppercase().starts_with(&d.name.to_uppercase()));
        checks::items(&mut result.items, system);
    }
    device_items(&mut result.items);
    if !ctx.cancelled() {
        hardware_items(&mut result.items);
    }
    if !ctx.cancelled() {
        drive_items(&mut result.items, &mut result.notes);
    }
    if !ctx.cancelled() {
        state_items(&mut result.items);
    }
    result
}

/// `Some(true)` for drives without seek penalty; `None` when the drive does not say.
fn is_ssd(drive: &str) -> Option<bool> {
    let path = wide(Path::new(&format!(r"\\.\{drive}")));
    // SAFETY: NUL terminated path; no access rights are needed for the property query.
    let handle: HANDLE = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        )
    }
    .ok()?;
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        ..Default::default()
    };
    let mut answer = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let mut returned = 0u32;
    // SAFETY: both buffers are passed with their exact sizes.
    let ok = unsafe {
        let ok = DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&raw const query).cast()),
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some((&raw mut answer).cast()),
            size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
            Some(&mut returned),
            None,
        );
        let _ = CloseHandle(handle);
        ok
    };
    ok.ok()?;
    (returned as usize >= size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>())
        .then_some(!answer.IncursSeekPenalty)
}

fn run_tool(ctx: &Ctx, tool: &str, args: &[&str], done: Text) -> (Status, Text) {
    let timeout = Duration::from_secs(1800);
    match proc::run(&paths::tool(tool), args, timeout, &ctx.cancel, |_| {}) {
        Ok(out) if out.cancelled => (Status::Cancelled, t!("abgebrochen", "cancelled")),
        Ok(out) if out.ok() => (Status::Done, done),
        Ok(out) => {
            let (code, line) = (out.code, out.last_line());
            (Status::Failed, t!("Fehler {code}: {line}", "Error {code}: {line}"))
        }
        Err(e) => (Status::Failed, Text::raw(e.to_string())),
    }
}

fn trim(ctx: &Ctx, report: &mut Report) {
    let disks = fixed_disks();
    let total = disks.len().max(1);
    let mut any = false;
    for (i, disk) in disks.iter().enumerate() {
        let name = disk.name.as_str();
        if is_ssd(name) != Some(true) {
            continue;
        }
        any = true;
        let title = t!("TRIM {name}", "TRIM {name}");
        if ctx.cancelled() {
            report.push(title, Status::Cancelled, t!("abgebrochen", "cancelled"));
        } else if ctx.dry_run {
            report.push(title, Status::Planned, t!("würde ausgeführt", "would run"));
        } else {
            ctx.progress(i as f32 / total as f32, title.clone());
            let (status, message) =
                run_tool(ctx, "defrag.exe", &[name, "/L"], t!("ausgeführt", "done"));
            report.push(title, status, message);
        }
    }
    if !any {
        report.push(
            t!("TRIM", "TRIM"),
            Status::Skipped,
            t!("Keine SSD erkannt", "No SSD detected"),
        );
    }
}

pub fn maintain(ctx: &Ctx, task: Maintenance) -> Report {
    let mut report = Report::default();
    let title = match task {
        Maintenance::Trim => {
            trim(ctx, &mut report);
            return report;
        }
        // Only measures, so it also runs in a dry run.
        Maintenance::NetworkTest => return network::test(ctx),
        Maintenance::RestorePoint => t!("Wiederherstellungspunkt", "Restore point"),
        Maintenance::FlushDns => t!("DNS-Cache leeren", "Flush DNS cache"),
    };
    let (status, message) = if ctx.cancelled() {
        (Status::Cancelled, t!("abgebrochen", "cancelled"))
    } else if ctx.dry_run {
        (Status::Planned, t!("würde ausgeführt", "would run"))
    } else {
        ctx.progress(None, title.clone());
        match task {
            Maintenance::RestorePoint => restore::create(),
            _ => run_tool(ctx, "ipconfig.exe", &["/flushdns"], t!("geleert", "flushed")),
        }
    };
    report.push(title, status, message);
    report
}

#[cfg(test)]
#[path = "system/tests.rs"]
mod tests;
