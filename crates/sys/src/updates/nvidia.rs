//! NVIDIA graphics driver: official lookup service, download from download.nvidia.com only,
//! signature check before the installer runs, backup of the current driver.
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use omni_core::job::Source;
use omni_core::settings::MachineSettings;
use omni_core::util::compare_versions;
use omni_core::{Cancel, Ctx, Level, Status, Text, t};
use regex::Regex;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GETIDLIST_FILTER_CLASS, CM_GETIDLIST_FILTER_PRESENT, CM_Get_Device_ID_ListW,
    CM_Get_Device_ID_List_SizeW, CR_SUCCESS,
};
use windows::core::w;
use windows_registry::LOCAL_MACHINE;

use super::{Candidate, Priority, Run, Scanned, http, trust, winsys};
use crate::{paths, proc, store};

const CLASSES: &str = r"SYSTEM\CurrentControlSet\Control\Class";
const LOOKUP: &str = "https://www.nvidia.com/Download/API/lookupValueSearch.aspx?TypeID=";

#[derive(Clone, Debug)]
struct Gpu {
    name: String,
    /// NVIDIA version like "621.01".
    version: String,
    inf: String,
}

#[derive(Clone, Debug)]
struct Driver {
    version: String,
    url: String,
    size: String,
}

/// Windows driver version "32.0.16.2101" to NVIDIA version "621.01" (the last five digits).
fn nvidia_version(windows: &str) -> Option<String> {
    let digits: String = windows.chars().filter(char::is_ascii_digit).collect();
    let last = digits.get(digits.len().checked_sub(5)?..)?;
    let major: u32 = last.get(..3)?.parse().ok()?;
    Some(format!("{major}.{}", last.get(3..)?))
}

/// Instance ids of the present display devices, including render only GPUs of hybrid laptops.
fn present_display_devices() -> Vec<String> {
    let filter = w!("{4d36e968-e325-11ce-bfc1-08002be10318}");
    let flags = CM_GETIDLIST_FILTER_CLASS | CM_GETIDLIST_FILTER_PRESENT;
    let mut length = 0u32;
    // SAFETY: the list buffer has the size reported by the first call.
    let list = unsafe {
        if CM_Get_Device_ID_List_SizeW(&mut length, filter, flags) != CR_SUCCESS {
            return Vec::new();
        }
        let mut list = vec![0u16; length as usize];
        if CM_Get_Device_ID_ListW(filter, &mut list, flags) != CR_SUCCESS {
            return Vec::new();
        }
        list
    };
    list.split(|c| *c == 0)
        .filter(|id| !id.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

fn is_nvidia_device(instance: &str) -> bool {
    instance.to_ascii_uppercase().starts_with(r"PCI\VEN_10DE")
}

fn gpu() -> Option<Gpu> {
    present_display_devices().iter().filter(|id| is_nvidia_device(id)).find_map(|id| {
        // "{class guid}\0001": the driver key of exactly this device.
        let driver = winsys::machine_value(
            &format!(r"SYSTEM\CurrentControlSet\Enum\{id}"),
            "Driver",
        );
        if driver.is_empty() {
            return None;
        }
        let key = LOCAL_MACHINE.open(format!(r"{CLASSES}\{driver}")).ok()?;
        Some(Gpu {
            name: winsys::value(&key, "DriverDesc"),
            version: nvidia_version(&winsys::value(&key, "DriverVersion"))?,
            inf: winsys::value(&key, "InfPath"),
        })
    })
}

/// (ParentID, Name, Value) of a lookup table.
fn parse_lookup(xml: &str) -> Vec<(String, String, String)> {
    static R: OnceLock<Option<Regex>> = OnceLock::new();
    let Some(re) = R.get_or_init(|| {
        Regex::new(
            r#"<LookupValue(?:\s+\w+="([^"]*)")?[^>]*>\s*<Name>([^<]*)</Name>\s*<Value>(\d+)</Value>"#,
        )
        .ok()
    }) else {
        return Vec::new();
    };
    re.captures_iter(xml)
        .map(|c| {
            let get = |i| c.get(i).map_or("", |m| m.as_str()).to_string();
            (get(1), get(2).replace("&amp;", "&"), get(3))
        })
        .collect()
}

/// Product series id and product id for the adapter name.
fn find_product(table: &[(String, String, String)], gpu: &str) -> Option<(String, String)> {
    let name = gpu.trim();
    let short = name.strip_prefix("NVIDIA ").unwrap_or(name);
    table
        .iter()
        .find(|(_, n, _)| n == name)
        .or_else(|| table.iter().find(|(_, n, _)| n == short))
        .filter(|(parent, _, _)| parent.chars().all(|c| c.is_ascii_digit()))
        .map(|(parent, _, value)| (parent.clone(), value.clone()))
}

fn trusted_url(url: &str) -> bool {
    url.strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(host, _)| trusted_host(host))
}

fn trusted_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    let plain = host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    plain && (host == "download.nvidia.com" || host.ends_with(".download.nvidia.com"))
}

