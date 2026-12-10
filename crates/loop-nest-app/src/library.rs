//! Building track lists: scanning a folder, loading single files.

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

use loop_nest_core::{LoopRegion, Track, TrackMetadata};
use loop_nest_store::{FingerprintRecord, State, modified_nanos};

#[derive(Debug, Default)]
pub struct ScanOutcome {
    pub tracks: Vec<Track>,
    /// Audio files that could not be fingerprinted or probed.
    pub skipped: Vec<PathBuf>,
}

/// Load the given files as tracks, in the given order. Paths are
/// canonicalized and duplicates dropped; files that fail to load
/// land in `skipped`.
#[must_use]
pub fn load_tracks(paths: &[PathBuf], state: &mut State) -> ScanOutcome {
    let mut outcome = ScanOutcome::default();
    let mut seen = HashSet::new();
    for path in paths {
        let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.clone());
        if !seen.insert(canonical.clone()) {
            continue;
        }
        match scan_one(&canonical, state) {
            Some(track) => outcome.tracks.push(track),
            None => outcome.skipped.push(canonical),
        }
    }
    outcome
}

#[must_use]
pub fn scan_library(root: &Path, state: &mut State) -> ScanOutcome {
    let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut files = Vec::new();
    collect_audio_files(&root, &mut files);
    files.sort();

    let mut outcome = ScanOutcome::default();
    for path in files {
        match scan_one(&path, state) {
            Some(track) => outcome.tracks.push(track),
            None => outcome.skipped.push(path),
        }
    }
    outcome
}

fn collect_audio_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            collect_audio_files(&path, out);
        } else if file_type.is_file()
            && path.extension().is_some_and(|ext| {
                ["ogg", "mp3", "wav", "m4a", "flac"]
                    .iter()
                    .any(|known| ext.eq_ignore_ascii_case(known))
            })
        {
            out.push(path);
        }
    }
}

fn scan_one(path: &Path, state: &mut State) -> Option<Track> {
    let fingerprint = fingerprint_for(path, state)?;
    let info = loop_nest_audio::probe_file(path).ok()?;
    Some(Track {
        path: path.to_path_buf(),
        id: fingerprint,
        metadata: TrackMetadata {
            title: info.title,
            artist: info.artist,
            album: info.album,
        },
        samples: info.duration_frames.unwrap_or(0),
        sample_rate: info.sample_rate,
        channels: u8::try_from(info.channels).unwrap_or(u8::MAX),
        loop_region: info
            .loop_start
            .zip(info.loop_end)
            .and_then(|(start, end)| LoopRegion::new(start, end)),
    })
}

fn fingerprint_for(path: &Path, state: &mut State) -> Option<String> {
    let metadata = fs::metadata(path).ok()?;
    let size = metadata.len();
    let modified = modified_nanos(&metadata);
    let key = path.to_string_lossy().into_owned();
    if let Some(record) = state.fingerprints.get(&key)
        && record.size == size
        && record.modified_nanos == modified
    {
        return Some(record.fingerprint.clone());
    }
    let fingerprint = loop_nest_audio::fingerprint(path).ok()?;
    state.fingerprints.insert(
        key,
        FingerprintRecord {
            size,
            modified_nanos: modified,
            fingerprint: fingerprint.clone(),
        },
    );
    Some(fingerprint)
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf};

    use super::*;
    use loop_nest_store::State;

    fn fixture(name: &str) -> PathBuf {
        // The fixtures live with the audio crate's tests; the workspace layout
        // makes this path stable.
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../loop-nest-audio/tests/fixtures")
            .join(name)
    }

    #[test]
    fn scan_finds_tracks_and_skips_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::copy(fixture("tiny.ogg"), root.join("tiny.ogg")).unwrap();
        fs::write(root.join("broken.ogg"), b"not an ogg file").unwrap();
        fs::write(root.join("notes.txt"), b"not audio").unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        fs::copy(fixture("tiny-retagged.ogg"), root.join("sub/again.ogg")).unwrap();

        let mut state = State::default();
        let outcome = scan_library(root, &mut state);
        assert_eq!(outcome.tracks.len(), 2);
        // scan_library canonicalizes the root (on macOS the temp dir's /var is a
        // symlink to /private/var), so the expectation must be canonical too.
        let canonical_root = fs::canonicalize(root).unwrap();
        assert_eq!(outcome.skipped, vec![canonical_root.join("broken.ogg")]);

        let tiny = outcome
            .tracks
            .iter()
            .find(|track| track.path.ends_with("tiny.ogg"))
            .expect("tiny.ogg was scanned");
        assert_eq!(tiny.metadata.title.as_deref(), Some("Tiny Title"));
        assert!(tiny.loop_region.is_some());
        assert_eq!(state.fingerprints.len(), 2, "both tracks were hashed");

        // A second scan over an unchanged library agrees with the first (and is
        // served by the fingerprint cache).
        let again = scan_library(root, &mut state);
        assert_eq!(again.tracks, outcome.tracks);
    }

    #[test]
    fn load_tracks_keeps_order_and_drops_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let a = root.join("a.ogg");
        let b = root.join("b.ogg");
        fs::copy(fixture("tiny.ogg"), &a).unwrap();
        fs::copy(fixture("tiny-retagged.ogg"), &b).unwrap();

        let mut state = State::default();
        let missing = root.join("missing.ogg");
        let outcome = load_tracks(
            &[b.clone(), a.clone(), b.clone(), missing.clone()],
            &mut state,
        );
        let names: Vec<String> = outcome
            .tracks
            .iter()
            .map(|track| {
                track
                    .path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, ["b.ogg", "a.ogg"], "given order, duplicate dropped");
        assert_eq!(outcome.skipped.len(), 1);
        assert!(outcome.skipped[0].ends_with("missing.ogg"));
    }
}
