use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use omni_core::Event;

use super::catalog::categories;
use super::testutil::{TempDir, junction};
use super::*;

fn no_processes() -> Option<HashSet<String>> {
    Some(HashSet::new())
}

fn chrome_running() -> Option<HashSet<String>> {
    Some(HashSet::from(["chrome.exe".to_string()]))
}

fn env(t: &TempDir) -> Env {
    let at = |n: &str| t.path().join(n);
    Env {
        roots: Roots {
            local: at("local"),
            roaming: at("roaming"),
            local_low: at("low"),
            program_data: at("data"),
            windows: at("drive").join("Windows"),
        },
        processes: no_processes,
        needed: Keep::default,
        foreign: false,
        live: false,
    }
}

fn file(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, [0u8; 100]).unwrap();
}

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

const PROFILE: &str = r"local\Google\Chrome\User Data\Default";

#[test]
fn catalog_ids_are_unique_and_bilingual() {
    let t = TempDir::new("catalog");
    let all = categories(&env(&t).roots);
    let unique: HashSet<_> = all.iter().map(|c| c.id).collect();
    assert_eq!(unique.len(), all.len());
    for c in &all {
        assert!(omni_core::util::valid_item_id(c.id));
        assert!(!c.title.de.is_empty() && !c.title.en.is_empty() && !c.subtitle.de.is_empty());
        for p in &c.places {
            assert!(!p.rel.is_empty() && !p.rel.to_lowercase().contains("prefetch"));
        }
    }
    for off in ["recycle-bin", "dev-npm", "dev-pip", "dev-nuget", "windows-old", "component-store"] {
        assert!(!all.iter().find(|c| c.id == off).unwrap().preselect, "{off}");
    }
}

#[test]
fn browser_scan_and_clean_keep_private_data() {
    let t = TempDir::new("browser");
    let e = env(&t);
    let profile = t.path().join(PROFILE);
    file(&profile.join(r"Cache\Cache_Data\f_1"));
    file(&profile.join(r"Code Cache\js\a"));
    for keep in ["Cookies", "Login Data", "History", r"Network\Cookies", r"Service Worker\CacheStorage\x"] {
        file(&profile.join(keep));
    }
    let scan = scan_in(&e, &Ctx::silent());
    let item = scan.items.iter().find(|i| i.id == "browser-chrome").unwrap();
    assert_eq!(item.size, Some(200));
    assert!(item.preselect);
    assert!(!scan.items.iter().any(|i| i.id == "browser-edge"));

    let dry = Ctx::new(|_| {}, Cancel::default(), true);
    let r = clean_in(&e, &dry, &ids(&["browser-chrome"]));
    assert_eq!(r.outcomes[0].status, Status::Planned);
    assert!(profile.join(r"Cache\Cache_Data\f_1").exists());

    let r = clean_in(&e, &Ctx::silent(), &ids(&["browser-chrome"]));
    assert_eq!(r.outcomes[0].status, Status::Done);
    assert_eq!(r.bytes_freed(), 200);
    assert!(!profile.join(r"Cache\Cache_Data\f_1").exists());
    assert!(profile.join("Cookies").exists() && profile.join("Login Data").exists());
    assert!(profile.join("History").exists() && profile.join(r"Network\Cookies").exists());
    assert!(profile.join(r"Service Worker\CacheStorage\x").exists());
}

#[test]
fn running_browser_is_skipped() {
    let t = TempDir::new("running");
    let mut e = env(&t);
    e.processes = chrome_running;
    let cached = t.path().join(PROFILE).join(r"Cache\f_1");
    file(&cached);
    let scan = scan_in(&e, &Ctx::silent());
    let item = scan.items.iter().find(|i| i.id == "browser-chrome").unwrap();
    assert!(!item.preselect && item.tag.is_some());
    let r = clean_in(&e, &Ctx::silent(), &ids(&["browser-chrome"]));
    assert_eq!(r.outcomes[0].status, Status::Skipped);
    assert!(cached.exists());
}

#[test]
fn junctioned_profile_and_cache_are_left_alone() {
    let t = TempDir::new("junction");
    let e = env(&t);
    let victim = t.path().join("victim");
    file(&victim.join(r"Cache\keep"));
    let user_data = t.path().join(r"local\Google\Chrome\User Data");
    fs::create_dir_all(user_data.join("Default")).unwrap();
    junction(&user_data.join("Profile 1"), &victim);
    junction(&user_data.join(r"Default\Cache"), &victim);
    let r = clean_in(&e, &Ctx::silent(), &ids(&["browser-chrome"]));
    assert_eq!(r.outcomes[0].status, Status::Skipped);
    assert!(victim.join(r"Cache\keep").exists());
}

#[test]
fn windows_old_and_update_cache_in_temp() {
    let t = TempDir::new("old");
    let e = env(&t);
    let drive = t.path().join("drive");
    file(&drive.join(r"Windows.old\Users\a\f"));
    file(&drive.join(r"Windows\SoftwareDistribution\Download\p.cab"));
    file(&t.path().join("victim/keep"));
    junction(&drive.join(r"Windows.old\Users\link"), &t.path().join("victim"));
    let r = clean_in(&e, &Ctx::silent(), &ids(&["windows-old", "windows-update"]));
    assert!(r.outcomes.iter().all(|o| o.status == Status::Done), "{:?}", r.outcomes);
    assert_eq!(r.bytes_freed(), 200);
    assert!(drive.join("Windows.old").exists() && !drive.join(r"Windows.old\Users").exists());
    assert!(t.path().join("victim/keep").exists());
}

