//! What must never be uninstalled (pure rules, ported from 1.x).
use std::sync::OnceLock;

use omni_core::{Text, t};
use regex::{Regex, RegexSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    SystemComponent,
    Runtime,
    Driver,
    Update,
    Windows,
    Framework,
    SelfProtect,
    NoUninstaller,
}

impl Reason {
    pub(crate) fn text(self) -> Text {
        match self {
            Self::SystemComponent => t!("Systemkomponente", "System component"),
            Self::Runtime => t!(
                "Laufzeitumgebung, die andere Programme brauchen",
                "Runtime other programs depend on"
            ),
            Self::Driver => t!("Treiber oder Hardware-Paket", "Driver or hardware package"),
            Self::Update => {
                t!("Update-Eintrag eines anderen Programms", "Update entry of another program")
            }
            Self::Windows => t!("Teil von Windows", "Part of Windows"),
            Self::Framework => t!("Framework für Store-Apps", "Framework for Store apps"),
            Self::SelfProtect => t!("Dieses Programm selbst", "This program itself"),
            Self::NoUninstaller => {
                t!("Kein Deinstallationsprogramm eingetragen", "No uninstaller registered")
            }
        }
    }
}

fn set(cell: &'static OnceLock<RegexSet>, patterns: &[&str]) -> &'static RegexSet {
    cell.get_or_init(|| {
        RegexSet::new(patterns.iter().map(|p| format!("(?i){p}"))).expect("static patterns")
    })
}

fn one(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(&format!("(?i){pattern}")).expect("static pattern"))
}

const RUNTIME: &[&str] = &[
    r"Visual C\+\+.*(Redistributable|Runtime|Minimum|Additional)",
    r"^Microsoft Visual C\+\+ (20\d\d|v\d)",
    r"\.NET (Runtime|SDK|Core|Framework|Host|AppHost|Targeting|Desktop|Windows|Toolset)",
    r"^Microsoft \.NET",
    r"ASP\.NET",
    r"^\.NET\b",
    r"^Microsoft Windows Desktop Runtime",
    "WebView2",
    "DirectX",
    "XNA Framework",
    "^OpenAL",
    r"Microsoft Visual Studio.*(Runtime|Shared)",
    "Microsoft Visual Studio Tools for Applications",
    "Microsoft Silverlight",
];
const DRIVER: &[&str] = &[
    r"^NVIDIA .*(Driver|PhysX|HD Audio|USB|Virtual Audio|Control Panel|Install Application|Container|Update Core|Telemetry|Watchdog|FrameView|Display)",
    r"^AMD (Software|Chipset|Radeon|Install Manager|PSP|PCI|SMBus|GPIO|I2C|Ryzen|Settings|Display)",
    r"^AMD .*Driver",
    r"^Intel\(R\).*(Driver|Chipset|Management Engine|Serial IO|Rapid Storage|Graphics|Wireless|Bluetooth|Ethernet|Thunderbolt|Dynamic Application Loader|Platform)",
    r"^Intel .*(Driver|Chipset)",
    "Driver Package",
    "Windows Driver",
    r"\bchipset\b.*(driver|software|device)",
    "^Realtek",
    "^Synaptics",
    r"^Qualcomm.*(Driver|Wi-?Fi|Bluetooth)",
    r"^MediaTek.*Driver",
    r"Bluetooth.*Driver",
    // Localised and vendor bundle names seen on real machines.
    r"treiber\b",
    r"\b(USB|VHID|Audio)\b.*\bDrivers?\b",
];
const UPDATE: &[&str] = &[
    r"^(Security Update|Update|Hotfix|Service Pack|Cumulative Update|Update Rollup) for ",
    r"\bKB\d{6,8}\b",
];
const WINDOWS: &[&str] = &[
    r"^Windows (Software Development Kit|SDK|Driver Kit|Assessment|Subsystem|App Runtime|Update|Setup)",
    "^Windows Kits",
    r"^Microsoft Windows\b",
    "^Microsoft Update Health Tools",
    r"^Microsoft Edge( Update)?$",
    r"^Windows (PC )?Health Check",
    "^Update for Windows",
    "^Microsoft Visual Studio Installer",
];

/// Reason from name and publisher alone.
pub(crate) fn name_protection(name: &str, publisher: &str) -> Option<Reason> {
    static RUN: OnceLock<RegexSet> = OnceLock::new();
    static DRV: OnceLock<RegexSet> = OnceLock::new();
    static UPD: OnceLock<RegexSet> = OnceLock::new();
    static WIN: OnceLock<RegexSet> = OnceLock::new();
    static OWN: OnceLock<Regex> = OnceLock::new();
    static PUB: OnceLock<Regex> = OnceLock::new();
    static KW: OnceLock<Regex> = OnceLock::new();
    static VENDOR_PUB: OnceLock<Regex> = OnceLock::new();
    static VENDOR_NAME: OnceLock<Regex> = OnceLock::new();
    if set(&RUN, RUNTIME).is_match(name) {
        return Some(Reason::Runtime);
    }
    if set(&DRV, DRIVER).is_match(name) {
        return Some(Reason::Driver);
    }
    if set(&UPD, UPDATE).is_match(name) {
        return Some(Reason::Update);
    }
    if set(&WIN, WINDOWS).is_match(name) {
        return Some(Reason::Windows);
    }
    if one(&OWN, r"^(OmniTune|Update Center|ALERION Update|ALERION Update Center)( [\d.]+)?$")
        .is_match(name)
    {
        return Some(Reason::SelfProtect);
    }
    if one(&PUB, r"^(Realtek|Synaptics)\b").is_match(publisher) {
        return Some(Reason::Driver);
    }
    let vendor = one(
        &VENDOR_PUB,
        r"Advanced Micro Devices|\bAMD\b|Intel Corporation|NVIDIA Corporation|Realtek",
    )
    .is_match(publisher)
        || one(&VENDOR_NAME, r"^(AMD|NVIDIA|Intel|Realtek)\b").is_match(name);
    let keyword = one(
        &KW,
        r"driver|chipset|compatibility|database|audio|graphics|display|software component|install manager|PhysX|HD Audio|Management Engine|Rapid Storage|Bluetooth|Wi-?Fi|Wireless|Ethernet|\bLAN\b|Thunderbolt|ACPI",
    );
    (vendor && keyword.is_match(name)).then_some(Reason::Driver)
}

