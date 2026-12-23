//! Temporary folders and junctions for tests. Nothing outside the created folder is touched.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use omni_core::Cancel;

use super::walk::Base;

pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir = crate::paths::local_app_data()
            .join("Temp")
            .join(format!("omni-cln-{tag}-{}-{n}", std::process::id()));
        assert!(dir.is_absolute());
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
    pub fn base(&self) -> Base {
        Base { path: self.0.clone(), user_writable: true }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // Removes links as links, never their targets.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `cmd` reads a forward slash as an option.
fn native(p: &Path) -> String {
    p.to_string_lossy().replace('/', "\\")
}

pub fn junction(link: &Path, target: &Path) {
    let out = crate::proc::run(
        &crate::paths::tool("cmd.exe"),
        &["/c", "mklink", "/J", &native(link), &native(target)],
        Duration::from_secs(20),
        &Cancel::default(),
        |_| {},
    )
    .unwrap();
    assert!(out.ok(), "{}", out.text());
}
