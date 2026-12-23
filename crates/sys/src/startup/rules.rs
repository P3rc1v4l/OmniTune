//! Protection and risk rules of the autostart list (pure, ported from 1.x).
use std::path::Path;
use std::sync::OnceLock;

use omni_core::{Text, t};
use regex::Regex;

use crate::programs::common;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Guard {
    Security,
    Driver,
    Oem,
    Input,
    Accessibility,
    SelfProtect,
    Windows,
    SystemTask,
}

impl Guard {
    pub(crate) fn text(self) -> Text {
        match self {
            Self::Security => t!(
                "Sicherheitssoftware (Windows-Sicherheit, Defender oder Virenschutz)",
                "Security software (Windows Security, Defender or antivirus)"
            ),
            Self::Driver => t!(
                "Treiber-Hilfsprogramm (Audio, Grafik, Eingabegeräte)",
                "Driver helper (audio, graphics, input devices)"
            ),
            Self::Oem => t!(
                "Hardware-Dienst des PC-Herstellers (Lüfter, Tasten, Energie)",
                "Hardware service of the PC maker (fans, keys, power)"
            ),
            Self::Input => t!("Eingabe- und Texteingabedienst", "Input and text input service"),
            Self::Accessibility => t!("Bedienungshilfe", "Accessibility tool"),
            Self::SelfProtect => t!("Dieses Programm selbst", "This program itself"),
            Self::Windows => t!(
                "Teil von Windows (von Microsoft signiert, im Windows-Ordner)",
                "Part of Windows (signed by Microsoft, in the Windows folder)"
            ),
            Self::SystemTask => t!(
                "Aufgabe mit Systemrechten oder höchsten Rechten, wird nur angezeigt",
                "Task with system or highest privileges, only listed"
            ),
        }
    }
}

struct Rule {
    guard: Guard,
    name: &'static str,
    publisher: &'static str,
    exe: &'static str,
}

/// The one place to edit. User apps (Discord, Steam, OneDrive, G HUB, iCUE, …) are deliberately absent.
const RULES: &[Rule] = &[
    Rule {
        guard: Guard::Security,
        name: r"SecurityHealth|Windows Security|Windows Defender|Microsoft Defender|\bDefender\b|MsMpEng|Antivirus|Anti-?Malware|Endpoint Protection",
        publisher: r"Kaspersky|Bitdefender|Avast|\bAVG\b|Norton|Gen Digital|McAfee|\bESET\b|Sophos|Malwarebytes|Trend Micro|F-Secure|WithSecure|CrowdStrike|SentinelOne|Carbon Black|Cylance|Webroot|G ?DATA|Avira|Panda Security|Comodo|Symantec|Cisco Systems.*Secure",
        exe: r"^(SecurityHealth\w*|MSASCui|MpCmdRun|MpDefenderCoreService|avast\w*|avgui|avp|bdagent|mcui\w*|egui|SophosUI|MBAMTray|ccSvcHst|CylanceUI|csfalcon\w*)\.exe$",
    },
    Rule {
        guard: Guard::Driver,
        name: r"Realtek|NVIDIA|\bGeForce\b|Radeon|\bAMD\b.*(Software|Settings|Chipset)|Intel\(R\)|Intel Graphics|Intel.*(Driver|Graphics|Wireless|Bluetooth|Management Engine|Audio|Rapid Storage)|Synaptics|\bElan\b|HD Audio|Waves ?MaxxAudio|Conexant|Dolby",
        publisher: r"^Realtek|NVIDIA|Advanced Micro Devices|^Intel\b|Synaptics|Elan Microelectronics|Conexant|Dolby",
        exe: r"^(RtkNGUI\w*|RAVCpl\w*|RtkAudUService\w*|nvcontainer|NvBackend|NvTray|NVDisplay\.Container|RadeonSoftware|AMDRSServ|AMDRSSrcExt|igfxtray|igfxpers|igfxHK|SynTPEnh|SynTPHelper|ETDCtrl\w*|HControl|WavesSvc\w*)\.exe$",
    },
    Rule {
        guard: Guard::Oem,
        name: r"Armou?ry ?(Crate|Socket)|ArmourySocketServer|AcPowerNotification|NoiseCancelingEngine|AsusFCNotification|\bASUS\b|Gigabyte|\bGCC\b|MSI Center|Lenovo Vantage|Lenovo.*(Service|Hotkey|Utility)|SupportAssist|Dell (Update|Command|Optimizer|Power|Digital)|HP (Support|System Event|Hotkey|Wolf|Smart Sense|Audio)|HPSupport|HPSystemEvent|PowerAgent",
        publisher: r"ASUSTeK|\bASUS\b|GIGA-?BYTE|Micro-Star|\bMSI\b|Lenovo|Dell Inc|Dell Technologies|Hewlett-Packard|^HP Inc|Acer Incorporated",
        exe: r"^(ArmouryCrate\w*|ArmourySocketServer|ArmouryHM\w*|AsusFCNotification|AsusSystemAnalysis\w*|AcPowerNotification|NoiseCancelingEngine|GCC\w*|GigabyteUpdateService|MSI ?Center\w*|Dragon ?Center\w*|LenovoVantage\w*|LenovoUtility\w*|SupportAssist\w*|HPSupportAssistant\w*|HPSystemEventUtility\w*|HpTouchpointAnalytics\w*|P508PowerAgent)\.exe$",
    },
    Rule {
        guard: Guard::Input,
        name: r"\bctfmon\b|\bIME\b|Text Input|Input Method|TabTip|Touch Keyboard|Handwriting",
        publisher: "",
        exe: r"^(ctfmon|imejp\w*|imekr\w*|ChsIME|ChtIME|MicrosoftIME\w*|TabTip|InputPersonalization|TextInputHost)\.exe$",
    },
    Rule {
        guard: Guard::Accessibility,
        name: r"Narrator|Magnifier|On-?Screen Keyboard|Screen Reader|\bNVDA\b|\bJAWS\b|ZoomText|Sticky Keys|Accessibility|Ease of Access",
        publisher: r"NV Access|Freedom Scientific|Vispero|Dolphin Computer Access",
        exe: r"^(narrator|magnify|osk|utilman|AtBroker|nvda|jfw|zt\w*)\.exe$",
    },
    Rule {
        guard: Guard::SelfProtect,
        name: r"OmniTune|Update ?Center|ALERION.*Update",
        publisher: "",
        exe: r"^(OmniTune|UpdateCenter\w*|AlerionUpdate\w*)\.exe$",
    },
];