/// Flags of a registry Uninstall entry.
#[derive(Default)]
pub(crate) struct EntryFlags {
    pub system_component: bool,
    pub no_remove: bool,
    pub parent: bool,
    pub release_type: String,
    pub has_uninstaller: bool,
}

/// Order matters: the most specific signal first.
pub(crate) fn entry_protection(f: &EntryFlags, name: &str, publisher: &str) -> Option<Reason> {
    static REL: OnceLock<Regex> = OnceLock::new();
    if f.system_component || f.no_remove {
        return Some(Reason::SystemComponent);
    }
    if f.parent
        || one(&REL, "^(Update|Hotfix|Security Update|Update Rollup|Service Pack|Critical Update)$")
            .is_match(&f.release_type)
    {
        return Some(Reason::Update);
    }
    name_protection(name, publisher).or((!f.has_uninstaller).then_some(Reason::NoUninstaller))
}

/// Store packages that are part of Windows or serve as frameworks.
pub(crate) fn system_package(name: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    one(&R, r"^(Microsoft\.(Windows|VCLibs|UI\.Xaml|NET\.|WindowsStore|DesktopAppInstaller|SecHealthUI|AAD\.|AccountsControl|LockApp|BioEnrollment|CredDialogHost|ECApp|Win32WebViewHost|XboxGameCallableUI|AsyncTextService|Services\.Store|StorePurchaseApp|WebpImageExtension|HEIFImageExtension|VP9VideoExtensions|WebMediaExtensions|RawImageExtension|ApplicationCompatibilityEnhancements|MicrosoftEdge|Edge|OOBE|GamingServices|XboxIdentityProvider|Appconnector)|MicrosoftWindows\.|Windows\.|NcsiUwpApp|InputApp|MicrosoftCorporationII\.WindowsSubsystemForLinux)")
        .is_match(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_names() {
        for n in [
            "Microsoft Visual C++ 2015-2022 Redistributable (x64) - 14.38.33135",
            "Microsoft Visual C++ 2012 x86 Minimum Runtime - 11.0.61030",
            "Microsoft .NET Runtime - 8.0.4 (x64)",
            "Microsoft Windows Desktop Runtime - 8.0.4 (x64)",
            "Microsoft Edge WebView2 Runtime",
            "NVIDIA Graphics Driver 551.23",
            "NVIDIA HD Audio Driver 1.3.40.14",
            "Windows Software Development Kit - Windows 10.0.22621",
            "Security Update for Microsoft Windows (KB5034123)",
            "Intel(R) Management Engine Components",
            "NVIDIA Grafiktreiber 621.47",
            "TC-HELICON GoXLR USB Audio Driver v5.57.0",
            "Corsair iCUE 5 VHID Drivers v3.1.108.25",
            "OmniTune",
            "Update Center",
        ] {
            assert!(name_protection(n, "Test").is_some(), "{n}");
        }
        for n in ["AMD Application Compatibility Database File", "AMD Software: Adrenalin Edition"]
        {
            assert_eq!(
                name_protection(n, "Advanced Micro Devices, Inc."),
                Some(Reason::Driver),
                "{n}"
            );
        }
        for (n, p) in [
            ("NVIDIA Control Panel", "NVIDIA Corp."),
            ("Realtek Audio Control", "Realtek Semiconductor Corp"),
        ] {
            assert_eq!(name_protection(n, p), Some(Reason::Driver), "{n}");
        }
        for n in ["NVIDIA App", "Discord", "7-Zip 24.08 (x64)", "Mozilla Firefox"] {
            assert_eq!(name_protection(n, "NVIDIA Corporation"), None, "{n}");
        }
    }

    #[test]
    fn entry_flags() {
        let ok = EntryFlags { has_uninstaller: true, ..Default::default() };
        assert_eq!(entry_protection(&ok, "Tool", ""), None);
        let none = EntryFlags::default();
        assert_eq!(entry_protection(&none, "Tool", ""), Some(Reason::NoUninstaller));
        let sys = EntryFlags { system_component: true, ..Default::default() };
        assert_eq!(entry_protection(&sys, "Tool", ""), Some(Reason::SystemComponent));
        let upd = EntryFlags {
            release_type: "hotfix".into(),
            has_uninstaller: true,
            ..Default::default()
        };
        assert_eq!(entry_protection(&upd, "Tool", ""), Some(Reason::Update));
        assert!(system_package("Microsoft.VCLibs.140.00"));
        assert!(!system_package("SpotifyAB.SpotifyMusic"));
    }
}
