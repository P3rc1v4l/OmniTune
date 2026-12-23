//! What can be cleaned. Only caches, temporary files and logs that are rebuilt on demand; never
//! cookies, passwords, history, site data or prefetch.
use std::path::{Path, PathBuf};
use std::time::Duration;

use omni_core::{Text, t};

use super::walk::{Base, Rules, subdirs};
use crate::paths;

#[derive(Clone, Debug)]
pub struct Roots {
    pub local: PathBuf,
    pub roaming: PathBuf,
    pub local_low: PathBuf,
    pub program_data: PathBuf,
    pub windows: PathBuf,
}

impl Roots {
    pub fn system() -> Self {
        let profile = paths::profile();
        let local_low = if profile.as_os_str().is_empty() {
            PathBuf::new()
        } else {
            profile.join("AppData").join("LocalLow")
        };
        Self {
            local: paths::local_app_data(),
            roaming: paths::roaming_app_data(),
            local_low,
            program_data: paths::program_data(),
            windows: paths::windows_dir(),
        }
    }

    fn user(path: &Path) -> Base {
        Base { path: path.to_path_buf(), user_writable: true }
    }
    fn machine(path: &Path) -> Base {
        Base { path: path.to_path_buf(), user_writable: false }
    }
}

pub struct Place {
    pub base: Base,
    pub rel: String,
    pub rules: Rules,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folders,
    /// Windows Update downloads: services are stopped around the deletion.
    UpdateCache,
    /// Previous Windows installation.
    WindowsOld,
    RecycleBin,
    Components,
}

/// Places that belong to another account than the signed-in user (see `Category::withhold`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Withheld {
    Nothing,
    Some,
    All,
}

pub struct Category {
    pub withheld: Withheld,
    pub id: &'static str,
    pub group: Text,
    pub title: Text,
    pub subtitle: Text,
    pub preselect: bool,
    pub kind: Kind,
    /// Lower case process names that keep these files busy.
    pub processes: &'static [&'static str],
    pub places: Vec<Place>,
}

impl Category {
    fn new(id: &'static str, group: Text, title: Text, subtitle: Text) -> Self {
        Self {
            withheld: Withheld::Nothing,
            id,
            group,
            title,
            subtitle,
            preselect: true,
            kind: Kind::Folders,
            processes: &[],
            places: Vec::new(),
        }
    }
    /// Drops everything that lives in the profile of the running account.
    pub fn withhold(&mut self) {
        let before = self.places.len();
        self.places.retain(|p| !p.base.user_writable);
        self.withheld = if self.kind == Kind::RecycleBin || (before > 0 && self.places.is_empty()) {
            Withheld::All
        } else if self.places.len() < before {
            Withheld::Some
        } else {
            Withheld::Nothing
        };
    }
    fn place(mut self, base: Base, rel: impl Into<String>, rules: Rules) -> Self {
        self.places.push(Place { base, rel: rel.into(), rules });
        self
    }
    fn all(mut self, base: &Base, rels: &[&str], rules: Rules) -> Self {
        for rel in rels {
            self = self.place(base.clone(), *rel, rules);
        }
        self
    }
    fn optional(mut self) -> Self {
        self.preselect = false;
        self
    }
    fn kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }
    fn used_by(mut self, processes: &'static [&'static str]) -> Self {
        self.processes = processes;
        self
    }
}

const DAY: Duration = Duration::from_secs(86_400);
const WEB_CACHES: [&str; 6] =
    ["Cache", "Code Cache", "GPUCache", "DawnCache", "DawnGraphiteCache", "DawnWebGPUCache"];

fn older_than(days: u32) -> Rules {
    Rules { min_age: DAY * days, ..Rules::default() }
}

/// Cache folders of one Chromium based profile folder.
fn web_caches(c: Category, base: &Base, profile: &str) -> Category {
    WEB_CACHES
        .iter()
        .fold(c, |c, cache| c.place(base.clone(), format!("{profile}\\{cache}"), Rules::default()))
}

fn is_profile(name: &str) -> bool {
    name == "Default" || name == "Guest Profile" || name.starts_with("Profile ")
}

