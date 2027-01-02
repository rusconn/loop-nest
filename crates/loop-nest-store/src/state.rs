//! Machine-local state, one file per kind: `library.json` for
//! the registered library, `window.json` for the window
//! geometry.

use std::{fs, path::PathBuf, time::UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::fileio;

/// A file's identity as last scanned, used to skip re-hashing unchanged files.
/// Keyed by absolute path in the fingerprint cache. Only a cache hint: if it
/// disagrees with reality, the file is simply fingerprinted again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FingerprintRecord {
    pub size: u64,
    /// Modification time, nanoseconds since the Unix epoch.
    pub modified_nanos: u64,
    pub fingerprint: String,
}

/// A track's measured loudness, cached by fingerprint so
/// normalization does not re-measure on every play.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LoudnessRecord {
    /// Integrated loudness in LUFS (the loop region's when the track
    /// has one, else the whole track's).
    pub lufs: f64,
    /// Sample peak in dBFS.
    pub peak_dbfs: f64,
}

/// The main window's geometry on this machine, in logical screen
/// coordinates, restored on the next launch.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowGeometry {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// The registered library, as track file paths.
pub struct LibraryStore {
    path: PathBuf,
    pub paths: Vec<PathBuf>,
}

impl LibraryStore {
    #[must_use]
    pub fn load(path: PathBuf) -> Self {
        // Entries that are not strings are dropped individually.
        let paths = fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .and_then(|value| value.as_array().cloned())
            .map_or_default(|entries| {
                entries
                    .iter()
                    .filter_map(|entry| entry.as_str().map(PathBuf::from))
                    .collect()
            });
        Self { path, paths }
    }

    pub fn save(&self) {
        fileio::save_json(&self.path, &self.paths);
    }
}

pub struct WindowStore {
    path: PathBuf,
    pub geometry: Option<WindowGeometry>,
}

impl WindowStore {
    #[must_use]
    pub fn load(path: PathBuf) -> Self {
        let geometry = fileio::load_json(&path);
        Self { path, geometry }
    }

    pub fn save(&self) {
        fileio::save_json(&self.path, &self.geometry);
    }
}

/// A file's modification time as nanoseconds since the epoch (0 when
/// unavailable), for [`FingerprintRecord`].
#[must_use]
pub fn modified_nanos(metadata: &fs::Metadata) -> u64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |duration| {
            u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
        })
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf};

    use super::*;

    #[test]
    fn corrupt_library_means_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.json");
        fs::write(&path, "garbage").unwrap();
        let store = LibraryStore::load(path);
        assert_eq!(store.paths, [] as [std::path::PathBuf; 0]);
    }

    #[test]
    fn library_round_trips_and_drops_bad_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.json");
        fs::write(&path, r#"["/music/a.ogg", 42, "/music/b.ogg"]"#).unwrap();
        let store = LibraryStore::load(path.clone());
        assert_eq!(
            store.paths,
            vec![PathBuf::from("/music/a.ogg"), PathBuf::from("/music/b.ogg")]
        );

        store.save();
        let loaded = LibraryStore::load(path);
        assert_eq!(loaded.paths, store.paths);
    }

    #[test]
    fn window_geometry_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("window.json");
        let geometry = WindowGeometry {
            x: -12.0,
            y: 40.0,
            width: 320.0,
            height: 480.0,
        };
        let mut store = WindowStore::load(path.clone());
        assert_eq!(store.geometry, None);
        store.geometry = Some(geometry);
        store.save();

        let loaded = WindowStore::load(path);
        assert_eq!(loaded.geometry, Some(geometry));
    }

    #[test]
    fn corrupt_window_means_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("window.json");
        fs::write(&path, r#"{ "x": "left" }"#).unwrap();
        let store = WindowStore::load(path);
        assert_eq!(store.geometry, None);
    }
}