type Compiled = (Guard, Option<Regex>, Option<Regex>, Option<Regex>);

fn compiled() -> &'static [Compiled] {
    static C: OnceLock<Vec<Compiled>> = OnceLock::new();
    C.get_or_init(|| {
        let re = |p: &str| {
            (!p.is_empty()).then(|| Regex::new(&format!("(?i){p}")).expect("static pattern"))
        };
        RULES.iter().map(|r| (r.guard, re(r.name), re(r.publisher), re(r.exe))).collect()
    })
}

fn leaf(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The DLL, script or program a Windows host (rundll32, cmd, …) is told to launch.
pub(crate) fn host_target(image: &str, command: &str) -> Option<String> {
    static HOST: OnceLock<Regex> = OnceLock::new();
    static FILE: OnceLock<Regex> = OnceLock::new();
    let host = HOST.get_or_init(|| {
        Regex::new(
            r"(?i)^(rundll32|regsvr32|cmd|powershell|pwsh|wscript|cscript|explorer|conhost)\.exe$",
        )
        .expect("static pattern")
    });
    if !host.is_match(&leaf(image)) {
        return None;
    }
    let (_, rest) = common::split_command(command);
    let file = FILE.get_or_init(|| {
        let ext = "dll|ps1|vbs|vbe|js|jse|wsf|bat|cmd|exe|msc|cpl";
        Regex::new(&format!(
            r#"(?i)"([A-Z]:[\\/][^"]+?\.(?:{ext}))"|([A-Z]:[\\/][^",|&]*?\.(?:{ext}))"#
        ))
        .expect("static pattern")
    });
    let found = file.captures(&rest)?;
    found.get(1).or_else(|| found.get(2)).map(|m| m.as_str().to_string())
}

/// `None` when the entry may be disabled. `windows_file` answers "signed by Microsoft and part of
/// Windows" for a path.
pub(crate) fn protection(
    name: &str,
    publisher: &str,
    image: &str,
    command: &str,
    privileged_task: bool,
    windows_file: &dyn Fn(&str) -> bool,
) -> Option<Guard> {
    if privileged_task {
        return Some(Guard::SystemTask);
    }
    let exe = leaf(image);
    let hit =
        |r: &Option<Regex>, s: &str| !s.is_empty() && r.as_ref().is_some_and(|r| r.is_match(s));
    for (guard, n, p, e) in compiled() {
        if hit(n, name) || hit(p, publisher) || hit(e, &exe) {
            return Some(*guard);
        }
    }
    static OWN: OnceLock<Regex> = OnceLock::new();
    let own = OWN.get_or_init(|| {
        Regex::new(r"(?i)OmniTune|UpdateCenter|ALERION[ _-]?Update|Computer Update\\src")
            .expect("static pattern")
    });
    if own.is_match(command) {
        return Some(Guard::SelfProtect);
    }
    // A generic Windows host is judged by what it launches, not by itself.
    let judged = host_target(image, command).unwrap_or_else(|| image.to_string());
    windows_file(&judged).then_some(Guard::Windows)
}

/// Certificate fields of a valid signature that belongs to Windows itself. WHQL signed vendor files
/// carry a Microsoft organisation too and are third party.
pub(crate) fn microsoft_signer(common_name: &str, organisation: &str) -> bool {
    let third_party = ["Hardware Compatibility", "Hardware Abstraction", "Third Party"];
    organisation == "Microsoft Corporation" && !third_party.iter().any(|p| common_name.contains(p))
}

/// Task principals that run with more than the user's rights.
pub(crate) fn privileged_principal(
    user_or_group: &str,
    highest: bool,
    service_logon: bool,
) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| {
        Regex::new(r"(?i)^(NT AUTHORITY\\|NT SERVICE\\)|\bSYSTEM\b|LOCAL ?SERVICE|NETWORK ?SERVICE|LocalSystem|Administrators|Administratoren|^S-1-5-(18|19|20|32-544)$")
            .expect("static pattern")
    });
    highest || service_logon || re.is_match(user_or_group)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Risk {
    Low,
    Medium,
    High,
}

