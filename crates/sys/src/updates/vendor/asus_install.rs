//! ASUS install: HTTPS download from *.asus.com, SHA-256 check, zip slip safe extraction into an
//! admin only folder, Authenticode check. Signed INF packages go to pnputil; packages with their
//! own setup are opened for the user, unelevated (ASUS documents no silent switches).
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use omni_core::{Cancel, Ctx, Level, Status, Text, t};
use regex::Regex;
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use super::asus::Install;
use super::launch::LaunchError;
use super::trust::{self, Signer};

const MAX_ENTRIES: usize = 50_000;
const MAX_UNPACKED: u64 = 8 * 1024 * 1024 * 1024;

/// Everything that touches the machine, replaceable in tests.
pub struct Io<'a> {
    pub download: &'a dyn Fn(&str, &Path, &Cancel) -> Result<(), String>,
    pub verify: &'a dyn Fn(&Path) -> Result<Signer, String>,
    /// Returns exit code (`None` = timeout or could not start).
    pub pnputil: &'a dyn Fn(&Path) -> Option<i32>,
    pub launch: &'a dyn Fn(&Path) -> Result<(), LaunchError>,
}

pub fn run_pnputil(inf: &Path) -> Option<i32> {
    let inf = inf.to_str()?;
    // A fresh token: a driver installation is never killed half way.
    let out = crate::proc::run(
        &crate::paths::tool("pnputil.exe"),
        &["/add-driver", inf, "/install"],
        Duration::from_secs(900),
        &Cancel::default(),
        |_| {},
    )
    .ok()?;
    (!out.timed_out).then(|| exit_code(out.code, &out.text()))
}

/// pnputil sometimes reports the needed restart only in its text.
fn exit_code(code: i32, output: &str) -> i32 {
    let text = output.to_lowercase();
    let reboot = ["reboot is needed", "reboot is required", "system reboot", "neustart erforderlich", "systemneustart"]
        .iter()
        .any(|m| text.contains(m));
    if code == 0 && reboot { 3010 } else { code }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PnpOutcome {
    Updated { reboot: bool },
    NoDevice,
    Failed(Option<i32>),
}

/// 0 ok, 3010/1641 ok + reboot, 259 = added but no device needed it.
pub fn pnputil_outcome(codes: &[Option<i32>]) -> PnpOutcome {
    if codes.is_empty() {
        return PnpOutcome::Failed(None);
    }
    if codes.iter().any(|c| matches!(c, Some(0 | 3010 | 1641))) {
        return PnpOutcome::Updated { reboot: codes.iter().any(|c| matches!(c, Some(3010 | 1641))) };
    }
    match codes.iter().find(|c| **c != Some(259)) {
        None => PnpOutcome::NoDevice,
        Some(bad) => PnpOutcome::Failed(*bad),
    }
}

pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        let n = io::Read::read(&mut file, &mut chunk)?;
        if n == 0 {
            break;
        }
        hash.update(&chunk[..n]);
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Every entry must stay inside `dest`; links and alternate data streams are refused.
pub fn extract_zip(zip_path: &Path, dest: &Path) -> Result<(), String> {
    let file = fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    if zip.len() > MAX_ENTRIES {
        return Err("too many zip entries".into());
    }
    let mut total = 0u64;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().map_err(|e| e.to_string())?.into_owned();
        let unsafe_entry = || format!("unsafe zip entry: {name}");
        let link = entry.unix_mode().is_some_and(|m| m & 0o170_000 == 0o120_000);
        // `..` is refused outright, even where it would stay inside the folder.
        if link || name.contains(':') || name.split(['/', '\\']).any(|p| p == "..") || name.starts_with(['/', '\\']) {
            return Err(unsafe_entry());
        }
        let relative = entry.enclosed_name().ok_or_else(unsafe_entry)?;
        let target = dest.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&target).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(dir) = target.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let mut out = fs::File::create_new(&target).map_err(|e| e.to_string())?;
        total += io::copy(&mut (&mut entry).take(MAX_UNPACKED - total + 1), &mut out).map_err(|e| e.to_string())?;
        if total > MAX_UNPACKED {
            return Err("zip too large".into());
        }
    }
    Ok(())
}

