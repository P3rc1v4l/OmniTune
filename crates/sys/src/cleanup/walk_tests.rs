use std::fs;
use std::os::windows::fs::OpenOptionsExt;

use super::*;
use crate::cleanup::testutil::{TempDir, junction};

fn run(root: &TempDir, rel: &str, rules: Rules, delete: bool) -> Result<Stats, Error> {
    walk(&root.base(), rel, rules, delete, &Cancel::default(), None, &mut |_| {})
}

fn file(path: &Path, len: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![b'x'; len]).unwrap();
}

#[test]
fn deletes_contents_but_not_root() {
    let t = TempDir::new("basic");
    let root = t.path().join("root");
    file(&root.join("a.tmp"), 1000);
    file(&root.join("sub/deep/b.tmp"), 500);
    let dry = run(&t, "root", Rules::default(), false).unwrap();
    assert_eq!((dry.files, dry.bytes), (2, 1500));
    assert!(root.join("a.tmp").exists());
    let done = run(&t, "root", Rules::default(), true).unwrap();
    assert_eq!((done.files, done.bytes, done.skipped), (2, 1500, 0));
    assert!(root.exists());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
}

#[test]
fn junction_inside_root_survives_with_target() {
    let t = TempDir::new("inner");
    file(&t.path().join("victim/keep.txt"), 10);
    file(&t.path().join("root/sub/a.tmp"), 1);
    junction(&t.path().join("root/link"), &t.path().join("victim"));
    junction(&t.path().join("root/sub/link"), &t.path().join("victim"));
    let done = run(&t, "root", Rules::default(), true).unwrap();
    assert_eq!(done.files, 1);
    assert!(t.path().join("victim/keep.txt").exists());
    assert!(t.path().join("root/link/keep.txt").exists());
}

#[test]
fn remove_links_deletes_the_link_only() {
    let t = TempDir::new("links");
    file(&t.path().join("victim/keep.txt"), 10);
    fs::create_dir_all(t.path().join("root/sub")).unwrap();
    junction(&t.path().join("root/sub/link"), &t.path().join("victim"));
    let rules = Rules { remove_links: true, ..Rules::default() };
    run(&t, "root", rules, true).unwrap();
    assert!(!t.path().join("root/sub").exists());
    assert!(t.path().join("victim/keep.txt").exists());
}

#[test]
fn junction_as_root_or_ancestor_is_refused() {
    let t = TempDir::new("rootlink");
    file(&t.path().join("victim/inner/keep.txt"), 10);
    junction(&t.path().join("root"), &t.path().join("victim"));
    assert_eq!(run(&t, "root", Rules::default(), true), Err(Error::Unsafe));
    assert_eq!(run(&t, "root/inner", Rules::default(), true), Err(Error::Unsafe));
    let base = Base { path: t.path().join("root"), user_writable: false };
    let r = walk(&base, "inner", Rules::default(), true, &Cancel::default(), None, &mut |_| {});
    assert_eq!(r, Err(Error::Unsafe));
    assert!(t.path().join("victim/inner/keep.txt").exists());
}

