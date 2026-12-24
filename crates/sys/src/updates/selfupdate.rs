//! OmniTune updates itself from the GitHub release: download into Program Files, check the
//! SHA-256, unpack, then hand over to the installer of the new package.
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use omni_core::job::Source;
use omni_core::settings::MachineSettings;
use omni_core::util::compare_versions;
use omni_core::{Cancel, Ctx, Status, Text, product, t};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{Candidate, Priority, Run, Scanned, http};
use crate::{paths, store};

#[derive(Debug, Default, Deserialize)]
struct Release {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Debug, Default, Deserialize)]
struct Asset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
}

#[derive(Debug, PartialEq, Eq)]
struct Offer {
    version: String,
    zip: String,
    sha: String,
}

fn semver(tag: &str) -> Option<&str> {
    let version = tag.strip_prefix('v').unwrap_or(tag);
    let parts: Vec<&str> = version.split('.').collect();
    let numeric =
        |p: &&str| !p.is_empty() && p.len() <= 9 && p.chars().all(|c| c.is_ascii_digit());
    (parts.len() == 3 && parts.iter().all(numeric)).then_some(version)
}

const LEGACY_REPO: &str = "P3rc1v4l/UpdateCenter";

/// `Ok(None)`: up to date.
fn offer(release: &Release, current: &str) -> Result<Option<Offer>, Text> {
    let tag = &release.tag_name;
    let Some(version) = semver(tag) else {
        return Err(t!("ungültige Versionsmarke {tag:?}", "invalid release tag {tag:?}"));
    };
    if !compare_versions(version, current).is_gt() {
        return Ok(None);
    }
    // Releases published before the repository was renamed may still carry the old address.
    let bases = [product::REPO, LEGACY_REPO]
        .map(|repo| format!("https://github.com/{repo}/releases/download/"));
    let url = |name: &str| {
        release
            .assets
            .iter()
            .find(|a| a.name == name && bases.iter().any(|b| a.browser_download_url.starts_with(b)))
            .map(|a| a.browser_download_url.clone())
    };
    let package = ["OmniTune", "UpdateCenter"].iter().find_map(|name| {
        let zip = format!("{name}-v{version}.zip");
        url(&zip).zip(url(&format!("{zip}.sha256")))
    });
    match package {
        Some((zip, sha)) => {
            Ok(Some(Offer { version: version.to_string(), zip, sha }))
        }
        _ => Err(t!(
            "Version {version} ist unvollständig veröffentlicht",
            "release {version} is incomplete"
        )),
    }
}

/// `Ok(None)`: up to date or nothing published yet.
fn check(current: &str) -> Result<Option<Offer>, Text> {
    let url = format!("https://api.github.com/repos/{}/releases/latest", product::REPO);
    let body = match http::get_text(&url, true, Duration::from_secs(30)) {
        Ok(body) => body,
        Err(http::Error::NotFound) => return Ok(None),
        Err(e) => return Err(t!("GitHub nicht erreichbar: {e}", "GitHub not reachable: {e}")),
    };
    let release: Release = serde_json::from_str(&body)
        .map_err(|e| t!("Antwort nicht lesbar: {e}", "unreadable answer: {e}"))?;
    offer(&release, current)
}

pub(super) fn scan(_ctx: &Ctx, _settings: &MachineSettings) -> Scanned {
    Ok(check(product::VERSION)?
        .into_iter()
        .map(|o| {
            let mut c = Candidate::new(Source::OmniTune, "self", Text::raw(product::NAME), Priority::Critical);
            c.from = product::VERSION.into();
            c.to = o.version;
            c
        })
        .collect())
}

fn asset_host(host: &str) -> bool {
    matches!(
        host,
        "github.com" | "objects.githubusercontent.com" | "release-assets.githubusercontent.com"
    )
}

/// First word of a `.sha256` file.
fn expected_hash(text: &str) -> Option<String> {
    let word = text.trim_start_matches('\u{feff}').split_whitespace().next()?.to_ascii_lowercase();
    (word.len() == 64 && word.chars().all(|c| c.is_ascii_hexdigit())).then_some(word)
}