pub struct InfPackage {
    pub inf: PathBuf,
    pub cat: PathBuf,
}

/// amd64 INFs that name a catalog file next to them. Windows 11 folders win when present.
pub fn inf_packages(root: &Path) -> Vec<InfPackage> {
    static SKIP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(^|\\)(x86|win32|32|arm|arm64)(\\|$)").expect("static"));
    static CAT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?im)^\s*CatalogFile(?:\.NTamd64)?\s*=\s*"?([^\s";]+)"#).expect("static")
    });
    static W11: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)win ?11|\bw11").expect("static"));
    let mut list: Vec<(String, InfPackage)> = Vec::new();
    for e in WalkDir::new(root).sort_by_file_name().into_iter().flatten() {
        let path = e.path();
        if !e.file_type().is_file() || !path.extension().is_some_and(|x| x.eq_ignore_ascii_case("inf")) {
            continue;
        }
        let relative = path.strip_prefix(root).unwrap_or(path).to_string_lossy().into_owned();
        if SKIP.is_match(&relative) || e.metadata().map_or(true, |m| m.len() > 4 * 1024 * 1024) {
            continue;
        }
        let Ok(bytes) = fs::read(path) else { continue };
        let text = crate::proc::decode(&bytes);
        if !text.to_ascii_lowercase().contains("ntamd64") {
            continue;
        }
        let Some(name) = CAT.captures(&text).and_then(|c| c.get(1)).map(|m| m.as_str()) else { continue };
        if name.contains(['\\', '/', ':']) {
            continue;
        }
        let cat = path.with_file_name(name);
        if cat.is_file() {
            list.push((relative, InfPackage { inf: path.to_path_buf(), cat }));
        }
    }
    if list.iter().any(|(r, _)| W11.is_match(r)) {
        list.retain(|(r, _)| W11.is_match(r));
    }
    list.into_iter().map(|(_, p)| p).collect()
}

/// ASUS's AsusSetup.exe wrapper (top level first), then setup.exe / install.exe.
pub fn find_installer(root: &Path) -> Option<PathBuf> {
    let mut exes: Vec<_> = WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .collect();
    exes.sort_by_key(walkdir::DirEntry::depth);
    ["AsusSetup.exe", "Setup.exe", "Install.exe"].iter().find_map(|name| {
        exes.iter().find(|e| e.file_name().eq_ignore_ascii_case(name)).map(|e| e.path().to_path_buf())
    })
}

pub struct Request<'a> {
    pub url: &'a str,
    pub sha256: &'a str,
    pub mode: Install,
}

pub struct Done {
    pub status: Status,
    pub message: Text,
    /// The work folder must stay: a setup is running from it.
    pub keep_files: bool,
    /// pnputil installed something.
    pub installed: bool,
}

fn done(status: Status, message: Text) -> Done {
    Done { status, message, keep_files: false, installed: false }
}

fn failed(message: Text) -> Done {
    done(Status::Failed, message)
}

fn cancelled() -> Done {
    done(Status::Cancelled, t!("abgebrochen", "cancelled"))
}