fn chromium(c: Category, base: &Base, user_data: &str) -> Category {
    let c = c.all(
        base,
        &[
            &format!("{user_data}\\ShaderCache"),
            &format!("{user_data}\\GrShaderCache"),
            &format!("{user_data}\\GraphiteDawnCache"),
        ],
        Rules::default(),
    );
    subdirs(base, user_data)
        .into_iter()
        .filter(|n| is_profile(n))
        .fold(c, |c, p| web_caches(c, base, &format!("{user_data}\\{p}")))
}

fn thumbnail_file(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.ends_with(".db") && (n.starts_with("thumbcache_") || n.starts_with("iconcache_"))
}

fn cbs_log(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.starts_with("cbspersist_") && (n.ends_with(".log") || n.ends_with(".cab"))
}

fn browsers(r: &Roots) -> Vec<Category> {
    let local = Roots::user(&r.local);
    let roaming = Roots::user(&r.roaming);
    let group = t!("Browser", "Browsers");
    let subtitle = t!(
        "Zwischengespeicherte Webseiten. Cookies, Passwörter und Verlauf bleiben erhalten.",
        "Cached web content. Cookies, passwords and history are kept."
    );
    let new = |id, name: &str, procs: &'static [&'static str]| {
        Category::new(id, group.clone(), t!("{name}-Cache", "{name} cache"), subtitle.clone())
            .used_by(procs)
    };
    let chrome = chromium(
        new("browser-chrome", "Chrome", &["chrome.exe"]),
        &local,
        r"Google\Chrome\User Data",
    );
    let edge =
        chromium(new("browser-edge", "Edge", &["msedge.exe"]), &local, r"Microsoft\Edge\User Data");
    let brave = chromium(
        new("browser-brave", "Brave", &["brave.exe"]),
        &local,
        r"BraveSoftware\Brave-Browser\User Data",
    );
    let mut opera = new("browser-opera", "Opera", &["opera.exe"]);
    for dir in [r"Opera Software\Opera Stable", r"Opera Software\Opera GX Stable"] {
        for base in [&local, &roaming] {
            opera = web_caches(opera, base, dir);
            opera = web_caches(opera, base, &format!("{dir}\\Default"));
        }
    }
    let profiles = r"Mozilla\Firefox\Profiles";
    let firefox = subdirs(&local, profiles).into_iter().fold(
        new("browser-firefox", "Firefox", &["firefox.exe"]),
        |c, p| {
            c.all(
                &local,
                &[
                    &format!("{profiles}\\{p}\\cache2"),
                    &format!("{profiles}\\{p}\\startupCache"),
                    &format!("{profiles}\\{p}\\shader-cache"),
                ],
                Rules::default(),
            )
        },
    );
    vec![chrome, edge, firefox, brave, opera]
}

fn apps(r: &Roots) -> Vec<Category> {
    let local = Roots::user(&r.local);
    let roaming = Roots::user(&r.roaming);
    let group = t!("Apps", "Apps");
    let subtitle = t!(
        "Zwischenspeicher der App. Anmeldung, Einstellungen und heruntergeladene Inhalte bleiben.",
        "The app's cache. Sign-in, settings and downloads are kept."
    );
    let new = |id, name: &str, procs: &'static [&'static str]| {
        Category::new(id, group.clone(), t!("{name}-Cache", "{name} cache"), subtitle.clone())
            .used_by(procs)
    };

    let mut teams = new("app-teams", "Teams", &["ms-teams.exe", "teams.exe"]);
    let webview = r"Packages\MSTeams_8wekyb3d8bbwe\LocalCache\Microsoft\MSTeams\EBWebView";
    for p in subdirs(&local, webview) {
        teams = web_caches(teams, &local, &format!("{webview}\\{p}"));
    }
    teams = web_caches(teams, &roaming, r"Microsoft\Teams");

    let mut discord =
        new("app-discord", "Discord", &["discord.exe", "discordptb.exe", "discordcanary.exe"]);
    for dir in ["discord", "discordptb", "discordcanary"] {
        discord = web_caches(discord, &roaming, dir);
    }

    // Not `Storage`: it also holds the songs saved for offline use.
    let mut spotify = new("app-spotify", "Spotify", &["spotify.exe"]);
    for dir in [
        r"Spotify\Browser",
        r"Packages\SpotifyAB.SpotifyMusic_zpdnekdrzrea0\LocalCache\Spotify\Browser",
    ] {
        spotify = web_caches(spotify, &local, dir);
    }

    let steam = new("app-steam", "Steam", &["steam.exe", "steamwebhelper.exe"]);
    let steam = web_caches(steam, &local, r"Steam\htmlcache");
    let steam = web_caches(steam, &local, r"Steam\htmlcache\Default");

    let code = new("app-vscode", "VS Code", &["code.exe"]);
    let code = web_caches(code, &roaming, "Code").all(
        &roaming,
        &[r"Code\CachedData", r"Code\CachedExtensionVSIXs"],
        Rules::default(),
    );
    let code = code.place(roaming.clone(), r"Code\logs", older_than(7));
    vec![teams, discord, spotify, steam, code]
}

