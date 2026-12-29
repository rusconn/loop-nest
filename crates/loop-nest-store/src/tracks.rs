//! `tracks.json`: the per-track volume and pitch.

use std::{collections::BTreeMap, fs, io, path::PathBuf};

use serde::{Deserialize, Serialize};

use loop_nest_core::{Pitch, TrackSettings, Volume};

use crate::{Notice, fileio};

const CURRENT_VERSION: u32 = 2;

/// The save-side view of the file: borrows the entries, so
/// saving allocates no string copies.
#[derive(Serialize)]
struct TracksFileRef<'a> {
    version: u32,
    tracks: BTreeMap<&'a str, EntryDtoRef<'a>>,
}

#[derive(Serialize)]
struct EntryDtoRef<'a> {
    volume: u64,
    pitch: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<&'a str>,
}

#[derive(Deserialize)]
struct EntryDto {
    #[serde(default = "hundred")]
    volume: u64,
    // Version 1 files call the pitch "tempo"; which key applies is
    // decided by the file version, the other is ignored.
    #[serde(default)]
    tempo: Option<u64>,
    #[serde(default)]
    pitch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
}

fn hundred() -> u64 {
    100
}

/// One track's stored settings, plus display hints: the file name and title as
/// last seen, for human readers of the JSON. Never used as identity.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackEntry {
    pub settings: TrackSettings,
    pub name: Option<String>,
    pub title: Option<String>,
}

pub struct TracksStore {
    path: PathBuf,
    entries: BTreeMap<String, TrackEntry>,
    read_only: bool,
}