fn file_hash(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Unpacks `archive` into `target`; entries leaving the folder and links are rejected.
fn extract(archive: &Path, target: &Path) -> Result<(), String> {
    const LIMIT: u64 = 1 << 30;
    let text = |e: &dyn std::fmt::Display| e.to_string();
    let mut zip = zip::ZipArchive::new(File::open(archive).map_err(|e| text(&e))?)
        .map_err(|e| text(&e))?;
    if zip.len() > 10_000 {
        return Err("too many entries".into());
    }
    let mut total = 0u64;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| text(&e))?;
        // Windows PowerShell writes backslashes into archives.
        let name = entry.name().map_err(|e| text(&e))?.replace('\\', "/");
        let safe = !name.starts_with('/')
            && !name.contains(':')
            && name.split('/').all(|p| p != ".." && p != ".")
            && !entry.is_symlink();
        if !safe {
            return Err(format!("unsafe entry {name:?}"));
        }
        let path = name.split('/').filter(|p| !p.is_empty()).fold(target.to_path_buf(), |d, p| d.join(p));
        if name.ends_with('/') {
            fs::create_dir_all(&path).map_err(|e| text(&e))?;
            continue;
        }
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| text(&e))?;
        }
        let mut out = File::create(&path).map_err(|e| text(&e))?;
        let copied = std::io::copy(&mut (&mut entry).take(LIMIT - total + 1), &mut out)
            .map_err(|e| text(&e))?;
        total += copied;
        if total > LIMIT {
            return Err("package is too large".into());
        }
        out.flush().map_err(|e| text(&e))?;
    }
    Ok(())
}

/// The folder holding VERSION and Install.ps1: the package root or its single subfolder.
fn package_root(dir: &Path, version: &str) -> Result<PathBuf, String> {
    let subfolders = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir());
    let root = std::iter::once(dir.to_path_buf())
        .chain(subfolders)
        .find(|d| d.join("VERSION").is_file())
        .ok_or("package has no VERSION file")?;
    let found = fs::read_to_string(root.join("VERSION")).map_err(|e| e.to_string())?;
    if found.trim_start_matches('\u{feff}').trim() != version {
        return Err("package version does not match the release".into());
    }
    if !root.join("Install.ps1").is_file() {
        return Err("package has no installer".into());
    }
    Ok(root)
}

fn prepare(offer: &Offer, cancel: &Cancel) -> Result<PathBuf, String> {
    let text = |e: std::io::Error| e.to_string();
    let root = paths::program_files().join("OmniTune-Update");
    if store::is_reparse(&root) {
        return Err("OmniTune-Update is a link".into());
    }
    let work = root.join(&offer.version);
    if work.exists() {
        fs::remove_dir_all(&work).map_err(text)?;
    }
    fs::create_dir_all(&work).map_err(text)?;
    let zip = work.join("package.zip");
    let sha = work.join("package.sha256");
    let get = |url: &str, to: &Path, limit| {
        http::download(url, to, limit, cancel, asset_host).map_err(|e| e.to_string())
    };
    get(&offer.zip, &zip, 500 << 20)?;
    get(&offer.sha, &sha, 4096)?;
    let expected = expected_hash(&fs::read_to_string(&sha).map_err(text)?)
        .ok_or("unreadable checksum file")?;
    if file_hash(&zip).map_err(text)? != expected {
        return Err("checksum mismatch, update rejected".into());
    }
    let unpacked = work.join("x");
    extract(&zip, &unpacked)?;
    package_root(&unpacked, &offer.version)
}

/// Not waited for: the installer closes this program and replaces its files.
fn start_installer(root: &Path) -> std::io::Result<()> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let shell = paths::system32().join(r"WindowsPowerShell\v1.0");
    // Modules only from admin protected folders, not from the user's profile.
    let modules = format!(
        "{};{}",
        paths::program_files().join(r"WindowsPowerShell\Modules").display(),
        shell.join("Modules").display()
    );
    Command::new(shell.join("powershell.exe"))
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(root.join("Install.ps1"))
        .args(["-Quiet", "-NoLaunch"])
        .args(std::env::args().any(|a| a == "--scheduled").then_some("-Unattended"))
        .env("PSModulePath", modules)
        .current_dir(paths::system32())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(drop)
}

fn installed() -> bool {
    std::env::current_exe().is_ok_and(|exe| {
        exe.starts_with(paths::program_files())
            || exe.starts_with(paths::program_files_x86())
            || exe.starts_with(paths::install_dir())
    })
}

