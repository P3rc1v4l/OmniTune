//! The static list of everything the optimisation module may touch. Nothing outside this list is
//! ever written, neither when applying nor when reverting.
//!
//! Never add anything that weakens Defender, firewall, SmartScreen, UAC or Windows Update, no
//! "memory boosters" and no registry cleaning.
use omni_core::{Text, t};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hive {
    Machine,
    User,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Data {
    Dword(u32),
    Sz(&'static str),
}

/// One registry value. `None` means "value does not exist".
#[derive(Debug)]
pub struct Reg {
    pub hive: Hive,
    pub key: &'static str,
    /// Empty string is the default value of the key.
    pub name: &'static str,
    pub on: Data,
    /// Documented Windows default, used when no previous state was stored.
    pub default: Option<Data>,
    /// A missing value behaves like `on`.
    pub absent_is_on: bool,
}

#[derive(Debug)]
pub enum Op {
    Reg(Reg),
    /// Start type as in the service control manager (2 automatic, 3 manual, 4 disabled).
    Service { name: &'static str, on: u32, default: u32 },
    /// Scheduled task; applied means disabled, default is enabled.
    TaskOff { folder: &'static str, name: &'static str },
    HibernateOff,
    HighPerformancePlan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Privacy,
    Search,
    Explorer,
    Taskbar,
    Performance,
    Gaming,
    Energy,
    AiEdge,
    Storage,
    Comfort,
}

impl Group {
    pub fn title(self) -> Text {
        match self {
            Group::Privacy => t!("Datenschutz", "Privacy"),
            Group::Search => t!("Suche & Startmenü", "Search & Start menu"),
            Group::Explorer => t!("Explorer", "Explorer"),
            Group::Taskbar => t!("Taskleiste", "Taskbar"),
            Group::Performance => t!("Leistung", "Performance"),
            Group::Gaming => t!("Gaming", "Gaming"),
            Group::Energy => t!("Energie", "Power"),
            Group::AiEdge => t!("KI & Edge", "AI & Edge"),
            Group::Storage => t!("Speicher", "Storage"),
            Group::Comfort => t!("Komfort", "Comfort"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    Low,
    Medium,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Needs {
    Nothing,
    Explorer,
    SignOut,
    Restart,
}

/// Condition beyond the build number under which a tweak is offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Requires {
    Nothing,
    /// The first registry value already exists (the driver supports the feature).
    ExistingValue,
    /// The system can hibernate.
    Hibernation,
}

#[derive(Debug)]
pub struct Tweak {
    pub id: &'static str,
    pub group: Group,
    pub title: Text,
    pub explain: Text,
    pub side_effects: Text,
    pub risk: Risk,
    pub needs: Needs,
    /// Ticked by default when not yet applied (only honoured for low risk).
    pub recommended: bool,
    pub min_build: u32,
    pub max_build: u32,
    pub requires: Requires,
    pub ops: Vec<Op>,
}

impl Tweak {
    fn min(mut self, build: u32) -> Self {
        self.min_build = build;
        self
    }
    fn max(mut self, build: u32) -> Self {
        self.max_build = build;
        self
    }
    fn rec(mut self) -> Self {
        self.recommended = true;
        self
    }
    fn risk(mut self, risk: Risk) -> Self {
        self.risk = risk;
        self
    }
    fn needs(mut self, needs: Needs) -> Self {
        self.needs = needs;
        self
    }
    fn requires(mut self, requires: Requires) -> Self {
        self.requires = requires;
        self
    }
}

fn tweak(
    id: &'static str,
    group: Group,
    title: Text,
    explain: Text,
    side_effects: Text,
    ops: Vec<Op>,
) -> Tweak {
    Tweak {
        id,
        group,
        title,
        explain,
        side_effects,
        risk: Risk::Low,
        needs: Needs::Nothing,
        recommended: false,
        min_build: 19045,
        max_build: u32::MAX,
        requires: Requires::Nothing,
        ops,
    }
}

fn reg(hive: Hive, key: &'static str, name: &'static str, on: Data, default: Option<Data>) -> Op {
    Op::Reg(Reg { hive, key, name, on, default, absent_is_on: false })
}

/// DWORD below HKCU; `default` `None` means the value is normally missing.
fn cu(key: &'static str, name: &'static str, on: u32, default: Option<u32>) -> Op {
    reg(Hive::User, key, name, Data::Dword(on), default.map(Data::Dword))
}

fn lm(key: &'static str, name: &'static str, on: u32, default: Option<u32>) -> Op {
    reg(Hive::Machine, key, name, Data::Dword(on), default.map(Data::Dword))
}

fn cu_sz(key: &'static str, name: &'static str, on: &'static str, default: &'static str) -> Op {
    reg(Hive::User, key, name, Data::Sz(on), Some(Data::Sz(default)))
}

const ADVANCED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
const EXPLORER: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer";
const CDM: &str = r"Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager";
const SEARCH: &str = r"Software\Microsoft\Windows\CurrentVersion\Search";
const SEARCH_SETTINGS: &str = r"Software\Microsoft\Windows\CurrentVersion\SearchSettings";
const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const EDGE: &str = r"SOFTWARE\Policies\Microsoft\Edge";
const WIN11: u32 = 22000;

/// Content delivery switches that are on (1) by default.
fn cdm(names: &[&'static str]) -> Vec<Op> {
    names.iter().map(|n| cu(CDM, n, 0, Some(1))).collect()
}

fn none() -> Text {
    t!("Keine bekannten.", "None known.")
}

fn managed() -> Text {
    t!(
        "Wird als Richtlinie gesetzt; die Einstellungen zeigen dann „Wird von Ihrer Organisation verwaltet“.",
        "Set as a policy; Settings then shows \"Managed by your organization\"."
    )
}

pub fn catalog() -> Vec<Tweak> {
    let mut all = privacy();
    all.extend(search());
    all.extend(explorer());
    all.extend(taskbar());
    all.extend(performance());
    all.extend(gaming_energy());
    all.extend(ai_storage_comfort());
    all
}

fn privacy() -> Vec<Tweak> {
    use Group::Privacy as G;
    vec![
        tweak(
            "privacy.advertising_id", G,
            t!("Werbe-ID abschalten", "Turn off advertising ID"),
            t!("Apps dürfen keine Kennung mehr verwenden, um Werbung auf Sie zuzuschneiden.", "Apps can no longer use an identifier to personalise ads."),
            t!("Werbung in Apps ist weniger passend.", "Ads inside apps are less relevant."),
            vec![cu(r"Software\Microsoft\Windows\CurrentVersion\AdvertisingInfo", "Enabled", 0, Some(1))],
        ).rec(),
        tweak(
            "privacy.tailored_experiences", G,
            t!("Maßgeschneiderte Erfahrungen abschalten", "Turn off tailored experiences"),
            t!("Microsoft nutzt Diagnosedaten nicht mehr für personalisierte Tipps und Werbung.", "Microsoft no longer uses diagnostic data for personalised tips and ads."),
            none(),
            vec![cu(r"Software\Microsoft\Windows\CurrentVersion\Privacy", "TailoredExperiencesWithDiagnosticDataEnabled", 0, Some(1))],
        ).rec(),
        tweak(
            "privacy.feedback", G,
            t!("Feedback-Abfragen abschalten", "Turn off feedback prompts"),
            t!("Windows fragt nicht mehr nach Ihrer Meinung.", "Windows stops asking for your feedback."),
            none(),
            vec![cu(r"Software\Microsoft\Siuf\Rules", "NumberOfSIUFInPeriod", 0, None)],
        ).rec(),
        tweak(
            "privacy.activity_history", G,
            t!("Aktivitätsverlauf abschalten", "Turn off activity history"),
            t!("Aktivitäten werden nicht gespeichert und nicht an Microsoft übertragen.", "Activities are neither stored nor uploaded to Microsoft."),
            managed(),
            vec![
                lm(r"SOFTWARE\Policies\Microsoft\Windows\System", "PublishUserActivities", 0, None),
                lm(r"SOFTWARE\Policies\Microsoft\Windows\System", "UploadUserActivities", 0, None),
            ],
        ).rec(),
        tweak(
            "privacy.typing_inking", G,
            t!("Keine Eingabe- und Freihanddaten sammeln", "Do not collect typing and inking data"),
            t!("Windows legt kein persönliches Wörterbuch aus Tastatur- und Stifteingaben mehr an.", "Windows stops building a personal dictionary from typing and pen input."),
            t!("Wortvorschläge und Handschrifterkennung lernen nicht mehr dazu.", "Text suggestions and handwriting recognition stop learning."),
            vec![
                cu(r"Software\Microsoft\InputPersonalization", "RestrictImplicitTextCollection", 1, Some(0)),
                cu(r"Software\Microsoft\InputPersonalization", "RestrictImplicitInkCollection", 1, Some(0)),
                cu(r"Software\Microsoft\InputPersonalization\TrainedDataStore", "HarvestContacts", 0, Some(1)),
                cu(r"Software\Microsoft\Personalization\Settings", "AcceptedPrivacyPolicy", 0, Some(1)),
                cu(r"Software\Microsoft\Input\TIPC", "Enabled", 0, Some(1)),
            ],
        ),
        tweak(
            "privacy.diagnostic_required", G,
            t!("Nur erforderliche Diagnosedaten senden", "Send required diagnostic data only"),
            t!("Begrenzt die Telemetrie auf das für Sicherheit und Updates erforderliche Minimum.", "Limits telemetry to the minimum needed for security and updates."),
            t!("Als Richtlinie gesetzt („von Ihrer Organisation verwaltet“). Windows-Insider-Builds benötigen optionale Daten.", "Set as a policy (\"managed by your organization\"). Windows Insider builds need optional data."),
            vec![lm(r"SOFTWARE\Policies\Microsoft\Windows\DataCollection", "AllowTelemetry", 1, None)],
        ).rec(),
        tweak(
            "privacy.online_speech", G,
            t!("Online-Spracherkennung abschalten", "Turn off online speech recognition"),
            t!("Sprachaufnahmen werden nicht an Microsoft gesendet.", "Voice recordings are not sent to Microsoft."),
            t!("Diktieren mit Windows+H funktioniert dann nicht.", "Voice typing with Windows+H stops working."),
            vec![cu(r"Software\Microsoft\Speech_OneCore\Settings\OnlineSpeechPrivacy", "HasAccepted", 0, None)],
        ).risk(Risk::Medium),
        tweak(
            "privacy.language_list", G,
            t!("Sprachliste nicht an Websites weitergeben", "Do not share the language list with websites"),
            t!("Websites bekommen nicht mehr die Liste Ihrer Windows-Sprachen.", "Websites no longer receive your Windows language list."),
            t!("Manche Websites wählen dann eine andere Sprache.", "Some websites may pick another language."),
            vec![cu(r"Control Panel\International\User Profile", "HttpAcceptLanguageOptOut", 1, None)],
        ),
        tweak(
            "privacy.app_launch_tracking", G,
            t!("App-Starts nicht protokollieren", "Do not track app launches"),
            t!("Windows merkt sich nicht mehr, welche Programme Sie starten.", "Windows no longer records which programs you start."),
            t!("„Meistverwendet“ im Startmenü bleibt leer.", "\"Most used\" in Start stays empty."),
            vec![cu(ADVANCED, "Start_TrackProgs", 0, Some(1))],
        ).needs(Needs::Explorer),
        tweak(
            "privacy.start_suggestions", G,
            t!("Vorschläge im Startmenü abschalten", "Turn off suggestions in Start"),
            t!("Keine App-Werbung im Startmenü.", "No app advertising in Start."),
            none(),
            cdm(&["SystemPaneSuggestionsEnabled", "SubscribedContent-338388Enabled"]),
        ).rec().needs(Needs::Explorer),
        tweak(
            "privacy.start_tips", G,
            t!("Empfehlungen im Startmenü abschalten (Windows 11)", "Turn off Start recommendations for tips and apps (Windows 11)"),
            t!("Keine Empfehlungen für Tipps, Verknüpfungen und neue Apps im Startmenü.", "No recommendations for tips, shortcuts and new apps in Start."),
            none(),
            vec![cu(ADVANCED, "Start_IrisRecommendations", 0, Some(1))],
        ).rec().min(22621).needs(Needs::Explorer),
        tweak(
            "privacy.account_notifications", G,
            t!("Konto-Hinweise im Startmenü abschalten", "Turn off account notifications in Start"),
            t!("Keine Hinweise zum Microsoft-Konto am Profilbild.", "No Microsoft account nags on the profile picture."),
            none(),
            vec![cu(ADVANCED, "Start_AccountNotifications", 0, Some(1))],
        ).rec().min(22621).needs(Needs::Explorer),
        tweak(
            "privacy.windows_tips", G,
            t!("Windows-Tipps abschalten", "Turn off Windows tips"),
            t!("Keine Benachrichtigungen mit Tipps und Vorschlägen.", "No notifications with tips and suggestions."),
            none(),
            cdm(&["SubscribedContent-338389Enabled", "SoftLandingEnabled"]),
        ).rec(),
        tweak(
            "privacy.settings_suggestions", G,
            t!("Vorschläge in den Einstellungen abschalten", "Turn off suggestions in Settings"),
            t!("Die App „Einstellungen“ zeigt keine vorgeschlagenen Inhalte.", "The Settings app shows no suggested content."),
            none(),
            cdm(&["SubscribedContent-338393Enabled", "SubscribedContent-353694Enabled", "SubscribedContent-353696Enabled"]),
        ).rec(),
        tweak(
            "privacy.welcome_experience", G,
            t!("Willkommensseiten nach Updates abschalten", "Turn off welcome pages after updates"),
            t!("Keine Vollbild-Hinweise zu neuen Funktionen und kein „Gerät fertig einrichten“.", "No full screen feature tours and no \"finish setting up your device\"."),
            none(),
            vec![
                cu(CDM, "SubscribedContent-310093Enabled", 0, Some(1)),
                cu(r"Software\Microsoft\Windows\CurrentVersion\UserProfileEngagement", "ScoobeSystemSettingEnabled", 0, None),
            ],
        ).rec(),
        tweak(
            "privacy.silent_apps", G,
            t!("Keine automatisch installierten Werbe-Apps", "No silently installed promoted apps"),
            t!("Windows installiert keine vorgeschlagenen Apps im Hintergrund.", "Windows does not install suggested apps in the background."),
            none(),
            cdm(&["SilentInstalledAppsEnabled"]),
        ).rec(),
        tweak(
            "privacy.lockscreen_tips", G,
            t!("Werbung und Tipps auf dem Sperrbildschirm abschalten", "Turn off ads and tips on the lock screen"),
            t!("Der Sperrbildschirm zeigt nur das Bild.", "The lock screen shows the picture only."),
            none(),
            cdm(&["RotatingLockScreenOverlayEnabled", "SubscribedContent-338387Enabled"]),
        ).rec(),
        tweak(
            "privacy.explorer_ads", G,
            t!("Anbieter-Werbung im Explorer abschalten", "Turn off sync provider ads in Explorer"),
            t!("Keine Hinweise zu OneDrive oder Microsoft 365 im Explorer.", "No OneDrive or Microsoft 365 notices inside Explorer."),
            none(),
            vec![cu(ADVANCED, "ShowSyncProviderNotifications", 0, Some(1))],
        ).rec().needs(Needs::Explorer),
        tweak(
            "privacy.diagtrack_service", G,
            t!("Telemetriedienst deaktivieren", "Disable the telemetry service"),
            t!("Deaktiviert „Benutzererfahrungen und Telemetrie im verbundenen Modus“ (DiagTrack).", "Disables \"Connected User Experiences and Telemetry\" (DiagTrack)."),
            t!("Feedback-Hub, Insider-Programm und manche Diagnosen funktionieren nicht.", "Feedback Hub, the Insider program and some diagnostics stop working."),
            vec![Op::Service { name: "DiagTrack", on: 4, default: 2 }],
        ).risk(Risk::Medium).needs(Needs::Restart),
        tweak(
            "privacy.ceip_tasks", G,
            t!("Programm zur Benutzerfreundlichkeit: Aufgaben abschalten", "Disable customer experience program tasks"),
            t!("Deaktiviert die geplanten Aufgaben, die Nutzungsstatistiken sammeln.", "Disables the scheduled tasks that collect usage statistics."),
            none(),
            vec![
                Op::TaskOff { folder: r"\Microsoft\Windows\Customer Experience Improvement Program", name: "Consolidator" },
                Op::TaskOff { folder: r"\Microsoft\Windows\Customer Experience Improvement Program", name: "UsbCeip" },
            ],
        ).rec(),
    ]
}

fn search() -> Vec<Tweak> {
    use Group::Search as G;
    vec![
        tweak(
            "search.web", G,
            t!("Websuche im Startmenü abschalten", "Turn off web search in Start"),
            t!("Die Suche zeigt nur Treffer vom eigenen PC, nichts geht an Bing.", "Search only shows results from this PC, nothing is sent to Bing."),
            t!("Keine Web-Vorschläge mehr. Auch die Vorschlagsliste im Explorer-Suchfeld entfällt.", "No web suggestions. The suggestion list in Explorer's search box is gone too."),
            vec![
                cu(r"Software\Policies\Microsoft\Windows\Explorer", "DisableSearchBoxSuggestions", 1, None),
                cu(SEARCH, "BingSearchEnabled", 0, None),
            ],
        ).rec().needs(Needs::Explorer),
        tweak(
            "search.highlights", G,
            t!("Such-Highlights abschalten", "Turn off search highlights"),
            t!("Keine wechselnden Bilder und Nachrichten im Suchfeld.", "No changing pictures and news in the search box."),
            none(),
            vec![cu(SEARCH_SETTINGS, "IsDynamicSearchBoxEnabled", 0, Some(1))],
        ).rec(),
        tweak(
            "search.cloud", G,
            t!("Cloudsuche abschalten", "Turn off cloud content search"),
            t!("Die Windows-Suche durchsucht keine Inhalte aus Microsoft- und Geschäftskonten.", "Windows search does not look into Microsoft or work account content."),
            t!("OneDrive-, Outlook- und SharePoint-Treffer fehlen.", "OneDrive, Outlook and SharePoint results are missing."),
            vec![
                cu(SEARCH_SETTINGS, "IsAADCloudSearchEnabled", 0, Some(1)),
                cu(SEARCH_SETTINGS, "IsMSACloudSearchEnabled", 0, Some(1)),
            ],
        ),
        tweak(
            "search.history", G,
            t!("Suchverlauf auf diesem Gerät abschalten", "Turn off search history on this device"),
            t!("Die Suche merkt sich keine früheren Suchbegriffe.", "Search does not remember earlier queries."),
            t!("Keine Vorschläge aus früheren Suchen.", "No suggestions from earlier searches."),
            vec![cu(SEARCH_SETTINGS, "IsDeviceSearchHistoryEnabled", 0, Some(1))],
        ),
    ]
}

fn explorer() -> Vec<Tweak> {
    use Group::Explorer as G;
    vec![
        tweak(
            "explorer.file_extensions", G,
            t!("Dateiendungen anzeigen", "Show file extensions"),
            t!("Macht getarnte Dateien wie „Rechnung.pdf.exe“ erkennbar.", "Reveals disguised files such as \"invoice.pdf.exe\"."),
            none(),
            vec![cu(ADVANCED, "HideFileExt", 0, Some(1))],
        ).rec().needs(Needs::Explorer),
        tweak(
            "explorer.hidden_files", G,
            t!("Versteckte Dateien anzeigen", "Show hidden files"),
            t!("Zeigt Dateien und Ordner mit dem Attribut „Versteckt“.", "Shows files and folders marked as hidden."),
            t!("Mehr Einträge; versehentliches Löschen ist leichter.", "More entries; accidental deletion is easier."),
            vec![cu(ADVANCED, "Hidden", 1, Some(2))],
        ).needs(Needs::Explorer),
        tweak(
            "explorer.open_this_pc", G,
            t!("Explorer mit „Dieser PC“ öffnen", "Open Explorer to This PC"),
            t!("Neue Fenster zeigen Laufwerke statt der Startseite.", "New windows show drives instead of Home."),
            none(),
            vec![cu(ADVANCED, "LaunchTo", 1, None)],
        ),
        tweak(
            "explorer.classic_menu", G,
            t!("Klassisches Kontextmenü", "Classic context menu"),
            t!("Rechtsklick zeigt sofort das vollständige Menü wie unter Windows 10.", "Right click shows the full Windows 10 style menu immediately."),
            t!("Nicht von Microsoft unterstützter Schalter; ein Windows-Update kann ihn wirkungslos machen.", "Not a supported switch; a Windows update may make it ineffective."),
            vec![reg(
                Hive::User,
                r"Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}\InprocServer32",
                "",
                Data::Sz(""),
                None,
            )],
        ).min(WIN11).needs(Needs::Explorer),
        tweak(
            "explorer.full_path", G,
            t!("Vollständigen Pfad in der Titelleiste anzeigen", "Show the full path in the title bar"),
            t!("Fenstertitel und Taskleiste zeigen den ganzen Ordnerpfad.", "Window title and taskbar show the whole folder path."),
            none(),
            vec![cu(r"Software\Microsoft\Windows\CurrentVersion\Explorer\CabinetState", "FullPath", 1, Some(0))],
        ).needs(Needs::Explorer),
        tweak(
            "explorer.compact_view", G,
            t!("Kompakte Ansicht", "Compact view"),
            t!("Weniger Abstand zwischen den Einträgen im Explorer.", "Less spacing between items in Explorer."),
            t!("Kleinere Ziele bei Touch-Bedienung.", "Smaller targets for touch."),
            vec![cu(ADVANCED, "UseCompactMode", 1, Some(0))],
        ).min(WIN11).needs(Needs::Explorer),
        tweak(
            "explorer.recent_files", G,
            t!("Zuletzt verwendete Dateien ausblenden", "Hide recent files"),
            t!("Schnellzugriff zeigt weder zuletzt benutzte Dateien noch häufige Ordner.", "Quick access shows neither recent files nor frequent folders."),
            t!("Angeheftete Ordner bleiben; der Komfort des Verlaufs entfällt.", "Pinned folders stay; the history shortcut is gone."),
            vec![
                cu(EXPLORER, "ShowRecent", 0, Some(1)),
                cu(EXPLORER, "ShowFrequent", 0, Some(1)),
            ],
        ).needs(Needs::Explorer),
    ]
}

fn taskbar() -> Vec<Tweak> {
    use Group::Taskbar as G;
    vec![
        tweak(
            "taskbar.widgets", G,
            t!("Widgets abschalten", "Turn off widgets"),
            t!("Entfernt das Widgets-Feld mit Wetter und Nachrichten.", "Removes the widgets board with weather and news."),
            managed(),
            vec![lm(r"SOFTWARE\Policies\Microsoft\Dsh", "AllowNewsAndInterests", 0, None)],
        ).rec().min(WIN11).needs(Needs::SignOut),
        tweak(
            "taskbar.news", G,
            t!("Neuigkeiten und interessante Themen abschalten", "Turn off News and interests"),
            t!("Entfernt Wetter und Nachrichten aus der Taskleiste.", "Removes weather and news from the taskbar."),
            managed(),
            vec![lm(r"SOFTWARE\Policies\Microsoft\Windows\Windows Feeds", "EnableFeeds", 0, None)],
        ).rec().max(WIN11 - 1).needs(Needs::SignOut),
        tweak(
            "taskbar.task_view", G,
            t!("Taskansicht-Schaltfläche ausblenden", "Hide the Task View button"),
            t!("Windows+Tab funktioniert weiterhin.", "Windows+Tab keeps working."),
            none(),
            vec![cu(ADVANCED, "ShowTaskViewButton", 0, Some(1))],
        ).needs(Needs::Explorer),
        tweak(
            "taskbar.search_icon", G,
            t!("Suchfeld zum Symbol verkleinern", "Shrink the search box to an icon"),
            t!("Schafft Platz in der Taskleiste.", "Frees space on the taskbar."),
            none(),
            vec![cu(SEARCH, "SearchboxTaskbarMode", 1, None)],
        ).needs(Needs::Explorer),
        tweak(
            "taskbar.align_left", G,
            t!("Taskleiste linksbündig", "Align the taskbar left"),
            t!("Startknopf wieder unten links.", "Start button back in the bottom left corner."),
            none(),
            vec![cu(ADVANCED, "TaskbarAl", 0, Some(1))],
        ).min(WIN11),
        tweak(
            "taskbar.end_task", G,
            t!("„Task beenden“ im Taskleisten-Menü", "\"End task\" in the taskbar menu"),
            t!("Hängende Programme lassen sich per Rechtsklick beenden.", "Hung programs can be closed with a right click."),
            t!("Beim Beenden gehen ungespeicherte Daten verloren.", "Ending a task loses unsaved data."),
            vec![cu(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced\TaskbarDeveloperSettings", "TaskbarEndTask", 1, None)],
        ).min(22631),
    ]
}

fn performance() -> Vec<Tweak> {
    use Group::Performance as G;
    vec![
        tweak(
            "performance.animations", G,
            t!("Fenster- und Taskleisten-Animationen abschalten", "Turn off window and taskbar animations"),
            t!("Fenster erscheinen ohne Übergänge und wirken dadurch flotter.", "Windows appear without transitions and feel snappier."),
            t!("Weniger weiche Optik.", "Less smooth appearance."),
            vec![
                cu_sz(r"Control Panel\Desktop\WindowMetrics", "MinAnimate", "0", "1"),
                cu(ADVANCED, "TaskbarAnimations", 0, Some(1)),
            ],
        ).needs(Needs::SignOut),
        tweak(
            "performance.menu_delay", G,
            t!("Menüs schneller öffnen", "Open menus faster"),
            t!("Verkürzt die Wartezeit für Untermenüs von 400 auf 100 ms.", "Shortens the submenu delay from 400 to 100 ms."),
            none(),
            vec![cu_sz(r"Control Panel\Desktop", "MenuShowDelay", "100", "400")],
        ).needs(Needs::SignOut),
        tweak(
            "performance.startup_delay", G,
            t!("Start-Verzögerung für Autostart entfernen", "Remove the startup app delay"),
            t!("Autostart-Programme starten ohne künstliche Wartezeit.", "Startup programs launch without the artificial delay."),
            t!("Bei vielen Autostarts kann die Anmeldung kurz zäher wirken.", "With many startup apps sign-in may feel sluggish for a moment."),
            vec![cu(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Serialize", "StartupDelayInMSec", 0, None)],
        ).needs(Needs::SignOut),
        tweak(
            "performance.game_mode", G,
            t!("Spielemodus einschalten", "Turn on Game Mode"),
            t!("Windows gibt laufenden Spielen Vorrang.", "Windows gives running games priority."),
            none(),
            vec![Op::Reg(Reg {
                hive: Hive::User,
                key: r"Software\Microsoft\GameBar",
                name: "AutoGameModeEnabled",
                on: Data::Dword(1),
                default: None,
                absent_is_on: true,
            })],
        ).rec(),
        tweak(
            "performance.gpu_scheduling", G,
            t!("Hardwarebeschleunigte GPU-Planung", "Hardware accelerated GPU scheduling"),
            t!("Die Grafikkarte verwaltet ihren Speicher selbst; kann Latenzen senken.", "The GPU manages its own memory; can lower latency."),
            t!("Bei manchen Treibern Ruckeln oder Probleme mit Aufnahmeprogrammen.", "With some drivers stutter or problems with capture tools."),
            vec![lm(r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers", "HwSchMode", 2, Some(1))],
        ).risk(Risk::Medium).needs(Needs::Restart).requires(Requires::ExistingValue),
        tweak(
            "performance.high_performance_plan", G,
            t!("Energiesparplan „Höchstleistung“", "\"High performance\" power plan"),
            t!("Der Prozessor taktet nicht mehr herunter.", "The processor no longer clocks down."),
            t!("Höherer Verbrauch, mehr Wärme und Lüfter; auf Akku deutlich kürzere Laufzeit.", "Higher power draw, heat and fan noise; much shorter battery life."),
            vec![Op::HighPerformancePlan],
        ).risk(Risk::Medium),
        tweak(
            "performance.background_apps", G,
            t!("Hintergrund-Apps abschalten", "Turn off background apps"),
            t!("Store-Apps laufen nicht mehr im Hintergrund.", "Store apps no longer run in the background."),
            t!("Keine Live-Kacheln, verspätete Benachrichtigungen, Wecker-Apps eventuell stumm.", "No live tiles, late notifications, alarm apps may stay silent."),
            vec![cu(r"Software\Microsoft\Windows\CurrentVersion\BackgroundAccessApplications", "GlobalUserDisabled", 1, Some(0))],
        ).risk(Risk::Medium).max(WIN11 - 1).needs(Needs::SignOut),
        tweak(
            "performance.background_apps_policy", G,
            t!("Hintergrund-Apps abschalten", "Turn off background apps"),
            t!("Store-Apps laufen nicht mehr im Hintergrund.", "Store apps no longer run in the background."),
            t!("Verspätete Benachrichtigungen, Wecker-Apps eventuell stumm. Als Richtlinie für alle Benutzer.", "Late notifications, alarm apps may stay silent. Policy for all users."),
            vec![lm(r"SOFTWARE\Policies\Microsoft\Windows\AppPrivacy", "LetAppsRunInBackground", 2, None)],
        ).risk(Risk::Medium).min(WIN11).needs(Needs::Restart),
        tweak(
            "performance.transparency", G,
            t!("Transparenzeffekte abschalten", "Turn off transparency effects"),
            t!("Entlastet die Grafik auf schwacher Hardware.", "Reduces graphics load on weak hardware."),
            t!("Taskleiste und Menüs sind deckend.", "Taskbar and menus are opaque."),
            vec![cu(PERSONALIZE, "EnableTransparency", 0, Some(1))],
        ),
    ]
}

fn gaming_energy() -> Vec<Tweak> {
    vec![
        tweak(
            "gaming.game_dvr", Group::Gaming,
            t!("Hintergrundaufzeichnung abschalten", "Turn off background recording"),
            t!("Die Xbox Game Bar zeichnet Spiele nicht mehr mit und spart Leistung.", "Xbox Game Bar stops recording games and saves performance."),
            t!("Clips und „Das eben Passierte aufnehmen“ funktionieren nicht.", "Clips and \"record what happened\" stop working."),
            vec![
                cu(r"System\GameConfigStore", "GameDVR_Enabled", 0, Some(1)),
                cu(r"Software\Microsoft\Windows\CurrentVersion\GameDVR", "AppCaptureEnabled", 0, Some(1)),
            ],
        ).rec(),
        tweak(
            "gaming.pointer_precision", Group::Gaming,
            t!("Mausbeschleunigung abschalten", "Turn off enhanced pointer precision"),
            t!("Der Zeiger folgt der Maus gleichmäßig, gut zum Zielen.", "The pointer follows the mouse linearly, good for aiming."),
            t!("Der Zeiger fühlt sich anders an.", "The pointer feels different."),
            vec![
                cu_sz(r"Control Panel\Mouse", "MouseSpeed", "0", "1"),
                cu_sz(r"Control Panel\Mouse", "MouseThreshold1", "0", "6"),
                cu_sz(r"Control Panel\Mouse", "MouseThreshold2", "0", "10"),
            ],
        ).needs(Needs::SignOut),
        tweak(
            "gaming.sticky_keys", Group::Gaming,
            t!("Einrast- und Tastaturhilfe-Abfragen abschalten", "Turn off sticky keys prompts"),
            t!("Fünfmal Umschalt oder langes Halten einer Taste öffnet kein Fenster mehr mitten im Spiel.", "Pressing Shift five times or holding a key no longer opens a dialog in the middle of a game."),
            t!("Die Tastenkürzel dieser Hilfen wirken nicht mehr. Wer eine davon gerade nutzt, dem wird sie ausgeschaltet. In den Einstellungen bleiben sie verfügbar.", "The shortcuts for these aids no longer work. If you use one of them now, it gets turned off. They remain available in Settings."),
            vec![
                cu_sz(r"Control Panel\Accessibility\StickyKeys", "Flags", "506", "510"),
                cu_sz(r"Control Panel\Accessibility\Keyboard Response", "Flags", "122", "126"),
                cu_sz(r"Control Panel\Accessibility\ToggleKeys", "Flags", "58", "62"),
            ],
        ).needs(Needs::SignOut),
        tweak(
            "energy.hibernation", Group::Energy,
            t!("Ruhezustand abschalten", "Turn off hibernation"),
            t!("Löscht die Datei hiberfil.sys und gibt mehrere Gigabyte frei.", "Removes hiberfil.sys and frees several gigabytes."),
            t!("Kein Ruhezustand und kein Schnellstart mehr; bei leerem Akku gehen offene Arbeiten verloren.", "No hibernate and no fast startup; open work is lost when the battery runs out."),
            vec![Op::HibernateOff],
        ).risk(Risk::Medium).requires(Requires::Hibernation),
        tweak(
            "energy.fast_startup", Group::Energy,
            t!("Schnellstart abschalten", "Turn off fast startup"),
            t!("Herunterfahren beendet Windows vollständig; hilft bei Treiber-, Update- und Dualboot-Problemen.", "Shut down really shuts down; helps with driver, update and dual boot problems."),
            t!("Der Start dauert etwas länger.", "Booting takes a little longer."),
            vec![lm(r"SYSTEM\CurrentControlSet\Control\Session Manager\Power", "HiberbootEnabled", 0, Some(1))],
        ).requires(Requires::Hibernation),
    ]
}

fn ai_storage_comfort() -> Vec<Tweak> {
    vec![
        tweak(
            "ai.copilot", Group::AiEdge,
            t!("Windows Copilot abschalten", "Turn off Windows Copilot"),
            t!("Deaktiviert den in Windows eingebauten Copilot.", "Disables the Copilot built into Windows."),
            t!("Die eigenständige Copilot-App ist davon nicht betroffen.", "The separate Copilot app is not affected."),
            vec![cu(r"Software\Policies\Microsoft\Windows\WindowsCopilot", "TurnOffWindowsCopilot", 1, None)],
        ).min(22621).max(26099).needs(Needs::SignOut),
        tweak(
            "ai.recall", Group::AiEdge,
            t!("Recall-Momentaufnahmen abschalten", "Turn off Recall snapshots"),
            t!("Windows speichert keine Bildschirmfotos für Recall.", "Windows saves no screen snapshots for Recall."),
            t!("Vorhandene Momentaufnahmen werden gelöscht und lassen sich nicht wiederherstellen.", "Existing snapshots are deleted and cannot be restored."),
            vec![lm(r"SOFTWARE\Policies\Microsoft\Windows\WindowsAI", "DisableAIDataAnalysis", 1, None)],
        ).risk(Risk::Medium).min(26100).needs(Needs::Restart),
        tweak(
            "edge.startup_boost", Group::AiEdge,
            t!("Edge-Startbeschleunigung abschalten", "Turn off Edge startup boost"),
            t!("Edge startet keine Prozesse mehr vorab bei der Anmeldung.", "Edge no longer preloads processes at sign-in."),
            managed(),
            vec![lm(EDGE, "StartupBoostEnabled", 0, None)],
        ).rec(),
        tweak(
            "edge.background_mode", Group::AiEdge,
            t!("Edge im Hintergrund abschalten", "Turn off Edge background mode"),
            t!("Nach dem Schließen läuft Edge nicht weiter.", "Edge stops running after it is closed."),
            t!("Erweiterungen und Web-Apps melden sich nicht mehr, wenn Edge geschlossen ist. Als Richtlinie gesetzt.", "Extensions and web apps stay silent while Edge is closed. Set as a policy."),
            vec![lm(EDGE, "BackgroundModeEnabled", 0, None)],
        ).rec(),
        tweak(
            "storage.sense", Group::Storage,
            t!("Speicheroptimierung einschalten", "Turn on Storage Sense"),
            t!("Windows räumt temporäre Dateien automatisch auf.", "Windows cleans up temporary files automatically."),
            t!("Löscht nach den Windows-Vorgaben auch alte Dateien im Papierkorb, unwiderruflich.", "By default also deletes old files in the recycle bin, irreversibly."),
            vec![cu(r"Software\Microsoft\Windows\CurrentVersion\StorageSense\Parameters\StoragePolicy", "01", 1, Some(0))],
        ).risk(Risk::Medium),
        tweak(
            "storage.delivery_optimization", Group::Storage,
            t!("Update-Verteilung an andere PCs abschalten", "Stop sharing updates with other PCs"),
            t!("Updates werden nur direkt geladen und nicht an andere Geräte weitergegeben.", "Updates are downloaded directly and not uploaded to other devices."),
            t!("Mehrere PCs im Haus laden jeweils selbst. Als Richtlinie gesetzt.", "Several PCs at home each download on their own. Set as a policy."),
            vec![lm(r"SOFTWARE\Policies\Microsoft\Windows\DeliveryOptimization", "DODownloadMode", 0, None)],
        ).rec(),
        tweak(
            "comfort.dark_mode", Group::Comfort,
            t!("Dunkles Design", "Dark mode"),
            t!("Windows und Apps in dunklen Farben.", "Windows and apps in dark colours."),
            none(),
            vec![
                cu(PERSONALIZE, "AppsUseLightTheme", 0, Some(1)),
                cu(PERSONALIZE, "SystemUsesLightTheme", 0, Some(1)),
            ],
        ).needs(Needs::SignOut),
        tweak(
            "comfort.clipboard_history", Group::Comfort,
            t!("Zwischenablageverlauf einschalten", "Turn on clipboard history"),
            t!("Windows+V zeigt früher kopierte Inhalte.", "Windows+V shows earlier copied items."),
            t!("Auch kopierte Kennwörter bleiben bis zum Neustart im Verlauf.", "Copied passwords also stay in the history until restart."),
            vec![cu(r"Software\Microsoft\Clipboard", "EnableClipboardHistory", 1, Some(0))],
        ),
        tweak(
            "comfort.long_paths", Group::Comfort,
            t!("Lange Pfade erlauben", "Allow long paths"),
            t!("Programme, die es unterstützen, können Pfade über 260 Zeichen verwenden.", "Programs that support it can use paths beyond 260 characters."),
            t!("Ältere Programme kommen mit solchen Pfaden weiterhin nicht zurecht.", "Older programs still cannot handle such paths."),
            vec![lm(r"SYSTEM\CurrentControlSet\Control\FileSystem", "LongPathsEnabled", 1, Some(0))],
        ).needs(Needs::Restart),
        tweak(
            "comfort.clock_seconds", Group::Comfort,
            t!("Sekunden in der Uhr anzeigen", "Show seconds in the clock"),
            t!("Die Taskleistenuhr zeigt Sekunden.", "The taskbar clock shows seconds."),
            t!("Geringfügig höherer Stromverbrauch.", "Slightly higher power draw."),
            vec![cu(ADVANCED, "ShowSecondsInSystemClock", 1, Some(0))],
        ).needs(Needs::Explorer),
        tweak(
            "comfort.verbose_logon", Group::Comfort,
            t!("Ausführliche Meldungen beim An- und Abmelden", "Verbose sign-in messages"),
            t!("Zeigt, womit Windows beim Starten und Herunterfahren beschäftigt ist.", "Shows what Windows is doing while starting and shutting down."),
            none(),
            vec![lm(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System", "verbosestatus", 1, None)],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn ids_are_unique_and_texts_complete() {
        let mut ids = HashSet::new();
        for t in catalog() {
            assert!(ids.insert(t.id), "duplicate id {}", t.id);
            assert!(omni_core::util::valid_item_id(t.id));
            assert!(!t.ops.is_empty());
            for text in [&t.title, &t.explain, &t.side_effects] {
                assert!(!text.de.is_empty() && !text.en.is_empty(), "{}", t.id);
            }
        }
    }

    #[test]
    fn no_location_has_two_owners() {
        let mut seen = HashSet::new();
        for t in catalog() {
            for op in &t.ops {
                let loc = match op {
                    Op::Reg(r) => format!("{:?}|{}|{}", r.hive, r.key, r.name),
                    Op::Service { name, .. } => format!("svc|{name}"),
                    Op::TaskOff { folder, name } => format!("task|{folder}|{name}"),
                    Op::HibernateOff => "hibernate".into(),
                    Op::HighPerformancePlan => "plan".into(),
                };
                assert!(seen.insert(loc.to_lowercase()), "{} shares {loc}", t.id);
            }
        }
    }

    #[test]
    fn nothing_weakens_protection_or_updates() {
        let banned = [
            "defender", "smartscreen", "firewall", "enablelua", "consentprompt", "windowsupdate",
            "wuauserv", "usosvc", "windefend", "mpssvc", "securityhealth", "wscsvc", "updateorchestrator",
        ];
        for t in catalog() {
            for op in &t.ops {
                let loc = format!("{op:?}").to_lowercase();
                for b in banned {
                    assert!(!loc.contains(b), "{} touches {b}", t.id);
                }
            }
        }
    }
}