/// `dir` is an empty folder only administrators can write to.
pub fn install(ctx: &Ctx, request: &Request, dir: &Path, io: &Io) -> Done {
    if super::web::asus_uri(request.url).is_none() {
        return failed(t!(
            "Downloadadresse abgelehnt (kein ASUS-HTTPS-Server)",
            "Download address rejected (not an ASUS HTTPS server)"
        ));
    }
    let path = request.url.split(['?', '#']).next().unwrap_or("");
    if !path.to_ascii_lowercase().ends_with(".zip") {
        return failed(t!("Kein installierbarer Inhalt im Paket gefunden", "No installable content found in the package"));
    }
    let zip = dir.join("package.zip");
    ctx.progress(None, t!("Paket wird von ASUS geladen", "Downloading the package from ASUS"));
    if let Err(e) = (io.download)(request.url, &zip, &ctx.cancel) {
        if ctx.cancelled() {
            return cancelled();
        }
        ctx.log(Level::Warn, Text::raw(e));
        return failed(t!("Download von ASUS fehlgeschlagen", "Download from ASUS failed"));
    }
    if request.sha256.is_empty() {
        ctx.log(
            Level::Warn,
            t!(
                "ASUS nennt keine SHA-256-Prüfsumme; es gilt nur die Signaturprüfung",
                "ASUS lists no SHA-256; relying on the signature check only"
            ),
        );
    } else if !sha256_file(&zip).is_ok_and(|h| h.eq_ignore_ascii_case(request.sha256)) {
        return failed(t!("SHA-256-Prüfsumme stimmt nicht, Paket verworfen", "SHA-256 checksum mismatch, package discarded"));
    }
    let unpacked = dir.join("files");
    if let Err(e) = fs::create_dir(&unpacked).map_err(|e| e.to_string()).and_then(|()| extract_zip(&zip, &unpacked)) {
        return failed(Text::raw(e));
    }
    let trusted = |p: &Path| match (io.verify)(p) {
        Ok(s) if trust::is_driver_signer(&s) => Ok(()),
        Ok(s) => Err(format!("{}: {}", p.display(), s.common_name)),
        Err(e) => Err(format!("{}: {e}", p.display())),
    };
    if request.mode == Install::Inf {
        let good: Vec<InfPackage> = inf_packages(&unpacked)
            .into_iter()
            .filter(|p| match trusted(&p.cat) {
                Ok(()) => true,
                Err(e) => {
                    ctx.log(Level::Warn, t!("Katalog abgelehnt: {e}", "Catalog rejected: {e}"));
                    false
                }
            })
            .collect();
        if !good.is_empty() {
            let mut codes = Vec::new();
            for p in &good {
                if ctx.cancelled() {
                    break;
                }
                let name = p.inf.file_name().unwrap_or_default().to_string_lossy().into_owned();
                ctx.progress(None, t!("Treiber wird installiert: {name}", "Installing driver: {name}"));
                codes.push((io.pnputil)(&p.inf));
            }
            if codes.is_empty() {
                return cancelled();
            }
            // Only a complete run may be recorded as installed, otherwise the package would
            // never be offered again for the device that was left out.
            let complete = codes.len() == good.len()
                && codes.iter().all(|c| matches!(c, Some(0 | 259 | 3010 | 1641)));
            if !complete && matches!(pnputil_outcome(&codes), PnpOutcome::Updated { .. }) {
                return if codes.len() < good.len() {
                    done(Status::Cancelled, t!("abgebrochen, nur teilweise installiert", "cancelled, only partly installed"))
                } else {
                    failed(t!("Nur teilweise installiert, mindestens ein Treiber schlug fehl", "Only partly installed, at least one driver failed"))
                };
            }
            return match pnputil_outcome(&codes) {
                PnpOutcome::Updated { reboot: true } => Done {
                    installed: true,
                    ..done(Status::DoneRebootRequired, t!("Neustart erforderlich", "Restart required"))
                },
                PnpOutcome::Updated { reboot: false } => {
                    Done { installed: true, ..done(Status::Done, t!("installiert", "installed")) }
                }
                PnpOutcome::NoDevice => done(
                    Status::Skipped,
                    t!(
                        "Treiberpaket hinzugefügt, aber kein Gerät brauchte es",
                        "Driver package added, but no device needed it"
                    ),
                ),
                PnpOutcome::Failed(None) => failed(t!("Zeitüberschreitung bei pnputil", "pnputil timed out")),
                PnpOutcome::Failed(Some(c)) => failed(t!("pnputil Fehlercode {c}", "pnputil exit code {c}")),
            };
        }
        ctx.log(
            Level::Warn,
            t!(
                "Kein signiertes 64-Bit-Treiberpaket gefunden, das Installationsprogramm wird verwendet",
                "No signed 64-bit driver package found, falling back to the installer"
            ),
        );
    }
    let Some(exe) = find_installer(&unpacked) else {
        return failed(t!("Kein installierbarer Inhalt im Paket gefunden", "No installable content found in the package"));
    };
    if let Err(e) = trusted(&exe) {
        ctx.log(Level::Warn, t!("Installationsprogramm abgelehnt: {e}", "Installer rejected: {e}"));
        return failed(t!(
            "Digitale Signatur ungültig oder unerwartet, nichts installiert",
            "Digital signature invalid or unexpected, nothing installed"
        ));
    }
    if ctx.cancelled() {
        return cancelled();
    }
    match (io.launch)(&exe) {
        Ok(()) => Done {
            keep_files: true,
            ..done(
                Status::Done,
                t!(
                    "Installationsprogramm geprüft und geöffnet, Setup dort abschließen",
                    "Installer verified and opened, finish the setup there"
                ),
            )
        },
        Err(LaunchError::NoUser) => done(
            Status::Skipped,
            t!(
                "Kein angemeldeter Benutzer, für den das Programm gestartet werden kann",
                "No signed-in user to start the program for"
            ),
        ),
        Err(LaunchError::Failed(e)) => failed(Text::raw(e)),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io::Write;

    use super::*;
    use crate::updates::vendor::trust::WorkDir;
    use zip::write::SimpleFileOptions;

    const INF: &str = "[Version]\r\nSignature=\"$WINDOWS NT$\"\r\nCatalogFile=drv.cat\r\n[Manufacturer]\r\n%M%=Models,NTamd64\r\n";

    fn zip_with(entries: &[(&str, &str)], path: &Path) {
        let mut z = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for (name, content) in entries {
            z.start_file(*name, SimpleFileOptions::default()).unwrap();
            z.write_all(content.as_bytes()).unwrap();
        }
        z.finish().unwrap();
    }

    struct Fixture {
        root: WorkDir,
        zip: PathBuf,
        sha: String,
    }

    fn fixture() -> Fixture {
        let root = WorkDir::at(&std::env::temp_dir()).unwrap();
        let zip = root.path.join("source.zip");
        zip_with(
            &[
                ("WIN11/64/drv.inf", INF),
                ("WIN11/64/drv.cat", "cat"),
                ("WIN11/64/nocat.inf", "[Version]\r\n%M%=Models,NTamd64\r\n"),
                ("WIN11/32/drv.inf", INF),
                ("WIN11/32/drv.cat", "cat"),
                ("WIN10/64/drv.inf", INF),
                ("WIN10/64/drv.cat", "cat"),
                ("AsusSetup.exe", "MZ"),
            ],
            &zip,
        );
        let sha = sha256_file(&zip).unwrap();
        Fixture { root, zip, sha }
    }

    fn run(f: &Fixture, mode: Install, sha: &str, url: &str, signer: &str) -> (Done, Vec<String>) {
        let calls = RefCell::new(Vec::new());
        let log = |s: String| calls.borrow_mut().push(s);
        let io = Io {
            download: &|_, target, _| {
                log("download".into());
                fs::copy(&f.zip, target).map(|_| ()).map_err(|e| e.to_string())
            },
            verify: &|p| {
                log(format!("sig {}", p.file_name().unwrap().to_string_lossy()));
                Ok(Signer { common_name: signer.into(), organization: String::new() })
            },
            pnputil: &|inf| {
                log(format!("pnputil {}", inf.display()));
                Some(3010)
            },
            launch: &|exe| {
                log(format!("launch {}", exe.file_name().unwrap().to_string_lossy()));
                Ok(())
            },
        };
        let dir = WorkDir::at(&f.root.path).unwrap();
        let done = install(&Ctx::silent(), &Request { url, sha256: sha, mode }, &dir.path, &io);
        (done, calls.into_inner())
    }

    const URL: &str = "https://dlcdnets.asus.com/pub/x.zip?model=A B";
    const WHQL: &str = "Microsoft Windows Hardware Compatibility Publisher";

    #[test]
    fn inf_package_installs_only_signed_win11_x64() {
        let f = fixture();
        let (done, calls) = run(&f, Install::Inf, &f.sha, URL, WHQL);
        assert_eq!(done.status, Status::DoneRebootRequired);
        let pnp: Vec<_> = calls.iter().filter(|c| c.starts_with("pnputil")).collect();
        assert_eq!(pnp.len(), 1, "{calls:?}");
        assert!(pnp[0].replace('/', "\\").ends_with(r"WIN11\64\drv.inf"));
        assert!(!calls.iter().any(|c| c.starts_with("launch")));
    }

    #[test]
    fn hash_mismatch_stops_before_anything() {
        let f = fixture();
        let (done, calls) = run(&f, Install::Inf, &"0".repeat(64), URL, WHQL);
        assert_eq!(done.status, Status::Failed);
        assert_eq!(calls, ["download"]);
    }

    #[test]
    fn bad_signer_never_installs_or_starts() {
        let f = fixture();
        let (done, calls) = run(&f, Install::Inf, &f.sha, URL, "Evil Corp");
        assert_eq!(done.status, Status::Failed);
        assert!(!calls.iter().any(|c| c.starts_with("pnputil") || c.starts_with("launch")), "{calls:?}");
    }

    #[test]
    fn installer_package_is_opened_for_the_user() {
        let f = fixture();
        let (done, calls) = run(&f, Install::Installer, &f.sha, URL, WHQL);
        assert!(done.status == Status::Done && done.keep_files && !done.installed);
        assert!(calls.contains(&"launch AsusSetup.exe".to_string()));
        assert!(!calls.iter().any(|c| c.starts_with("pnputil")));
    }

    #[test]
    fn foreign_host_is_rejected_before_download() {
        let f = fixture();
        let (done, calls) = run(&f, Install::Inf, &f.sha, "https://downloads.example.com/x.zip", WHQL);
        assert_eq!(done.status, Status::Failed);
        assert!(calls.is_empty());
    }

    #[test]
    fn zip_slip_is_refused() {
        let root = WorkDir::at(&std::env::temp_dir()).unwrap();
        for bad in ["../escape.txt", "a/../../escape.txt", "/abs.txt", "C:/abs.txt", "x.txt:ads"] {
            let zip = root.path.join("evil.zip");
            zip_with(&[(bad, "x")], &zip);
            let out = WorkDir::at(&root.path).unwrap();
            assert!(extract_zip(&zip, &out.path).is_err(), "{bad}");
        }
        assert!(!root.path.join("escape.txt").exists());
    }

    #[test]
    fn partial_runs_are_not_recorded() {
        let root = WorkDir::at(&std::env::temp_dir()).unwrap();
        let zip = root.path.join("two.zip");
        zip_with(&[("a/drv.inf", INF), ("a/drv.cat", "c"), ("b/drv.inf", INF), ("b/drv.cat", "c")], &zip);
        for cancel_after_first in [true, false] {
            let ctx = Ctx::silent();
            let n = std::cell::Cell::new(0);
            let io = Io {
                download: &|_, target, _| fs::copy(&zip, target).map(|_| ()).map_err(|e| e.to_string()),
                verify: &|_| Ok(Signer { common_name: WHQL.into(), organization: String::new() }),
                pnputil: &|_| {
                    n.set(n.get() + 1);
                    if cancel_after_first {
                        ctx.cancel.cancel();
                        Some(0)
                    } else {
                        Some(if n.get() == 1 { 0 } else { 5 })
                    }
                },
                launch: &|_| panic!("must not start"),
            };
            let dir = WorkDir::at(&root.path).unwrap();
            let done = install(&ctx, &Request { url: URL, sha256: "", mode: Install::Inf }, &dir.path, &io);
            assert!(!done.installed);
            assert_eq!(done.status, if cancel_after_first { Status::Cancelled } else { Status::Failed });
        }
    }

    #[test]
    fn reboot_from_text() {
        assert_eq!(exit_code(0, "System reboot is needed to complete"), 3010);
        assert_eq!(exit_code(0, "Driver package added"), 0);
        assert_eq!(exit_code(5, "reboot is required"), 5);
    }

    #[test]
    fn pnputil_codes() {
        use PnpOutcome::*;
        assert_eq!(pnputil_outcome(&[Some(0)]), Updated { reboot: false });
        assert_eq!(pnputil_outcome(&[Some(3010), Some(259)]), Updated { reboot: true });
        assert_eq!(pnputil_outcome(&[Some(259)]), NoDevice);
        assert_eq!(pnputil_outcome(&[Some(5)]), Failed(Some(5)));
        assert_eq!(pnputil_outcome(&[None]), Failed(None));
        assert_eq!(pnputil_outcome(&[]), Failed(None));
    }
}
