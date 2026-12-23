//! Pure parsers and date helpers for tool output and WMI values.
use std::sync::OnceLock;

use regex::Regex;

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("static pattern"))
}

/// sfc writes UTF-16; fragments can keep NUL bytes.
pub fn clean(line: &str) -> String {
    line.replace(['\0', '\u{feff}'], "")
}

/// Last percentage of an sfc line ("Verification 45% complete." / "Überprüfung 45 % abgeschlossen.").
pub fn sfc_percent(line: &str) -> Option<f32> {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(\d{1,3})\s*%")
        .captures_iter(&clean(line))
        .filter_map(|c| c[1].parse::<u16>().ok())
        .filter(|v| *v <= 100)
        .last()
        .map(f32::from)
}

/// DISM bar such as "[=====     45.0%     ]".
pub fn dism_percent(line: &str) -> Option<f32> {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\[[= ]*(\d{1,3}(?:[.,]\d+)?)\s*%[= ]*\]")
        .captures_iter(line)
        .filter_map(|c| c[1].replace(',', ".").parse::<f32>().ok())
        .last()
        .map(|v| v.clamp(0.0, 100.0))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sfc {
    Clean,
    Repaired,
    Unfixed,
    PendingReboot,
    Unknown,
}

/// German and English wording; tolerant of umlauts mangled by a wrong code page.
pub fn sfc_result(text: &str) -> Sfc {
    static UNFIXED: OnceLock<Regex> = OnceLock::new();
    static REPAIRED: OnceLock<Regex> = OnceLock::new();
    static CLEAN: OnceLock<Regex> = OnceLock::new();
    static PENDING: OnceLock<Regex> = OnceLock::new();
    let t = clean(text).split_whitespace().collect::<Vec<_>>().join(" ");
    if re(&UNFIXED, r"(?i)unable to fix|could not perform the requested operation|nicht repariert werden|nicht alle|konnte.{0,80}nicht (durch|aus)|component metadata|Komponentenmetadaten").is_match(&t) {
        Sfc::Unfixed
    } else if re(&REPAIRED, r"(?i)successfully repaired|erfolgreich repariert").is_match(&t) {
        Sfc::Repaired
    } else if re(&CLEAN, r"(?i)did not find any integrity violations|keine Integrit.{1,3}tsverletzung").is_match(&t) {
        Sfc::Clean
    } else if re(&PENDING, r"(?i)system repair pending|pending system repair|Systemreparatur").is_match(&t) {
        Sfc::PendingReboot
    } else {
        Sfc::Unknown
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dism {
    Healthy,
    Repairable,
    Unrepairable,
    Repaired,
    Unknown,
}

/// Output of DISM called with `/English`.
pub fn dism_result(text: &str) -> Dism {
    let t = text.to_lowercase();
    if t.contains("cannot be repaired") {
        Dism::Unrepairable
    } else if t.contains("is repairable") {
        Dism::Repairable
    } else if t.contains("no component store corruption detected") {
        Dism::Healthy
    } else if t.contains("restore operation completed successfully")
        || t.contains("corruption was repaired")
    {
        Dism::Repaired
    } else {
        Dism::Unknown
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Mrt {
    pub clean: bool,
    pub infected: bool,
    pub removed: bool,
    pub threats: Vec<String>,
    pub return_code: Option<i64>,
}

/// The mrt.log format is not formally documented: this is a heuristic.
pub fn mrt_log(text: &str) -> Mrt {
    static CLEAN: OnceLock<Regex> = OnceLock::new();
    static CODE: OnceLock<Regex> = OnceLock::new();
    static NAME: OnceLock<Regex> = OnceLock::new();
    static HINT: OnceLock<Regex> = OnceLock::new();
    static INFECTED: OnceLock<Regex> = OnceLock::new();
    static REMOVED: OnceLock<Regex> = OnceLock::new();
    let clean = re(&CLEAN, r"(?i)no infection found").is_match(text);
    let return_code = re(&CODE, r"(?i)return code:\s*(-?\d+)")
        .captures_iter(text)
        .filter_map(|c| c[1].parse().ok())
        .last();
    let mut threats: Vec<String> = Vec::new();
    if !clean {
        let name = re(
            &NAME,
            r"\b(?:Trojan|Backdoor|Worm|Virus|Ransom|PWS|HackTool|Exploit|Program|TrojanDownloader|TrojanDropper|TrojanSpy|Win32|Win64|DOS|VBS|JS)[:/][A-Za-z0-9_.!/:-]+",
        );
        let hint = re(&HINT, r"(?i)detected|found|infect|threat|malware");
        for line in text.lines().filter(|l| hint.is_match(l)) {
            for m in name.find_iter(line) {
                let value = m.as_str().trim_end_matches(['.', ':']).to_string();
                if !threats.contains(&value) && threats.len() < 50 {
                    threats.push(value);
                }
            }
        }
    }
    let infected = !clean
        && (!threats.is_empty()
            || re(&INFECTED, r"(?i)(infection|threat|malware)\s+(detected|found)|found\s+(infection|malware)").is_match(text));
    if infected && threats.is_empty() {
        threats.push("mrt.log".into());
    }
    let removed = infected && re(&REMOVED, r"(?i)\b(successfully removed|removed|cleaned|disinfected)\b").is_match(text);
    Mrt { clean: clean && !infected, infected, removed, threats, return_code }
}

/// Days since 1970-01-01 of a civil date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// CIM datetime "yyyymmddHHMMSS.ffffff+UUU" (offset in minutes) to Unix seconds.
pub fn cim_time(s: &str) -> Option<i64> {
    let num = |from: usize, len: usize| s.get(from..from + len)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0, 4)?, num(4, 2)?, num(6, 2)?);
    let (h, mi, sec) = (num(8, 2)?, num(10, 2)?, num(12, 2)?);
    if y < 1971 || !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    let offset = match s.get(21..22) {
        Some("+") => num(22, 3).unwrap_or(0),
        Some("-") => -num(22, 3).unwrap_or(0),
        _ => 0,
    };
    Some(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec - offset * 60)
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Unix seconds to "yyyy-mm-dd" (UTC).
pub fn date(secs: i64) -> String {
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn clock(secs: u64) -> String {
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

/// Why a hosts file line deserves attention.
#[derive(Debug, PartialEq, Eq)]
pub enum HostIssue {
    /// A security or update server is redirected or blocked.
    Protection(String),
    /// A name points at a public address.
    Redirect(String),
}

/// Returns (number of active entries, suspicious ones).
pub fn hosts(text: &str) -> (usize, Vec<HostIssue>) {
    const DOMAINS: [&str; 7] = [
        "microsoft.com", "windowsupdate.com", "windows.com", "live.com", "avg.com", "eset.com",
        "virustotal.com",
    ];
    const VENDORS: [&str; 7] =
        ["defender", "kaspersky", "avast", "bitdefender", "malwarebytes", "mcafee", "sophos"];
    let guarded = |host: &str| {
        DOMAINS.iter().any(|d| host.strip_suffix(d).is_some_and(|rest| rest.is_empty() || rest.ends_with('.')))
            || VENDORS.iter().any(|v| host.contains(v))
    };
    let mut count = 0;
    let mut issues = Vec::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let mut parts = line.split('#').next().unwrap_or("").split_whitespace();
        let Some(ip) = parts.next().and_then(|a| a.parse::<std::net::IpAddr>().ok()) else { continue };
        let public = match ip {
            std::net::IpAddr::V4(a) => {
                !(a.is_loopback() || a.is_private() || a.is_unspecified() || a.is_link_local() || a.is_multicast() || a.is_broadcast())
            }
            // fc00::/7, fe80::/10 and ff00::/8: unique local, link local and multicast.
            std::net::IpAddr::V6(a) => !(a.is_loopback() || a.is_unspecified() || a.segments()[0] >= 0xfc00),
        };
        for host in parts {
            let host = host.to_lowercase();
            if host == "localhost" {
                continue;
            }
            count += 1;
            let shown: String = host.chars().take(100).collect();
            if guarded(&host) {
                issues.push(HostIssue::Protection(shown));
            } else if public {
                issues.push(HostIssue::Redirect(shown));
            }
        }
    }
    (count, issues)
}

/// Autorun commands typical for malware. A hint only, not a verdict.
pub fn suspicious_command(command: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    re(
        &R,
        r#"(?i)\\appdata\\local\\temp\\|%te?mp%|\\windows\\temp\\|\\users\\public\\|powershell.*\s-(e|ec|enc|encodedcommand)\s|frombase64string|\bmshta(\.exe)?\b|(wscript|cscript)(\.exe)?"?\s.*\\appdata\\|regsvr32.*/i:\s*https?:|(powershell|cmd|bitsadmin|certutil|curl).*https?://"#,
    )
    .is_match(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sfc_output_in_both_languages() {
        assert_eq!(sfc_percent("Verification 45% complete."), Some(45.0));
        assert_eq!(sfc_percent("Überprüfung 7 % abgeschlossen."), Some(7.0));
        assert_eq!(sfc_percent("\0V\0 \x001\x002\0 \0%\0"), Some(12.0));
        assert_eq!(sfc_percent("Beginning system scan."), None);
        for (text, want) in [
            ("Windows Resource Protection did not find any integrity violations.", Sfc::Clean),
            ("Der Windows-Ressourcenschutz hat keine Integritätsverletzungen gefunden.", Sfc::Clean),
            ("Der Windows-Ressourcenschutz hat keine Integrit\u{201e}tsverletzungen gefunden.", Sfc::Clean),
            ("found corrupt files and successfully repaired them.", Sfc::Repaired),
            ("hat beschädigte Dateien gefunden und erfolgreich repariert.", Sfc::Repaired),
            ("found corrupt files but was unable to fix some of them.", Sfc::Unfixed),
            ("hat beschädigte Dateien gefunden, konnte jedoch nicht alle reparieren.", Sfc::Unfixed),
            // Wording of sfc.exe.mui (de-DE).
            ("Der Windows-Ressourcenschutz hat beschädigte Dateien gefunden, die teilweise nicht repariert werden konnten.", Sfc::Unfixed),
            ("Der Windows-Ressourcenschutz konnte den angeforderten Vorgang nicht ausführen.", Sfc::Unfixed),
            ("hat keine Integritätsverletzungen gefunden. Er kann jedoch die Integrität des Systems nicht gewährleisten, da die Komponentenmetadaten beschädigt sind.", Sfc::Unfixed),
            ("konnte den angeforderten Vorgang nicht durchführen.", Sfc::Unfixed),
            ("There is a system repair pending which requires reboot to complete.", Sfc::PendingReboot),
            ("Es steht eine Systemreparatur aus, deren Abschluss einen Neustart erfordert.", Sfc::PendingReboot),
            ("something else", Sfc::Unknown),
        ] {
            assert_eq!(sfc_result(text), want, "{text}");
        }
    }

    #[test]
    fn dism_output() {
        assert_eq!(dism_percent("[=====      45.3%      ]"), Some(45.3));
        assert_eq!(dism_percent("50 % done"), None);
        assert_eq!(dism_result("No component store corruption detected."), Dism::Healthy);
        assert_eq!(dism_result("The component store is repairable."), Dism::Repairable);
        assert_eq!(dism_result("The component store cannot be repaired."), Dism::Unrepairable);
        assert_eq!(dism_result("The restore operation completed successfully."), Dism::Repaired);
    }

    #[test]
    fn mrt() {
        let ok = mrt_log("Results Summary:\nNo infection found.\nReturn code: 0 (0x0)");
        assert!(ok.clean && !ok.infected && ok.return_code == Some(0));
        let bad = mrt_log("Threat detected: Trojan:Win32/Sample.A.\nOperation succeeded, removed.\nReturn code: 7");
        assert!(bad.infected && bad.removed);
        assert_eq!(bad.threats, ["Trojan:Win32/Sample.A"]);
    }

    #[test]
    fn dates() {
        assert_eq!(cim_time("19710101000000.000000+000"), Some(31_536_000));
        assert_eq!(cim_time("20240301010000.000000+060"), cim_time("20240301000000.000000+000"));
        assert_eq!(date(cim_time("20261223120000.000000+000").unwrap()), "2026-12-23");
        assert_eq!(cim_time("garbage"), None);
    }

    #[test]
    fn hosts_and_autoruns() {
        let (n, issues) = hosts("# c\n127.0.0.1 localhost\n0.0.0.0 ads.example\n0.0.0.0 update.microsoft.com\n93.184.216.34 bank.example # x\n");
        assert_eq!(n, 3);
        assert!(hosts("0.0.0.0 olive.com").1.is_empty());
        assert_eq!(
            issues,
            [HostIssue::Protection("update.microsoft.com".into()), HostIssue::Redirect("bank.example".into())]
        );
        assert!(suspicious_command(r"C:\Users\a\AppData\Local\Temp\x.exe"));
        assert!(suspicious_command("tool.exe %TEMP%\\a"));
        assert!(!suspicious_command(r#""C:\Program Files\App\app.exe" --minimized -e"#));
    }
}
