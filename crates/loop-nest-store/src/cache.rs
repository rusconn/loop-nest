//! Regenerable caches, one file per kind, kept apart from state
//! so deleting them only costs recomputation.

use std::{collections::BTreeMap, path::PathBuf};

use serde::{Serialize, de::DeserializeOwned};

use crate::fileio;

/// A map-shaped cache file: fingerprints keyed by path, or
/// loudness records keyed by fingerprint.
pub struct CacheStore<T> {
    path: PathBuf,
    pub entries: BTreeMap<String, T>,
}

impl<T: Serialize + DeserializeOwned> CacheStore<T> {
    #[must_use]
    pub fn load(path: PathBuf) -> Self {
        let entries = fileio::load_json(&path);
        Self { path, entries }
    }

    pub fn save(&self) {
        fileio::save_json(&self.path, &self.entries);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::state::LoudnessRecord;

    #[test]
    fn corrupt_file_means_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("loudness.json");
        fs::write(&path, "garbage").unwrap();
        let store = CacheStore::<LoudnessRecord>::load(path);
        assert!(store.entries.is_empty());
    }

    #[test]
    fn round_trip_preserves_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("loudness.json");
        let mut store = CacheStore::<LoudnessRecord>::load(path.clone());
        store.entries.insert(
            "0123456789abcdef".to_owned(),
            LoudnessRecord {
                lufs: -18.0,
                peak_dbfs: -1.0,
            },
        );
        store.save();

        let loaded = CacheStore::<LoudnessRecord>::load(path);
        assert_eq!(loaded.entries, store.entries);
    }
}