/// Risk of disabling an entry, with the reason in plain words.
pub(crate) fn risk(
    protected: bool,
    task: bool,
    machine: bool,
    exists: bool,
    publisher: &str,
    hosted: bool,
) -> (Risk, Text) {
    if protected {
        (
            Risk::High,
            t!(
                "Gehört zu Windows, zur Sicherheit oder zur Hardware. Deshalb gesperrt.",
                "Part of Windows, security or hardware. Therefore locked."
            ),
        )
    } else if !exists {
        (
            Risk::Low,
            t!(
                "Die Datei fehlt. Der Eintrag tut nichts.",
                "The file is missing. The entry does nothing."
            ),
        )
    } else if task {
        (
            Risk::Medium,
            t!(
                "Geplante Aufgabe im Hintergrund. Nur abschalten, wenn du ihren Zweck kennst.",
                "Scheduled background task. Only turn it off if you know what it is for."
            ),
        )
    } else if machine {
        (
            Risk::Medium,
            t!("Gilt für alle Benutzer dieses PCs.", "Applies to every user of this PC."),
        )
    } else if publisher.trim().is_empty() {
        (
            Risk::Medium,
            t!(
                "Hersteller unbekannt. Prüfe zuerst, was das Programm macht.",
                "Unknown publisher. Check what the program does first."
            ),
        )
    } else if hosted {
        (
            Risk::Medium,
            t!(
                "Startet über ein Windows-Hilfsprogramm eine fremde Komponente.",
                "Starts a third party component through a Windows helper."
            ),
        )
    } else {
        (
            Risk::Low,
            t!(
                "Ein normales Programm. Jederzeit wieder einschaltbar.",
                "A normal program. Can be turned on again at any time."
            ),
        )
    }
}

/// StartupApproved value: absent or first byte even = enabled, odd = disabled.
pub(crate) fn approved_enabled(value: Option<&[u8]>) -> bool {
    value.and_then(|v| v.first()).is_none_or(|b| b & 1 == 0)
}

