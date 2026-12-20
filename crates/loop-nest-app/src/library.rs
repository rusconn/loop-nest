//! Building track lists: scanning a folder, loading single files.
//!
//! Registration runs on a background thread and streams its
//! results: each finished track (or skipped file) is sent as
//! soon as it is known, so the list can grow while the rest
//! still loads. The fingerprint cache travels with the job as a
//! snapshot; updates come back with their tracks for the caller
//! to merge.

use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::mpsc::Sender,
};

use loop_nest_core::{LoopRegion, Track, TrackMetadata};
use loop_nest_store::{FingerprintRecord, modified_nanos};

/// One registration result, in the order the files were
/// processed.
pub enum ScanEvent {
    /// A loaded track, with its fingerprint cache entry when
    /// this load computed it (a cache hit sends None).
    Track(Track, Option<(String, FingerprintRecord)>),
    /// An audio file that could not be fingerprinted or probed.
    Skipped(PathBuf),
    /// Every file has been processed.
    Done,
}

/// Expand dropped or picked paths into the files to register,
/// in place: a folder contributes its audio files (recursive,
/// path-sorted) where it stands, a file contributes itself.
/// Duplicates keep their first position.
#[must_use]
pub fn expand_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for path in paths {
        if path.is_dir() {
            let root = fs::canonicalize(path).unwrap_or_else(|_| path.clone());
            let mut found = Vec::new();
            collect_audio_files(&root, &mut found);
            found.sort();
            files.extend(found);
        } else if fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            // Keep the link's own path: restoring the library
            // passes registered files through here, and a link
            // must stay a link so search keeps seeing its name
            // and folder.
            files.push(path.clone());
        } else {
            files.push(fs::canonicalize(path).unwrap_or_else(|_| path.clone()));
        }
    }
    let mut seen = HashSet::new();
    files.retain(|path| seen.insert(path.clone()));
    files
}

/// Load the given files as tracks, in the given order, sending
/// each result as it lands and `Done` at the end. Stops early
/// when the receiver is gone (the job was superseded).
pub fn scan_files(
    files: Vec<PathBuf>,
    mut fingerprints: BTreeMap<String, FingerprintRecord>,
    sender: &Sender<ScanEvent>,
) {
    for path in files {
        let event = match scan_one(&path, &mut fingerprints) {
            Some((track, update)) => ScanEvent::Track(track, update),
            None => ScanEvent::Skipped(path),
        };
        if sender.send(event).is_err() {
            return;
        }
    }
    let _ = sender.send(ScanEvent::Done);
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
        } else if (file_type.is_file() || (file_type.is_symlink() && path.is_file()))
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

fn scan_one(
    path: &Path,
    fingerprints: &mut BTreeMap<String, FingerprintRecord>,
) -> Option<(Track, Option<(String, FingerprintRecord)>)> {
    let (fingerprint, update) = fingerprint_for(path, fingerprints)?;
    let info = loop_nest_audio::probe_file(path).ok()?;
    Some((
        Track {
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
        },
        update,
    ))
}