impl TracksStore {
    #[must_use]
    pub fn load(path: PathBuf) -> (Self, Option<Notice>) {
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return (Self::empty(path), None);
            }
            Err(_) => {
                return (
                    Self::empty(path.clone()),
                    Some(Notice::TracksUnreadable { path }),
                );
            }
        };
        Self::parse(path, &text)
    }

    fn empty(path: PathBuf) -> Self {
        Self {
            path,
            entries: BTreeMap::new(),
            read_only: false,
        }
    }

    fn parse(path: PathBuf, text: &str) -> (Self, Option<Notice>) {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
            return Self::quarantine(path);
        };
        let file_version = match value.get("version").and_then(serde_json::Value::as_u64) {
            Some(version) if version == 1 || version == u64::from(CURRENT_VERSION) => version,
            Some(version) if version > u64::from(CURRENT_VERSION) => {
                let found = u32::try_from(version).unwrap_or(u32::MAX);
                return (
                    Self {
                        path: path.clone(),
                        entries: BTreeMap::new(),
                        read_only: true,
                    },
                    Some(Notice::TracksUnsupportedVersion { path, found }),
                );
            }
            _ => return Self::quarantine(path),
        };
        // A version this build knows but no tracks object is
        // not a file this build wrote: quarantine it rather
        // than treating it as empty and overwriting it.
        let Some(object) = value.get("tracks").and_then(serde_json::Value::as_object) else {
            return Self::quarantine(path);
        };
        let mut entries = BTreeMap::new();
        {
            for (key, entry_value) in object {
                if !is_fingerprint(key) {
                    continue;
                }
                let Ok(dto) = serde_json::from_value::<EntryDto>(entry_value.clone()) else {
                    continue;
                };
                let pitch = if file_version == 1 {
                    dto.tempo
                } else {
                    dto.pitch
                };
                entries.insert(
                    key.clone(),
                    TrackEntry {
                        settings: TrackSettings {
                            volume: Volume::new(dto.volume),
                            pitch: Pitch::new(pitch.unwrap_or(100)),
                        },
                        name: dto.name,
                        title: dto.title,
                    },
                );
            }
        }
        (
            Self {
                path,
                entries,
                read_only: false,
            },
            None,
        )
    }

    fn quarantine(path: PathBuf) -> (Self, Option<Notice>) {
        let bak = fileio::bak_path(&path);
        let notice = if fs::rename(&path, &bak).is_ok() {
            Notice::TracksQuarantined {
                from: path.clone(),
                to: bak,
            }
        } else {
            Notice::TracksInvalid { path: path.clone() }
        };
        (Self::empty(path), Some(notice))
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<TrackSettings> {
        self.entries.get(id).map(|entry| entry.settings)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn set(&mut self, id: String, entry: TrackEntry) {
        self.entries.insert(id, entry);
    }

    #[must_use]
    pub fn save(&self) -> Option<Notice> {
        if self.read_only {
            return None;
        }
        let file = TracksFileRef {
            version: CURRENT_VERSION,
            tracks: self
                .entries
                .iter()
                .map(|(key, entry)| {
                    (
                        key.as_str(),
                        EntryDtoRef {
                            volume: u64::from(entry.settings.volume.get()),
                            pitch: u64::from(entry.settings.pitch.get()),
                            name: entry.name.as_deref(),
                            title: entry.title.as_deref(),
                        },
                    )
                })
                .collect(),
        };
        let Ok(text) = serde_json::to_string_pretty(&file) else {
            return Some(Notice::TracksSaveFailed {
                path: self.path.clone(),
            });
        };
        fileio::write_atomic(&self.path, text.as_bytes())
            .err()
            .map(|_| Notice::TracksSaveFailed {
                path: self.path.clone(),
            })
    }
}

/// Fingerprints are 16 lowercase hex characters.
fn is_fingerprint(key: &str) -> bool {
    key.len() == 16
        && key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use loop_nest_core::{TrackSettings, Volume};

    use super::*;
    use crate::Notice;

    const KEY: &str = "0123456789abcdef";

    fn entry(volume: u64) -> TrackEntry {
        TrackEntry {
            settings: TrackSettings {
                volume: Volume::new(volume),
                ..TrackSettings::default()
            },
            name: Some("song.ogg".into()),
            title: None,
        }
    }

    #[test]
    fn missing_file_starts_empty() {
        let dir = tempfile::tempdir().unwrap();
        let (store, notice) = TracksStore::load(dir.path().join("tracks.json"));
        assert_eq!(notice, None);
        assert!(store.is_empty());
        assert!(!store.read_only);
    }

    #[test]
    fn round_trip_preserves_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tracks.json");
        let (mut store, _) = TracksStore::load(path.clone());
        store.set(KEY.into(), entry(60));
        assert_eq!(store.save(), None);

        let (loaded, notice) = TracksStore::load(path);
        assert_eq!(notice, None);
        assert_eq!(loaded.len(), 1);
        let settings = loaded.get(KEY).expect("entry survives the round trip");
        assert_eq!(settings.volume.get(), 60);
        assert_eq!(settings.pitch.get(), 100);
    }

    #[test]
    fn corrupt_file_is_quarantined() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tracks.json");
        fs::write(&path, "{ not json").unwrap();
        let (store, notice) = TracksStore::load(path.clone());
        assert!(store.is_empty());
        assert!(matches!(notice, Some(Notice::TracksQuarantined { .. })));
        let bak = dir.path().join("tracks.json.bak");
        assert_eq!(fs::read_to_string(bak).unwrap(), "{ not json");
        assert!(!path.exists(), "the corrupt file was moved aside");
    }

    #[test]
    fn tracks_of_the_wrong_shape_is_quarantined() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tracks.json");
        fs::write(&path, r#"{"version": 2, "tracks": []}"#).unwrap();
        let (store, notice) = TracksStore::load(path.clone());
        assert!(store.is_empty());
        assert!(matches!(notice, Some(Notice::TracksQuarantined { .. })));
        assert!(!path.exists(), "the malformed file was moved aside");
    }

    #[test]
    fn newer_version_is_never_touched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tracks.json");
        let original = r#"{"version": 99, "tracks": {}}"#;
        fs::write(&path, original).unwrap();
        let (mut store, notice) = TracksStore::load(path.clone());
        assert!(store.read_only);
        assert_eq!(
            notice,
            Some(Notice::TracksUnsupportedVersion {
                path: path.clone(),
                found: 99,
            })
        );
        store.set(KEY.into(), entry(50));
        assert_eq!(store.save(), None, "saving is refused");
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn bad_entries_drop_individually() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tracks.json");
        fs::write(
            &path,
            r#"{"version": 1, "tracks": {
                "0123456789abcdef": {"volume": 60, "tempo": 120},
                "not-a-fingerprint": {"volume": 90, "tempo": 100},
                "fedcba9876543210": {"volume": "loud", "tempo": 100},
                "aaaaaaaaaaaaaaaa": {"volume": 750, "tempo": 100}
            }}"#,
        )
        .unwrap();
        let (store, notice) = TracksStore::load(path);
        assert_eq!(notice, None);
        assert_eq!(store.len(), 2, "only the well-formed entries load");
        assert_eq!(store.get("0123456789abcdef").unwrap().volume.get(), 60);
        assert_eq!(
            store.get("0123456789abcdef").unwrap().pitch.get(),
            120,
            "a version 1 entry's tempo loads as its pitch"
        );
        assert_eq!(
            store.get("aaaaaaaaaaaaaaaa").unwrap().volume.get(),
            150,
            "out-of-range values are clamped, not dropped"
        );
    }

    #[test]
    fn version_1_migrates_on_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tracks.json");
        fs::write(
            &path,
            r#"{"version": 1, "tracks": {
                "0123456789abcdef": {"volume": 60, "tempo": 120}
            }}"#,
        )
        .unwrap();
        let (store, notice) = TracksStore::load(path.clone());
        assert_eq!(notice, None);
        assert!(!store.read_only);
        assert_eq!(store.get(KEY).unwrap().pitch.get(), 120);
        assert_eq!(store.save(), None);

        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("\"version\": 2"),
            "saved as version 2: {text}"
        );
        assert!(
            text.contains("\"pitch\": 120"),
            "saved with the pitch key: {text}"
        );
        assert!(!text.contains("tempo"), "no tempo key remains: {text}");

        let (reloaded, notice) = TracksStore::load(path);
        assert_eq!(notice, None);
        assert_eq!(reloaded.get(KEY).unwrap().volume.get(), 60);
        assert_eq!(reloaded.get(KEY).unwrap().pitch.get(), 120);
    }
}