fn parse_driver(json: &str) -> Result<Driver, String> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let info = &value["IDS"][0]["downloadInfo"];
    let field = |name: &str| info[name].as_str().unwrap_or("").to_string();
    let driver =
        Driver { version: field("Version"), url: field("DownloadURL"), size: field("DownloadURLFileSize") };
    // The version becomes part of a file name.
    let valid = !driver.version.is_empty()
        && driver.version.len() <= 12
        && driver.version.chars().all(|c| c.is_ascii_digit() || c == '.');
    if !valid {
        return Err("NVIDIA lookup returned no driver".into());
    }
    if !trusted_url(&driver.url) {
        return Err(format!("untrusted download address {}", driver.url));
    }
    Ok(driver)
}

fn latest(gpu: &str, studio: bool) -> Result<Driver, String> {
    let timeout = Duration::from_secs(60);
    let get = |url: &str| http::get_text(url, true, timeout).map_err(|e| e.to_string());
    let (series, product) = find_product(&parse_lookup(&get(&format!("{LOOKUP}3"))?), gpu)
        .ok_or_else(|| format!("'{gpu}' is not in the NVIDIA product list"))?;
    let build: u32 = winsys::machine_value(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "CurrentBuildNumber",
    )
    .parse()
    .unwrap_or(22000);
    let os_name = if build >= 22000 { "Windows 11" } else { "Windows 10 64-bit" };
    let os = parse_lookup(&get(&format!("{LOOKUP}4"))?)
        .into_iter()
        .find(|(_, n, _)| n == os_name)
        .ok_or_else(|| format!("'{os_name}' is not in the NVIDIA list"))?
        .2;
    let url = format!(
        "https://gfwsl.geforce.com/services_toolkit/services/com/nvidia/services/AjaxDriverService.php\
         ?func=DriverManualLookup&psid={series}&pfid={product}&osID={os}&languageCode=1033\
         &isWHQL=1&dch=1&upCRD={}&sort1=0&numberOfResults=1",
        u8::from(studio)
    );
    parse_driver(&get(&url)?)
}

/// The installed adapter and a newer driver, if there is one.
fn check(settings: &MachineSettings) -> Result<Option<(Gpu, Driver)>, Text> {
    let Some(gpu) = gpu() else { return Ok(None) };
    let driver = latest(&gpu.name, settings.nvidia_studio)
        .map_err(|e| t!("Treibersuche fehlgeschlagen: {e}", "driver lookup failed: {e}"))?;
    Ok(compare_versions(&driver.version, &gpu.version).is_gt().then_some((gpu, driver)))
}

pub(super) fn scan(_ctx: &Ctx, settings: &MachineSettings) -> Scanned {
    Ok(check(settings)?
        .into_iter()
        .map(|(gpu, driver)| {
            let mut c = Candidate::new(Source::Nvidia, "driver", Text::raw(&gpu.name), Priority::Important);
            c.from = gpu.version;
            c.to = driver.version;
            c.subtitle = if settings.nvidia_studio {
                Text::raw("Studio")
            } else {
                Text::raw("Game Ready")
            };
            if !driver.size.is_empty() {
                c.details.push((t!("Größe", "Size"), Text::raw(&driver.size)));
            }
            c
        })
        .collect())
}

