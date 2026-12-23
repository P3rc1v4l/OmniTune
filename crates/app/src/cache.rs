//! The last scan of every area, so the window shows something the moment it opens. Cached rows
//! are only shown, never acted on: the UI locks an area until its fresh scan has arrived.
use std::collections::HashMap;
use std::path::PathBuf;

use omni_core::{Module, ScanResult, product};
use omni_sys::{paths, store};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Cached {
    /// Unix seconds of the scan.
    pub at: u64,
    pub result: ScanResult,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct File {
    /// Scans of another version may mean something else.
    version: String,
    areas: HashMap<Module, Cached>,
}

pub struct Cache {
    path: Option<PathBuf>,
    file: File,
}

impl Cache {
    pub fn load() -> Self {
        Self::at(paths::user_data().join("cache.json"))
    }

    fn at(path: PathBuf) -> Self {
        let mut file: File = store::read_json(&path);
        if file.version != product::VERSION {
            file = File { version: product::VERSION.into(), areas: HashMap::new() };
        }
        Self { path: Some(path), file }
    }

    /// Keeps nothing and writes nothing (tests).
    pub fn none() -> Self {
        Self { path: None, file: File::default() }
    }

    pub fn areas(&self) -> impl Iterator<Item = (Module, &Cached)> {
        self.file.areas.iter().map(|(m, c)| (*m, c))
    }

    pub fn put(&mut self, module: Module, result: &ScanResult) {
        let Some(path) = &self.path else { return };
        self.file.areas.insert(module, Cached { at: now(), result: result.clone() });
        // Only a convenience: a scan that cannot be kept is simply scanned again next time.
        let _ = store::write_json(path, &self.file);
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use omni_core::Item;

    #[test]
    fn keeps_scans_only_for_the_same_version() {
        let dir = std::env::temp_dir().join(format!("omni-cache-{}", std::process::id()));
        let path = dir.join("cache.json");
        let result = ScanResult { items: vec![Item { id: "a".into(), ..Item::default() }], notes: Vec::new() };
        Cache::at(path.clone()).put(Module::Updates, &result);
        let read = Cache::at(path.clone());
        let (module, cached) = read.areas().next().expect("kept");
        assert_eq!((module, cached.result.items[0].id.as_str()), (Module::Updates, "a"));
        std::fs::write(&path, r#"{"version":"0.0.0","areas":{}}"#).unwrap();
        assert!(Cache::at(path.clone()).areas().next().is_none());
        std::fs::write(&path, "not json").unwrap();
        assert!(Cache::at(path).areas().next().is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
}
