//! Read only facts about this PC (registry and SetupAPI, no WMI).
use omni_core::util::compare_versions;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_ALLCLASSES, DIGCF_PRESENT, SETUP_DI_REGISTRY_PROPERTY, SP_DEVINFO_DATA, SPDRP_CLASS,
    SPDRP_DEVICEDESC, SPDRP_DRIVER, SPDRP_FRIENDLYNAME, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo,
    SetupDiGetClassDevsW, SetupDiGetDeviceRegistryPropertyW,
};
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

const BIOS_KEY: &str = r"HARDWARE\DESCRIPTION\System\BIOS";
const UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
const UNINSTALL32: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";

#[derive(Debug, Default, Clone)]
pub struct Machine {
    pub manufacturer: String,
    pub board_manufacturer: String,
    pub board: String,
    pub model: String,
    pub bios_version: String,
}

fn value(key: &Key, name: &str) -> String {
    key.get_string(name).map(|s| s.trim().to_string()).unwrap_or_default()
}

pub fn machine() -> Machine {
    let Ok(k) = LOCAL_MACHINE.open(BIOS_KEY) else { return Machine::default() };
    Machine {
        manufacturer: value(&k, "SystemManufacturer"),
        board_manufacturer: value(&k, "BaseBoardManufacturer"),
        board: value(&k, "BaseBoardProduct"),
        model: value(&k, "SystemProductName"),
        bios_version: value(&k, "BIOSVersion"),
    }
}

pub fn windows_build() -> u32 {
    LOCAL_MACHINE
        .open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .map(|k| value(&k, "CurrentBuildNumber"))
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

#[derive(Debug, Default, Clone)]
pub struct Program {
    pub name: String,
    pub version: String,
    pub location: String,
}

/// `user` adds HKCU entries. Their paths must never be executed: HKCU is user writable.
pub fn programs(user: bool) -> Vec<Program> {
    let mut roots = vec![(LOCAL_MACHINE, UNINSTALL), (LOCAL_MACHINE, UNINSTALL32)];
    if user {
        roots.push((CURRENT_USER, UNINSTALL));
    }
    let mut out = Vec::new();
    for (hive, path) in roots {
        let Ok(root) = hive.open(path) else { continue };
        let Ok(names) = root.keys() else { continue };
        for name in names {
            let Ok(k) = root.open(&name) else { continue };
            let display = value(&k, "DisplayName");
            if !display.is_empty() {
                out.push(Program {
                    name: display,
                    version: value(&k, "DisplayVersion"),
                    location: value(&k, "InstallLocation"),
                });
            }
        }
    }
    out
}

/// Highest version among the entries whose name starts with `prefix`.
pub fn program_version(programs: &[Program], prefix: &str) -> String {
    let p = prefix.to_lowercase();
    programs
        .iter()
        .filter(|e| e.name.to_lowercase().starts_with(&p))
        .map(|e| e.version.clone())
        .max_by(|a, b| compare_versions(a, b))
        .unwrap_or_default()
}

/// True when a Store package whose name contains `needle` is registered for the current user.
pub fn store_app(needle: &str) -> bool {
    let path = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages";
    let needle = needle.to_lowercase();
    CURRENT_USER
        .open(path)
        .and_then(|k| k.keys().map(|mut n| n.any(|n| n.to_lowercase().contains(&needle))))
        .unwrap_or(false)
}

#[derive(Debug, Default, Clone)]
pub struct Driver {
    /// Upper case device class ("NET", "MEDIA").
    pub class: String,
    pub provider: String,
    pub device: String,
    pub version: String,
    /// (year, month, day)
    pub date: Option<(i32, u32, u32)>,
}

/// "M-D-YYYY" as stored in the class key.
pub fn parse_driver_date(s: &str) -> Option<(i32, u32, u32)> {
    let mut it = s.trim().split(['-', '/']);
    let m: u32 = it.next()?.parse().ok()?;
    let d: u32 = it.next()?.parse().ok()?;
    let y: i32 = it.next()?.parse().ok()?;
    ((1..=12).contains(&m) && (1..=31).contains(&d) && (1980..3000).contains(&y)).then_some((y, m, d))
}

/// Drivers of the devices that are present right now.
pub fn drivers() -> Vec<Driver> {
    let mut out = Vec::new();
    // SAFETY: the device list is destroyed below; every buffer is passed with its length.
    unsafe {
        let Ok(set) = SetupDiGetClassDevsW(None, None, None, DIGCF_ALLCLASSES | DIGCF_PRESENT) else { return out };
        for index in 0..10_000 {
            let mut info = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            if SetupDiEnumDeviceInfo(set, index, &mut info).is_err() {
                break;
            }
            let prop = |p: SETUP_DI_REGISTRY_PROPERTY| {
                let mut buf = [0u8; 1024];
                let mut len = 0u32;
                if SetupDiGetDeviceRegistryPropertyW(set, &info, p, None, Some(&mut buf), Some(&mut len)).is_err() {
                    return String::new();
                }
                let units: Vec<u16> = buf[..(len as usize).min(buf.len())]
                    .as_chunks::<2>().0.iter()
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .take_while(|c| *c != 0)
                    .collect();
                String::from_utf16_lossy(&units)
            };
            let key = prop(SPDRP_DRIVER);
            if key.is_empty() {
                continue;
            }
            let Ok(k) = LOCAL_MACHINE.open(format!(r"SYSTEM\CurrentControlSet\Control\Class\{key}")) else { continue };
            let version = value(&k, "DriverVersion");
            if version.is_empty() {
                continue;
            }
            let friendly = prop(SPDRP_FRIENDLYNAME);
            out.push(Driver {
                class: prop(SPDRP_CLASS).to_uppercase(),
                provider: value(&k, "ProviderName"),
                device: if friendly.is_empty() { prop(SPDRP_DEVICEDESC) } else { friendly },
                version,
                date: parse_driver_date(&value(&k, "DriverDate")),
            });
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_dates() {
        assert_eq!(parse_driver_date("3-9-2024"), Some((2024, 3, 9)));
        assert_eq!(parse_driver_date("13-9-2024"), None);
        assert_eq!(parse_driver_date("junk"), None);
    }
}