pub(super) fn apply(run: &mut Run<'_>, ids: &[String]) {
    for id in ids {
        if id != "self" {
            run.gone(id);
            continue;
        }
        let title = Text::raw(product::NAME);
        if !run.begin(&title) {
            continue;
        }
        if !installed() {
            run.finish(
                title,
                Status::Skipped,
                t!(
                    "läuft nicht aus dem Programmordner, Selbst-Update übersprungen",
                    "not running from Program Files, self-update skipped"
                ),
            );
            continue;
        }
        let offer = match check(product::VERSION) {
            Ok(Some(offer)) => offer,
            Ok(None) => {
                run.finish(title, Status::Skipped, t!("bereits aktuell", "already up to date"));
                continue;
            }
            Err(e) => {
                run.finish(title, Status::Failed, e);
                continue;
            }
        };
        let version = offer.version.clone();
        match prepare(&offer, &run.ctx.cancel)
            .and_then(|root| start_installer(&root).map_err(|e| e.to_string()))
        {
            Ok(()) => run.finish(
                title,
                Status::Done,
                t!(
                    "Version {version} geprüft, Installation gestartet",
                    "version {version} verified, installation started"
                ),
            ),
            Err(e) => {
                let status = if run.ctx.cancelled() { Status::Cancelled } else { Status::Failed };
                run.finish(title, status, Text::raw(e));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;

    fn release(tag: &str, base: &str) -> Release {
        let asset = |name: String| Asset {
            browser_download_url: format!("{base}/{tag}/{name}"),
            name,
        };
        let version = tag.trim_start_matches('v');
        Release {
            tag_name: tag.into(),
            assets: vec![
                asset(format!("OmniTune-v{version}.zip")),
                asset(format!("OmniTune-v{version}.zip.sha256")),
            ],
        }
    }

    const BASE: &str = "https://github.com/P3rc1v4l/OmniTune/releases/download";

    #[test]
    fn offers_only_newer_complete_releases_from_github() {
        let found = offer(&release("v2.1.0", BASE), "2.0.0").unwrap().unwrap();
        assert_eq!(found.version, "2.1.0");
        assert!(offer(&release("v2.0.0", BASE), "2.0.0").unwrap().is_none());
        assert!(offer(&release("v1.7.0", BASE), "2.0.0").unwrap().is_none());
        assert!(offer(&release("v2.1.0-rc1", BASE), "2.0.0").is_err());
        assert!(offer(&release("v2.1.0", "https://evil.test/x"), "2.0.0").is_err());
        assert!(semver("..").is_none() && semver("1.2.3.4").is_none());
    }

    #[test]
    fn checksum_file() {
        let hash = "A".repeat(64);
        assert_eq!(expected_hash(&format!("{hash}  x.zip\n")), Some("a".repeat(64)));
        assert_eq!(expected_hash("abc"), None);
    }

    fn zip_with(dir: &Path, entries: &[(&str, &str)]) -> PathBuf {
        let path = dir.join("t.zip");
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        for (name, content) in entries {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    #[test]
    fn extraction_and_package_checks() {
        let dir = std::env::temp_dir().join(format!("omni-self-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for evil in ["../evil.txt", "a/../../evil.txt", "..\\evil.txt", "/evil", "C:/evil"] {
            let zip = zip_with(&dir, &[(evil, "x")]);
            assert!(extract(&zip, &dir.join("bad")).is_err(), "{evil}");
        }
        let good = zip_with(&dir, &[("VERSION", "2.1.0\r\n"), ("Install.ps1", ""), ("src\\a.ps1", "")]);
        let out = dir.join("good");
        extract(&good, &out).unwrap();
        assert!(out.join("src").join("a.ps1").is_file());
        assert_eq!(package_root(&out, "2.1.0").unwrap(), out);
        assert!(package_root(&out, "2.2.0").is_err());
        fs::remove_file(out.join("Install.ps1")).unwrap();
        assert!(package_root(&out, "2.1.0").is_err());
        assert_eq!(file_hash(&good).unwrap().len(), 64);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// CI only (elevated, throwaway machine): the real path of a self update. The package is
    /// unpacked and its installer started while this process still holds the run lock.
    #[test]
    #[ignore = "installs OmniTune"]
    fn live_installer_waits_for_the_run_lock_and_installs() {
        use std::os::windows::fs::OpenOptionsExt;
        let Some(package) = std::env::var_os("OMNI_PACKAGE") else { return };
        let work = paths::program_files().join("OmniTune-Update").join("test");
        let _ = fs::remove_dir_all(&work);
        fs::create_dir_all(&work).unwrap();
        let unpacked = work.join("x");
        extract(Path::new(&package), &unpacked).unwrap();
        let root = package_root(&unpacked, product::VERSION).unwrap();
        let lock = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(store::lock_file().unwrap())
            .unwrap();
        let exe = paths::install_dir().join(product::EXE);
        let _ = fs::remove_file(&exe);
        start_installer(&root).unwrap();
        std::thread::sleep(Duration::from_secs(10));
        assert!(!exe.exists(), "the installer did not wait for the lock");
        drop(lock);
        let end = std::time::Instant::now() + Duration::from_secs(120);
        while !exe.exists() && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_secs(1));
        }
        assert!(exe.exists(), "not installed");
    }

}
