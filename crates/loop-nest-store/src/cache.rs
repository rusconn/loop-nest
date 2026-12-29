//! `cache.json`: regenerable caches, kept apart from state so
//! deleting them only costs recomputation.

use std::{collections::BTreeMap, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::{
    fileio,
    state::{FingerprintRecord, LoudnessRecord},
};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cache {
    pub fingerprints: BTreeMap<String, FingerprintRecord>,
    pub loudness: BTreeMap<String, LoudnessRecord>,
}

pub struct CacheStore {
    path: PathBuf,
    pub cache: Cache,
}

impl CacheStore {
    #[must_use]
    pub fn load(path: PathBuf) -> Self {
        let cache = fileio::load_json(&path);
        Self { path, cache }
    }

    pub fn save(&self) {
        fileio::save_json(&self.path, &self.cache);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn corrupt_file_means_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cache.json");
        fs::write(&path, "garbage").unwrap();
        let store = CacheStore::load(path);
        assert_eq!(store.cache, Cache::default());
    }

    #[test]
    fn round_trip_preserves_cache() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cache.json");
        let mut store = CacheStore::load(path.clone());
        store.cache.loudness.insert(
            "0123456789abcdef".to_owned(),
            LoudnessRecord {
                lufs: -18.0,
                peak_dbfs: -1.0,
            },
        );
        store.save();

        let loaded = CacheStore::load(path);
        assert_eq!(loaded.cache, store.cache);
    }
}