/// Folder below Program Files: only administrators can write there, so nothing can be swapped
/// between the signature check and the start.
fn cache_dir() -> std::io::Result<PathBuf> {
    let root = paths::program_files().join("OmniTune-Update");
    if store::is_reparse(&root) {
        return Err(std::io::Error::other("OmniTune-Update is a link"));
    }
    let dir = root.join("nvidia");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn download(driver: &Driver, cancel: &Cancel) -> Result<PathBuf, String> {
    let dir = cache_dir().map_err(|e| e.to_string())?;
    let file = dir.join(format!("nvidia-{}.exe", driver.version));
    if !file.is_file() {
        let part = file.with_extension("part");
        http::download(&driver.url, &part, 3 << 30, cancel, trusted_host)
            .map_err(|e| e.to_string())
            .and_then(|()| fs::rename(&part, &file).map_err(|e| e.to_string()))
            .inspect_err(|_| {
                let _ = fs::remove_file(&part);
            })?;
    }
    trust::verify_signer(&file, "NVIDIA Corporation", true).inspect_err(|_| {
        let _ = fs::remove_file(&file);
    })?;
    Ok(file)
}

fn valid_inf(inf: &str) -> bool {
    let inf = inf.to_ascii_lowercase();
    inf.strip_prefix("oem")
        .and_then(|r| r.strip_suffix(".inf"))
        .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// Exports the installed driver package with pnputil; keeps the two newest backups.
fn backup_driver(gpu: &Gpu) -> Result<PathBuf, String> {
    if !valid_inf(&gpu.inf) {
        return Err(format!("no third party driver package ({})", gpu.inf));
    }
    let root = paths::machine_data().join("backups").join("drivers");
    let stamp = crate::history::local_time().replace([':', ' '], "-");
    let dir = root.join(format!("{stamp}-{}", gpu.version));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let target = dir.to_string_lossy().into_owned();
    let out = proc::run(
        &paths::tool("pnputil.exe"),
        &["/export-driver", &gpu.inf, &target],
        Duration::from_secs(600),
        &Cancel::default(),
        |_| {},
    )
    .map_err(|e| e.to_string())?;
    if !out.ok() {
        let _ = fs::remove_dir_all(&dir);
        return Err(format!("pnputil {}", out.code));
    }
    prune(&root, 2);
    Ok(dir)
}

fn prune(root: &Path, keep: usize) {
    let mut dirs: Vec<PathBuf> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && !store::is_reparse(p))
        .collect();
    // Names start with the date.
    dirs.sort();
    let old = dirs.len().saturating_sub(keep);
    for dir in dirs.into_iter().take(old) {
        let _ = fs::remove_dir_all(dir);
    }
}

fn install(run: &mut Run<'_>, gpu_before: &Gpu, driver: &Driver, title: Text) {
    if winsys::user_busy() {
        run.finish(
            title,
            Status::Skipped,
            t!("verschoben: Spiel oder Vollbild läuft", "postponed: a game or fullscreen app is running"),
        );
        return;
    }
    let version = &driver.version;
    run.ctx.progress(None, t!("Lade Treiber {version}", "Downloading driver {version}"));
    let file = match download(driver, &run.ctx.cancel) {
        Ok(file) => file,
        Err(e) => {
            let status = if run.ctx.cancelled() { Status::Cancelled } else { Status::Failed };
            run.finish(title, status, t!("Download: {e}", "download: {e}"));
            return;
        }
    };
    if run.settings.backup_drivers {
        run.ctx.progress(None, t!("Sichere den aktuellen Treiber", "Backing up the current driver"));
        match backup_driver(gpu_before) {
            Ok(dir) => {
                let dir = dir.display();
                run.ctx.log(Level::Ok, t!("Treiber gesichert nach {dir}", "Driver backed up to {dir}"));
            }
            Err(e) => run.ctx.log(
                Level::Warn,
                t!("Treibersicherung nicht möglich: {e}", "Driver backup not possible: {e}"),
            ),
        }
    }
    run.ctx.progress(None, t!("Installiere Treiber {version}", "Installing driver {version}"));
    // The package is a self extracting archive that passes these switches to setup.exe.
    let args = ["-s", "-noreboot", "-noeula", "-nofinish", "-nosplash"];
    let out = match proc::run(&file, &args, Duration::from_secs(2700), &Cancel::default(), |_| {}) {
        Ok(out) => out,
        Err(e) => {
            run.finish(title, Status::Failed, Text::raw(e.to_string()));
            return;
        }
    };
    let code = out.code;
    if gpu().is_some_and(|g| &g.version == version) {
        let _ = fs::remove_file(&file);
        let status = if code == 0 { Status::Done } else { Status::DoneRebootRequired };
        run.finish(title, status, t!("installiert", "installed"));
    } else if out.ok() {
        run.finish(
            title,
            Status::DoneRebootRequired,
            t!("installiert, aktiv nach dem Neustart", "installed, active after the restart"),
        );
    } else {
        run.finish(title, Status::Failed, t!("Setup meldet {code}", "setup reports {code}"));
    }
}

pub(super) fn apply(run: &mut Run<'_>, ids: &[String]) {
    for id in ids {
        if id != "driver" {
            run.gone(id);
            continue;
        }
        match check(run.settings) {
            Ok(Some((gpu, driver))) => {
                let title = Text::raw(&gpu.name);
                if run.begin(&title) {
                    install(run, &gpu, &driver, title);
                }
            }
            Ok(None) => run.gone(id),
            Err(e) => run.finish(Text::raw("NVIDIA"), Status::Failed, e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(nvidia_version("32.0.16.2101").as_deref(), Some("621.01"));
        assert_eq!(nvidia_version("32.0.15.6094").as_deref(), Some("560.94"));
        assert_eq!(nvidia_version("1.2"), None);
    }

    #[test]
    fn lookup_and_product() {
        let xml = r#"<?xml version="1.0"?><LookupValueSearch><LookupValues><LookupValue ParentID="120"><Name>GeForce RTX 3080</Name><Value>929</Value></LookupValue><LookupValue Code="10.0"><Name>Windows 11</Name><Value>135</Value></LookupValue></LookupValues></LookupValueSearch>"#;
        let table = parse_lookup(xml);
        assert_eq!(
            find_product(&table, "NVIDIA GeForce RTX 3080"),
            Some(("120".into(), "929".into()))
        );
        assert_eq!(table[1].2, "135");
        assert_eq!(find_product(&table, "NVIDIA GeForce RTX 9999"), None);
    }

    #[test]
    fn only_nvidia_downloads() {
        assert!(trusted_url("https://us.download.nvidia.com/Windows/621.01/x.exe"));
        for bad in [
            "http://us.download.nvidia.com/x.exe",
            "https://download.nvidia.com.evil.test/x.exe",
            "https://evildownload.nvidia.com.test/x",
            "https://us.download.nvidia.com@evil.test/x.exe",
            "https://evildownload.nvidia.com/x.exe",
        ] {
            assert!(!trusted_url(bad), "{bad}");
        }
        let ok = r#"{"IDS":[{"downloadInfo":{"Version":"621.01","DownloadURL":"https://us.download.nvidia.com/a.exe","DownloadURLFileSize":"900 MB"}}]}"#;
        assert_eq!(parse_driver(ok).unwrap().version, "621.01");
        assert!(parse_driver(&ok.replace("621.01", "..\\\\x")).is_err());
        assert!(parse_driver("{}").is_err());
    }

    #[test]
    fn nvidia_devices() {
        assert!(is_nvidia_device(r"PCI\VEN_10DE&DEV_2C05&SUBSYS_1\4&2"));
        assert!(!is_nvidia_device(r"PCI\VEN_1002&DEV_73BF\4&2"));
    }

    #[test]
    fn inf_names() {
        assert!(valid_inf("oem42.inf"));
        for bad in ["nv.inf", "oem.inf", "oem1.inf /x", r"..\oem1.inf"] {
            assert!(!valid_inf(bad), "{bad}");
        }
    }
}