fn developer(r: &Roots) -> Vec<Category> {
    let local = Roots::user(&r.local);
    let group = t!("Entwicklung", "Development");
    let subtitle = t!(
        "Heruntergeladene Pakete; werden beim nächsten Bauen erneut geladen.",
        "Downloaded packages; fetched again on the next build."
    );
    let new = |id, title| Category::new(id, group.clone(), title, subtitle.clone()).optional();
    vec![
        new("dev-npm", t!("npm-Cache", "npm cache"))
            .place(local.clone(), r"npm-cache\_cacache", Rules::default()),
        new("dev-pip", t!("pip-Cache", "pip cache"))
            .place(local.clone(), r"pip\cache", Rules::default()),
        new("dev-nuget", t!("NuGet-HTTP-Cache", "NuGet HTTP cache"))
            .place(local.clone(), r"NuGet\v3-cache", Rules::default()),
    ]
}

fn graphics(r: &Roots) -> Vec<Category> {
    let local = Roots::user(&r.local);
    let low = Roots::user(&r.local_low);
    let data = Roots::machine(&r.program_data);
    let group = t!("Grafik", "Graphics");
    let subtitle = t!(
        "Vorberechnete Grafikdaten. Spiele bauen sie neu auf; der erste Start dauert länger.",
        "Precompiled graphics data. Games rebuild it; the first start takes longer."
    );
    let new = |id, title| Category::new(id, group.clone(), title, subtitle.clone());
    vec![
        new("shader-directx", t!("DirectX-Shader-Cache", "DirectX shader cache"))
            .place(local.clone(), "D3DSCache", Rules::default()),
        new("shader-nvidia", t!("NVIDIA-Shader-Cache", "NVIDIA shader cache"))
            .all(&local, &[r"NVIDIA\DXCache", r"NVIDIA\GLCache"], Rules::default())
            .place(low, r"NVIDIA\PerDriverVersion\DXCache", Rules::default())
            .place(data, r"NVIDIA Corporation\NV_Cache", Rules::default()),
        new("shader-amd", t!("AMD-Shader-Cache", "AMD shader cache")).all(
            &local,
            &[r"AMD\DxCache", r"AMD\DxcCache", r"AMD\GLCache", r"AMD\VkCache"],
            Rules::default(),
        ),
    ]
}