/// Exactly what Task Manager writes: 02 and zeros, or 03 000000 and the time of disabling.
pub(crate) fn approved_value(enabled: bool, filetime: u64) -> [u8; 12] {
    let mut v = [0u8; 12];
    if enabled {
        v[0] = 2;
    } else {
        v[0] = 3;
        v[4..].copy_from_slice(&filetime.to_le_bytes());
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard(name: &str, publisher: &str, image: &str) -> Option<Guard> {
        protection(name, publisher, image, image, false, &|_| false)
    }

    #[test]
    fn approved_bytes() {
        for on in [2u8, 6] {
            assert!(approved_enabled(Some(&[on, 0])));
        }
        for off in [3u8, 7] {
            assert!(!approved_enabled(Some(&[off, 0])));
        }
        assert!(approved_enabled(None) && approved_enabled(Some(&[])));
        assert_eq!(approved_value(true, 99), [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let off = approved_value(false, 0x0102);
        assert_eq!(off, [3, 0, 0, 0, 2, 1, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn positives() {
        for (name, publisher, image, want) in [
            (
                "SecurityHealth",
                "",
                r"C:\Windows\system32\SecurityHealthSystray.exe",
                Guard::Security,
            ),
            ("Whatever", "Kaspersky Lab", r"C:\x\a.exe", Guard::Security),
            (
                "RtkAudUService",
                "Realtek Semiconductor",
                r"C:\x\RtkAudUService64.exe",
                Guard::Driver,
            ),
            ("NVIDIA Broadcast", "NVIDIA Corporation", r"C:\x\n.exe", Guard::Driver),
            ("Synaptics Pointing", "", r"C:\x\SynTPEnh.exe", Guard::Driver),
            ("CTF Loader", "", r"C:\Windows\System32\ctfmon.exe", Guard::Input),
            ("Narrator", "", r"C:\Windows\System32\Narrator.exe", Guard::Accessibility),
            ("ALERION Update Center", "", r"C:\x\a.exe", Guard::SelfProtect),
            ("x", "ASUSTeK COMPUTER INC.", r"C:\x\a.exe", Guard::Oem),
        ] {
            assert_eq!(guard(name, publisher, image), Some(want), "{name}");
        }
        for name in [
            "ArmouryCrate.Service",
            "ArmourySocketServer",
            "AcPowerNotification",
            "NoiseCancelingEngine",
            "AsusFCNotification",
            "Gigabyte Control Center GCC",
            "MSI Center",
            "Lenovo Vantage Service",
            "Dell SupportAssist",
            "HP Support Assistant",
            "P508PowerAgent",
            "Realtek HD Audio",
            "AMD Software",
            "Intel Driver Support",
        ] {
            let g = guard(name, "", &format!(r"C:\Fake\{name}.exe"));
            assert!(matches!(g, Some(Guard::Oem | Guard::Driver)), "{name} {g:?}");
        }
    }

    #[test]
    fn user_apps_stay_toggleable() {
        for n in [
            "Discord",
            "Spotify",
            "Steam",
            "OneDrive",
            "Logitech G HUB",
            "Stream Deck",
            "GoXLR",
            "NZXT CAM",
            "Corsair iCUE",
            "Teams",
        ] {
            assert_eq!(guard(n, "", &format!(r"C:\Apps\{n}.exe")), None, "{n}");
        }
        for p in [
            "Logitech",
            "Elgato Systems GmbH",
            "NZXT, Inc.",
            "Corsair Memory, Inc.",
            "Valve",
            "Microsoft Corporation",
        ] {
            assert_eq!(guard("SomeApp", p, r"C:\Apps\SomeApp.exe"), None, "{p}");
        }
    }

    #[test]
    fn hosts_are_judged_by_what_they_launch() {
        let host = r"C:\Windows\System32\rundll32.exe";
        let win = |p: &str| p.to_lowercase().starts_with(r"c:\windows\");
        let check = |command: &str| protection("Thing", "", host, command, false, &win);
        assert_eq!(check(&format!(r#""{host}" "C:\Program Files\Logi\LogiDA.dll",Run"#)), None);
        assert_eq!(check(&format!(r"{host} C:\Vendor Dir\x.dll,Run")), None);
        assert_eq!(
            check(&format!(r"{host} C:\Windows\System32\shell32.dll,Foo")),
            Some(Guard::Windows)
        );
        assert_eq!(check(&format!("{host} shell32.dll,Control_RunDLL")), Some(Guard::Windows));
        assert_eq!(host_target(r"C:\Apps\app.exe", r"C:\Apps\app.exe C:\x\y.dll"), None);
    }

    #[test]
    fn signers_tasks_and_risk() {
        assert!(microsoft_signer("Microsoft Windows", "Microsoft Corporation"));
        assert!(!microsoft_signer(
            "Microsoft Windows Hardware Compatibility Publisher",
            "Microsoft Corporation"
        ));
        assert!(!microsoft_signer("Fake", "Microsoft Corporation Fake Ltd"));
        assert!(privileged_principal("SYSTEM", false, false));
        assert!(privileged_principal("S-1-5-18", false, false));
        assert!(privileged_principal(r"NT AUTHORITY\LOCAL SERVICE", false, false));
        assert!(privileged_principal(r"PC\user", true, false));
        assert!(!privileged_principal(r"PC\user", false, false));
        assert_eq!(risk(true, false, false, true, "x", false).0, Risk::High);
        assert_eq!(risk(false, false, false, false, "x", false).0, Risk::Low);
        assert_eq!(risk(false, true, false, true, "x", false).0, Risk::Medium);
        assert_eq!(risk(false, false, true, true, "x", false).0, Risk::Medium);
        assert_eq!(risk(false, false, false, true, "", false).0, Risk::Medium);
        assert_eq!(risk(false, false, false, true, "Acme", true).0, Risk::Medium);
        assert_eq!(risk(false, false, false, true, "Acme", false).0, Risk::Low);
    }
}
