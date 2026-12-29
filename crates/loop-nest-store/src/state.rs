//! `state.json`: machine-local state.

use std::{collections::BTreeMap, fs, path::PathBuf, time::UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::fileio;

/// A file's identity as last scanned, used to skip re-hashing unchanged files.
/// Keyed by absolute path in [`State`]. Only a cache hint: if it disagrees with
/// reality, the file is simply fingerprinted again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FingerprintRecord {
    pub size: u64,
    /// Modification time, nanoseconds since the Unix epoch.
    pub modified_nanos: u64,
    pub fingerprint: String,
}

/// A track's measured loudness, cached by fingerprint in [`State`] so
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

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// The registered library, as track file paths.
    #[serde(default)]
    pub library: Vec<PathBuf>,
    /// Read only to migrate libraries stored by older builds, which
    /// remembered just the last opened folder. Never written back.
    #[serde(default, skip_serializing)]
    pub last_folder: Option<PathBuf>,
    /// Read only to migrate caches stored by older builds, which
    /// kept them in state.json. Never written back; the caches
    /// live in cache.json now.
    #[serde(default, skip_serializing)]
    pub fingerprints: BTreeMap<String, FingerprintRecord>,
    #[serde(default, skip_serializing)]
    pub loudness: BTreeMap<String, LoudnessRecord>,
    #[serde(default)]
    pub window: Option<WindowGeometry>,
}

pub struct StateStore {
    path: PathBuf,
    pub state: State,
}

impl StateStore {
    #[must_use]
    pub fn load(path: PathBuf) -> Self {
        let state = fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .map_or_else(State::default, |value| salvage(&value));
        Self { path, state }
    }

    pub fn save(&self) {
        fileio::save_json(&self.path, &self.state);
    }
}

/// Read the fields out of the parsed JSON one by one, so a
/// field of the wrong type costs only itself: a broken window
/// geometry must not take the library with it. Library entries
/// that are not strings are dropped individually.
fn salvage(value: &serde_json::Value) -> State {
    fn field<T: serde::de::DeserializeOwned + Default>(value: &serde_json::Value, name: &str) -> T {
        value
            .get(name)
            .and_then(|field| serde_json::from_value(field.clone()).ok())
            .unwrap_or_default()
    }
    let library = value
        .get("library")
        .and_then(serde_json::Value::as_array)
        .map_or_default(|entries| {
            entries
                .iter()
                .filter_map(|entry| entry.as_str().map(PathBuf::from))
                .collect()
        });
    State {
        library,
        last_folder: field(value, "last_folder"),
        fingerprints: field(value, "fingerprints"),
        loudness: field(value, "loudness"),
        window: field(value, "window"),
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
    fn corrupt_file_means_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        fs::write(&path, "garbage").unwrap();
        let store = StateStore::load(path);
        assert_eq!(store.state, State::default());
    }

    #[test]
    fn round_trip_preserves_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let mut store = StateStore::load(path.clone());
        store.state.library = vec![PathBuf::from("/music/a.ogg"), PathBuf::from("/music/b.ogg")];
        store.save();

        let loaded = StateStore::load(path);
        assert_eq!(
            loaded.state.library,
            vec![PathBuf::from("/music/a.ogg"), PathBuf::from("/music/b.ogg")]
        );
    }

    #[test]
    fn window_geometry_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let geometry = WindowGeometry {
            x: -12.0,
            y: 40.0,
            width: 320.0,
            height: 480.0,
        };
        let mut store = StateStore::load(path.clone());
        store.state.window = Some(geometry);
        store.save();

        let loaded = StateStore::load(path);
        assert_eq!(loaded.state.window, Some(geometry));
    }

    #[test]
    fn legacy_last_folder_is_read_but_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        fs::write(&path, r#"{ "last_folder": "/music" }"#).unwrap();
        let store = StateStore::load(path.clone());
        assert_eq!(store.state.last_folder, Some(PathBuf::from("/music")));
        assert_eq!(store.state.library.len(), 0);

        store.save();
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("last_folder"),
            "the legacy key is dropped on save"
        );
    }

    #[test]
    fn a_broken_field_costs_only_itself() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        fs::write(
            &path,
            r#"{ "library": ["/music/a.ogg", 42, "/music/b.ogg"],
                 "window": { "x": "left" } }"#,
        )
        .unwrap();
        let store = StateStore::load(path);
        assert_eq!(
            store.state.library,
            vec![PathBuf::from("/music/a.ogg"), PathBuf::from("/music/b.ogg")]
        );
        assert_eq!(store.state.window, None);
    }
}