#[test]
fn bad_bases_and_relative_parts_are_refused() {
    let t = TempDir::new("bad");
    for path in [PathBuf::new(), PathBuf::from("Temp"), PathBuf::from(r"\Temp")] {
        let base = Base { path, user_writable: false };
        let r = walk(&base, "", Rules::default(), false, &Cancel::default(), None, &mut |_| {});
        assert_eq!(r, Err(Error::Unsafe));
    }
    let drive = Base { path: PathBuf::from(r"C:\"), user_writable: false };
    assert_eq!(open_root(&drive, "", false).err(), Some(Error::Unsafe));
    assert_eq!(run(&t, "a/../..", Rules::default(), false), Err(Error::Unsafe));
    assert_eq!(run(&t, "nothing", Rules::default(), false), Err(Error::Missing));
    let system = Base { path: crate::paths::system32(), user_writable: true };
    assert_eq!(open_root(&system, "", false).err(), Some(Error::Unsafe));
}

#[test]
fn folder_swapped_for_junction_after_listing_is_not_entered() {
    let t = TempDir::new("swap");
    file(&t.path().join("victim/keep.txt"), 10);
    file(&t.path().join("root/sub/a.tmp"), 1);
    let sub = t.path().join("root/sub");
    let victim = t.path().join("victim");
    let swap = |name: &str| {
        if name == "sub" {
            fs::rename(&sub, sub.with_file_name("moved")).unwrap();
            junction(&sub, &victim);
        }
    };
    let root = open_root(&t.base(), "root", false).unwrap();
    let cancel = Cancel::default();
    let mut tick = |_: &Stats| {};
    let mut w = Walk {
        rules: Rules::default(),
        delete: true,
        cancel: &cancel,
        cutoff: 0,
        stats: Stats::default(),
        tick: &mut tick,
        keep: None,
        before_open: Some(&swap),
    };
    w.dir(&root, 0);
    assert_eq!(w.stats.files, 0);
    assert!(victim.join("keep.txt").exists());
}

#[test]
fn files_in_use_are_skipped() {
    let t = TempDir::new("locked");
    file(&t.path().join("root/locked.tmp"), 10);
    file(&t.path().join("root/shared.tmp"), 10);
    file(&t.path().join("root/free.tmp"), 10);
    let _a = fs::OpenOptions::new().read(true).share_mode(0).open(t.path().join("root/locked.tmp")).unwrap();
    // Read/write/delete sharing is still "in use".
    let _b = fs::OpenOptions::new().read(true).share_mode(7).open(t.path().join("root/shared.tmp")).unwrap();
    let done = run(&t, "root", Rules::default(), true).unwrap();
    assert_eq!((done.files, done.skipped), (1, 2));
    assert!(t.path().join("root/locked.tmp").exists());
    assert!(t.path().join("root/shared.tmp").exists());
}

#[test]
fn hard_link_frees_nothing_and_readonly_stays_on_the_other_name() {
    let t = TempDir::new("hard");
    let outside = t.path().join("outside.txt");
    file(&outside, 100);
    fs::create_dir_all(t.path().join("root")).unwrap();
    fs::hard_link(&outside, t.path().join("root/link.txt")).unwrap();
    let mut p = fs::metadata(&outside).unwrap().permissions();
    p.set_readonly(true);
    fs::set_permissions(&outside, p).unwrap();
    let done = run(&t, "root", Rules::default(), true).unwrap();
    assert_eq!((done.files, done.bytes), (1, 0));
    let mut p = fs::metadata(&outside).unwrap().permissions();
    assert!(p.readonly());
    #[allow(clippy::permissions_set_readonly_false)]
    p.set_readonly(false);
    fs::set_permissions(&outside, p).unwrap();
}

#[test]
fn long_paths() {
    let t = TempDir::new("long");
    let mut p = fs::canonicalize(t.path()).unwrap().join("root");
    for _ in 0..8 {
        p.push("abcdefghijklmnopqrstuvwxyz0123456789");
    }
    file(&p.join("a.tmp"), 1);
    let done = run(&t, "root", Rules::default(), true).unwrap();
    assert_eq!(done.files, 1);
    assert_eq!(fs::read_dir(t.path().join("root")).unwrap().count(), 0);
}

#[test]
fn age_name_and_recursion_filters() {
    let t = TempDir::new("filter");
    file(&t.path().join("root/thumbcache_1.db"), 1);
    file(&t.path().join("root/other.db"), 1);
    file(&t.path().join("root/sub/thumbcache_2.db"), 1);
    let day = Rules { min_age: Duration::from_secs(86_400), ..Rules::default() };
    assert_eq!(run(&t, "root", day, true).unwrap().files, 0);
    let named = Rules {
        name: Some(|n| n.starts_with("thumbcache_")),
        recurse: false,
        ..Rules::default()
    };
    assert_eq!(run(&t, "root", named, true).unwrap().files, 1);
    assert!(t.path().join("root/other.db").exists());
    assert!(t.path().join("root/sub/thumbcache_2.db").exists());
}

#[test]
fn many_entries_and_cancel() {
    let t = TempDir::new("cancel");
    for i in 0..1500 {
        file(&t.path().join(format!("root/file-with-a_rather_long_name_{i:05}.tmp")), 1);
    }
    assert_eq!(run(&t, "root", Rules::default(), false).unwrap().files, 1500);
    let cancel = Cancel::default();
    let stop = cancel.clone();
    let done = walk(&t.base(), "root", Rules::default(), true, &cancel, None, &mut |s| {
        if s.files == 10 {
            stop.cancel();
        }
    })
    .unwrap();
    assert!(done.cancelled);
    assert_eq!(done.files, 10);
}

#[test]
fn guarded_entries_and_folders_in_use_stay_complete() {
    let t = TempDir::new("guard");
    for f in ["pending/deep/setup.tmp", "pending/other.tmp", "busy/a.tmp", "busy/sub/open.tmp", "free/a.tmp", "single.tmp"] {
        file(&t.path().join("root").join(f), 10);
    }
    // A program running out of the temporary folder.
    let exe = t.path().join("root/running/tool.exe");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::copy(crate::paths::tool("ping.exe"), &exe).unwrap();
    let mut child = std::process::Command::new(&exe)
        .args(["-n", "60", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let _open = fs::OpenOptions::new().read(true).share_mode(7).open(t.path().join("root/busy/sub/open.tmp")).unwrap();
    let root = fs::canonicalize(t.path().join("root")).unwrap();
    let root = root.to_string_lossy().trim_start_matches(r"\\?\").to_lowercase();
    let keep = Keep {
        paths: vec![format!(r"{root}\pending\deep\setup.tmp"), format!(r"{root}\single.tmp")],
        unknown: false,
    };
    let all = Keep { unknown: true, ..Keep::default() };
    let go = |keep: &Keep, delete| {
        walk(&t.base(), "root", Rules::default(), delete, &Cancel::default(), Some(keep), &mut |_| {}).unwrap()
    };
    assert_eq!((go(&all, true).files, go(&all, true).kept), (0, 5));
    let measured = go(&keep, false);
    let done = go(&keep, true);
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(measured.kept, 2);
    assert_eq!((done.files, done.kept, done.skipped), (1, 4, 0));
    for f in ["pending/deep/setup.tmp", "pending/other.tmp", "busy/a.tmp", "running/tool.exe", "single.tmp"] {
        assert!(t.path().join("root").join(f).exists(), "{f}");
    }
    assert!(!t.path().join("root/free").exists());
}