fn fingerprint_for(
    path: &Path,
    fingerprints: &mut BTreeMap<String, FingerprintRecord>,
) -> Option<(String, Option<(String, FingerprintRecord)>)> {
    let metadata = fs::metadata(path).ok()?;
    let size = metadata.len();
    let modified = modified_nanos(&metadata);
    let key = path.to_string_lossy().into_owned();
    if let Some(record) = fingerprints.get(&key)
        && record.size == size
        && record.modified_nanos == modified
    {
        return Some((record.fingerprint.clone(), None));
    }
    let fingerprint = loop_nest_audio::fingerprint(path).ok()?;
    let record = FingerprintRecord {
        size,
        modified_nanos: modified,
        fingerprint: fingerprint.clone(),
    };
    fingerprints.insert(key.clone(), record.clone());
    Some((fingerprint, Some((key, record))))
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, fs, path::PathBuf, sync::mpsc::channel};

    use super::*;

    fn fixture(name: &str) -> PathBuf {
        // The fixtures live with the audio crate's tests; the workspace layout
        // makes this path stable.
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../loop-nest-audio/tests/fixtures")
            .join(name)
    }

    fn scan(paths: &[PathBuf]) -> (Vec<Track>, Vec<PathBuf>, usize) {
        let (sender, receiver) = channel();
        scan_files(expand_paths(paths), BTreeMap::new(), &sender);
        drop(sender);
        let mut tracks = Vec::new();
        let mut skipped = Vec::new();
        let mut updates = 0;
        for event in receiver {
            match event {
                ScanEvent::Track(track, update) => {
                    tracks.push(track);
                    updates += usize::from(update.is_some());
                }
                ScanEvent::Skipped(path) => skipped.push(path),
                ScanEvent::Done => {}
            }
        }
        (tracks, skipped, updates)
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

        let (tracks, skipped, updates) = scan(&[root.to_path_buf()]);
        assert_eq!(tracks.len(), 2);
        // expand_paths canonicalizes the root (on macOS the temp dir's /var is
        // a symlink to /private/var), so the expectation must be canonical too.
        let canonical_root = fs::canonicalize(root).unwrap();
        assert_eq!(skipped, vec![canonical_root.join("broken.ogg")]);
        assert_eq!(updates, 2, "both tracks were hashed");

        let tiny = tracks
            .iter()
            .find(|track| track.path.ends_with("tiny.ogg"))
            .expect("tiny.ogg was scanned");
        assert_eq!(tiny.metadata.title.as_deref(), Some("Tiny Title"));
        assert!(tiny.loop_region.is_some());
    }

    #[cfg(unix)]
    #[test]
    fn scan_follows_file_symlinks_but_not_folder_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("real")).unwrap();
        fs::copy(fixture("tiny.ogg"), root.join("real/song.ogg")).unwrap();
        fs::create_dir(root.join("shared")).unwrap();
        std::os::unix::fs::symlink(root.join("real/song.ogg"), root.join("shared/link.ogg"))
            .unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("folder-link")).unwrap();
        std::os::unix::fs::symlink(root.join("missing.ogg"), root.join("shared/broken.ogg"))
            .unwrap();

        let (tracks, skipped, _) = scan(&[root.to_path_buf()]);
        // Restoring passes the registered files back through
        // expand_paths; the link must survive that round trip.
        let restored: Vec<PathBuf> = tracks.iter().map(|track| track.path.clone()).collect();
        let (tracks, _, _) = scan(&restored);
        let names: Vec<String> = tracks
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
        // The link registers under its own path, so search sees
        // the link's file and folder names; the folder link is
        // not followed and the broken link is ignored.
        assert_eq!(names, ["song.ogg", "link.ogg"]);
        assert_eq!(skipped.len(), 0);
        assert_eq!(tracks[0].id, tracks[1].id, "same fingerprint");
    }

    #[test]
    fn expand_keeps_order_and_drops_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let a = root.join("a.ogg");
        let b = root.join("b.ogg");
        fs::copy(fixture("tiny.ogg"), &a).unwrap();
        fs::copy(fixture("tiny-retagged.ogg"), &b).unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        fs::copy(fixture("tiny.ogg"), root.join("sub/c.ogg")).unwrap();

        // A file, a folder, then a file already inside the folder:
        // expanded in place, the duplicate keeps its first position.
        let (tracks, skipped, _) = scan(&[
            b.clone(),
            root.join("sub"),
            root.join("sub/c.ogg"),
            root.join("missing.ogg"),
        ]);
        let names: Vec<String> = tracks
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
        assert_eq!(names, ["b.ogg", "c.ogg"]);
        assert_eq!(skipped.len(), 1);
        assert!(skipped[0].ends_with("missing.ogg"));
    }
}