fn windows(r: &Roots) -> Vec<Category> {
    let local = Roots::user(&r.local);
    let win = Roots::machine(&r.windows);
    let data = Roots::machine(&r.program_data);
    let temp = t!("Temporäre Dateien", "Temporary files");
    let group = t!("Windows", "Windows");
    let new = |id, group: &Text, title, subtitle| Category::new(id, group.clone(), title, subtitle);

    let temp_subtitle = t!(
        "Älter als 7 Tage. Was laufende Programme oder ausstehende Installationen brauchen, bleibt.",
        "Older than 7 days. Whatever running programs or pending installations need is kept."
    );
    let temp_rules = Rules { guarded: true, ..older_than(7) };
    let user_temp = new(
        "temp-user",
        &temp,
        t!("Temporäre Benutzerdateien", "User temporary files"),
        temp_subtitle.clone(),
    )
    .place(local.clone(), "Temp", temp_rules);
    let system_temp = new(
        "temp-windows",
        &temp,
        t!("Temporäre Windows-Dateien", "Windows temporary files"),
        temp_subtitle,
    )
    .place(win.clone(), "Temp", temp_rules);

    let update = new(
        "windows-update",
        &group,
        t!("Windows-Update-Downloads", "Windows Update downloads"),
        t!(
            "Bereits installierte Updatepakete. Der Updatedienst wird kurz angehalten.",
            "Already installed update packages. The update service is stopped briefly."
        ),
    )
    .kind(Kind::UpdateCache)
    .place(win.clone(), r"SoftwareDistribution\Download", Rules::default());

    let delivery = new(
        "delivery-optimization",
        &group,
        t!("Übermittlungsoptimierung", "Delivery Optimization"),
        t!("Zwischenspeicher zum Verteilen von Updates.", "Cache used to share updates."),
    )
    .place(
        win.clone(),
        r"ServiceProfiles\NetworkService\AppData\Local\Microsoft\Windows\DeliveryOptimization\Cache",
        Rules::default(),
    )
    .place(data.clone(), r"Microsoft\Windows\DeliveryOptimization\Cache", Rules::default());

    let thumbnails = new(
        "thumbnails",
        &group,
        t!("Miniaturansichten und Symbole", "Thumbnails and icons"),
        t!(
            "Vorschaubilder; der Explorer erstellt sie neu. Geöffnete Dateien bleiben.",
            "Preview images; Explorer recreates them. Open files stay."
        ),
    )
    .place(
        local.clone(),
        r"Microsoft\Windows\Explorer",
        Rules { name: Some(thumbnail_file), recurse: false, ..Rules::default() },
    );

    let reports = new(
        "error-reports",
        &group,
        t!("Fehlerberichte", "Error reports"),
        t!("Gesammelte Absturzberichte von Windows.", "Crash reports collected by Windows."),
    )
    .all(
        &data,
        &[
            r"Microsoft\Windows\WER\ReportQueue",
            r"Microsoft\Windows\WER\ReportArchive",
            r"Microsoft\Windows\WER\Temp",
        ],
        Rules::default(),
    )
    .all(
        &local,
        &[r"Microsoft\Windows\WER\ReportQueue", r"Microsoft\Windows\WER\ReportArchive"],
        Rules::default(),
    );

    let dumps = new(
        "crash-dumps",
        &group,
        t!("Absturzabbilder", "Crash dumps"),
        t!("Älter als 30 Tage; nur zur Fehlersuche nötig.", "Older than 30 days; only for debugging."),
    )
    .place(local.clone(), "CrashDumps", older_than(30))
    .all(&win, &["Minidump", "LiveKernelReports"], older_than(30));

    let logs = new(
        "cbs-logs",
        &group,
        t!("Alte Windows-Protokolle", "Old Windows logs"),
        t!(
            "Archivierte Wartungsprotokolle (CBS), älter als 7 Tage.",
            "Archived servicing logs (CBS), older than 7 days."
        ),
    )
    .place(win.clone(), r"Logs\CBS", Rules { name: Some(cbs_log), ..older_than(7) });

    let components = new(
        "component-store",
        &group,
        t!("Komponentenspeicher (DISM)", "Component store (DISM)"),
        t!(
            "Entfernt ersetzte Systemkomponenten. Dauert lange und kann nicht abgebrochen werden.",
            "Removes superseded system components. Takes long and cannot be cancelled."
        ),
    )
    .optional()
    .kind(Kind::Components);

    let mut old = new(
        "windows-old",
        &group,
        t!("Vorherige Windows-Installation", "Previous Windows installation"),
        t!(
            "Windows.old: danach ist keine Rückkehr zur alten Version möglich. Kann eigene Dateien enthalten.",
            "Windows.old: going back to the old version is no longer possible. May contain personal files."
        ),
    )
    .optional()
    .kind(Kind::WindowsOld);
    if let Some(drive) = r.windows.parent() {
        let rules = Rules { remove_links: true, backup: true, ..Rules::default() };
        old = old.place(Roots::machine(drive), "Windows.old", rules);
    }

    let bin = new(
        "recycle-bin",
        &temp,
        t!("Papierkorb", "Recycle bin"),
        t!(
            "Gelöschte Dateien aller Laufwerke. Danach nicht wiederherstellbar.",
            "Deleted files on all drives. Cannot be restored afterwards."
        ),
    )
    .optional()
    .kind(Kind::RecycleBin);

    vec![user_temp, system_temp, bin, update, delivery, thumbnails, reports, dumps, logs, components, old]
}

/// All categories for these roots; profile folders are looked up now.
pub fn categories(r: &Roots) -> Vec<Category> {
    let mut all = windows(r);
    all.extend(graphics(r));
    all.extend(browsers(r));
    all.extend(apps(r));
    all.extend(developer(r));
    all
}