#[test]
fn progress_rises_and_never_goes_back() {
    let t = TempDir::new("progress");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let ctx = Ctx::new(
        move |e| {
            if let Event::Progress { fraction: Some(f), .. } = e {
                sink.lock().unwrap().push(f);
            }
        },
        Cancel::default(),
        false,
    );
    let profile = t.path().join(PROFILE);
    file(&profile.join(r"Cache\a"));
    file(&profile.join(r"Code Cache\b"));
    file(&t.path().join(r"local\Temp\x"));
    file(&t.path().join(r"local\npm-cache\_cacache\c"));
    clean_in(&env(&t), &ctx, &ids(&["browser-chrome", "dev-npm"]));
    let values = seen.lock().unwrap().clone();
    assert!(values.windows(2).all(|w| w[0] <= w[1]), "{values:?}");
    assert!(values.iter().any(|v| *v > 0.0 && *v < 0.5), "{values:?}");
    assert!(values.iter().any(|v| *v > 0.5 && *v <= 1.0), "{values:?}");
    assert_eq!(values.last(), Some(&1.0));
}

#[test]
fn dry_run_cancelled_while_measuring() {
    let t = TempDir::new("drycancel");
    file(&t.path().join(PROFILE).join(r"Cache\a"));
    let cancel = Cancel::default();
    let stop = cancel.clone();
    // The first progress event arrives after the cancel check and before measuring.
    let ctx = Ctx::new(move |_| stop.cancel(), cancel, true);
    let r = clean_in(&env(&t), &ctx, &ids(&["browser-chrome"]));
    assert_eq!(r.outcomes[0].status, Status::Cancelled);
}

#[test]
fn nothing_deleted_is_not_done() {
    let t = TempDir::new("nothing");
    let e = env(&t);
    let cached = t.path().join(PROFILE).join(r"Cache\f_1");
    file(&cached);
    let open = fs::File::open(&cached).unwrap();
    let r = clean_in(&e, &Ctx::silent(), &ids(&["browser-chrome", "browser-chrome"]));
    assert!(r.outcomes.iter().all(|o| o.status == Status::Skipped), "{:?}", r.outcomes);
    assert!(r.outcomes[0].message.en.contains("1 in use"));
    drop(open);

    let some = |files, denied, refused| {
        let stats = Stats { files, ..Stats::default() };
        outcome(&Measure { stats, denied, refused, ..Measure::default() }, None, false)
    };
    assert_eq!(some(0, 1, 0).status, Status::Failed);
    assert_eq!(some(0, 0, 0).status, Status::Skipped);
    let part = some(3, 2, 1);
    assert_eq!(part.status, Status::Done);
    assert!(part.message.en.contains("access to 2 folders denied") && part.message.en.contains("1 folders are links"));
}

#[test]
fn temporary_files_must_be_a_week_old() {
    let t = TempDir::new("week");
    for c in categories(&env(&t).roots).iter().filter(|c| c.id.starts_with("temp-")) {
        for p in &c.places {
            assert!(p.rules.guarded && p.rules.min_age == Duration::from_secs(7 * 86_400), "{}", c.id);
        }
    }
}

#[test]
fn another_accounts_profile_is_left_alone() {
    let t = TempDir::new("foreign");
    let mut e = env(&t);
    e.foreign = true;
    let mine = t.path().join(PROFILE).join(r"Cache\f_1");
    let user = t.path().join(r"local\Microsoft\Windows\WER\ReportQueue\a");
    let machine = t.path().join(r"data\Microsoft\Windows\WER\ReportQueue\a");
    for f in [&mine, &user, &machine] {
        file(f);
    }
    let scan = scan_in(&e, &Ctx::silent());
    assert!(!scan.items.iter().any(|i| ["browser-chrome", "recycle-bin", "temp-user"].contains(&i.id.as_str())));
    assert!(scan.items.iter().any(|i| i.id == "error-reports") && !scan.notes.is_empty());
    let r = clean_in(&e, &Ctx::silent(), &ids(&["browser-chrome", "recycle-bin", "error-reports"]));
    let states: Vec<_> = r.outcomes.iter().map(|o| o.status).collect();
    assert_eq!(states, [Status::Skipped, Status::Skipped, Status::Done]);
    assert_eq!(r.outcomes[0].message, native::foreign_text());
    assert!(mine.exists() && user.exists() && !machine.exists());
}

#[test]
fn unknown_id_and_cancel() {
    let t = TempDir::new("cancelid");
    let e = env(&t);
    let cached = t.path().join(PROFILE).join(r"Cache\f_1");
    file(&cached);
    let cancel = Cancel::default();
    cancel.cancel();
    let ctx = Ctx::new(|_| {}, cancel, false);
    let r = clean_in(&e, &ctx, &ids(&["nope", "browser-chrome"]));
    assert_eq!(r.outcomes[0].status, Status::Skipped);
    assert_eq!(r.outcomes[1].status, Status::Cancelled);
    assert!(cached.exists());
}

#[test]
fn dism_progress_lines() {
    assert_eq!(dism_percent("[==========================100.0%==========================]"), Some(100.0));
    assert_eq!(dism_percent("[===========                20,5%                          ]"), Some(20.5));
    assert_eq!(dism_percent("[==                          3.5%                           ]"), Some(3.5));
    assert_eq!(dism_percent("Der Vorgang wurde erfolgreich beendet."), None);
    assert_eq!(dism_percent("100%"), None);
    assert_eq!(dism_percent(""), None);
}

/// Read only look at the real machine.
#[test]
fn real_scan_is_read_only_and_listed() {
    let result = scan(&Ctx::silent());
    assert!(native::foreign_account() || result.items.iter().any(|i| i.id == "temp-user"));
    for i in &result.items {
        println!("{:24} {:>14?} {:?}", i.id, i.size, i.tag.as_ref().map(|t| &t.1.en));
    }
}
