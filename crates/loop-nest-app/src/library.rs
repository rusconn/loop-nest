//! Building track lists: scanning a folder, loading single files.
//!
//! Registration runs on a background thread and streams its
//! results: each finished track (or skipped file) is sent as
//! soon as it is known, so the list can grow while the rest
//! still loads. The fingerprint cache travels with the job as a
//! snapshot; updates come back with their tracks for the caller
//! to merge.

use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, Sender, TryRecvError, channel},
    thread,
};

use loop_nest_core::{LoopRegion, Track, TrackMetadata};
use loop_nest_store::{FingerprintRecord, modified_nanos};

use crate::search;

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
    wake: Option<&crate::WakeSlot>,
) {
    for path in files {
        let event = match scan_one(&path, &mut fingerprints) {
            Some((track, update)) => ScanEvent::Track(track, update),
            None => ScanEvent::Skipped(path),
        };
        if sender.send(event).is_err() {
            return;
        }
        if let Some(wake) = wake {
            crate::notify(wake);
        }
    }
    let _ = sender.send(ScanEvent::Done);
    if let Some(wake) = wake {
        crate::notify(wake);
    }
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
        scan_files(expand_paths(paths), BTreeMap::new(), &sender, None);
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
    use loop_nest_core::TrackMetadata;

    fn track(id: &str) -> Track {
        Track {
            path: PathBuf::from("/music/song.ogg"),
            id: id.to_owned(),
            metadata: TrackMetadata::default(),
            samples: 44_100,
            sample_rate: 44_100,
            channels: 2,
            loop_region: None,
        }
    }

    fn library() -> Library {
        Library::from_tracks(vec![
            track("0123456789abcdef"),
            track("aaaaaaaaaaaaaaaa"),
            track("bbbbbbbbbbbbbbbb"),
        ])
    }

    #[test]
    fn neighbor_wraps_both_ways() {
        let mut library = library();
        assert_eq!(library.neighbor(None, true), Some(0));
        assert_eq!(library.neighbor(None, false), Some(2));
        assert_eq!(library.neighbor(Some(0), true), Some(1));
        assert_eq!(library.neighbor(Some(0), false), Some(2));
        assert_eq!(library.neighbor(Some(2), true), Some(0));
        assert_eq!(library.neighbor(Some(2), false), Some(1));

        library.tracks.clear();
        library.refresh_visible();
        assert_eq!(library.neighbor(None, true), None);
        assert_eq!(library.neighbor(None, false), None);
    }

    #[test]
    fn neighbor_steps_within_the_filter() {
        let mut library = library();
        // Only the middle track stays visible.
        library.visible = vec![1];

        // From a visible track, both directions wrap onto itself.
        assert_eq!(library.neighbor(Some(1), true), Some(1));
        assert_eq!(library.neighbor(Some(1), false), Some(1));
        // From a filtered-out track, the step lands on the
        // nearest visible track in that direction.
        assert_eq!(library.neighbor(Some(0), true), Some(1));
        assert_eq!(library.neighbor(Some(0), false), Some(1));
        assert_eq!(library.neighbor(Some(2), true), Some(1));
        assert_eq!(library.neighbor(Some(2), false), Some(1));
        // With nothing current, the ends of the visible list.
        assert_eq!(library.neighbor(None, true), Some(1));
        assert_eq!(library.neighbor(None, false), Some(1));
    }
}

/// What a registration poll produced, for the caller to apply
/// to the caches and the persisted state.
pub(crate) struct PollOutcome {
    /// The track list changed.
    pub changed: bool,
    /// The job completed, with how many of its files could not
    /// be loaded.
    pub completed: Option<usize>,
    /// Fingerprint cache entries computed by this batch.
    pub fingerprint_updates: Vec<(String, FingerprintRecord)>,
    /// On completion, the library's track paths to persist.
    pub persist_paths: Option<Vec<PathBuf>>,
}

/// Whether an open started a registration job or queued behind
/// the running one.
#[derive(Clone, Copy)]
pub(crate) enum OpenOutcome {
    Queued,
    Started { replace: bool },
}

/// A library registration running on a background thread.
/// Finished tracks stream in and join the library at once;
/// the persisted library is rewritten only when the job
/// completes, so quitting midway keeps the previous one.
/// A replacing registration drops the running one (the thread
/// notices its receiver is gone and stops) and any queued
/// additions; an appending registration queues behind the
/// running one instead, so it cannot truncate a restore or a
/// replacement already in flight.
struct PendingScan {
    receiver: Receiver<ScanEvent>,
    /// Files that failed to load in this job, reported when it
    /// completes.
    skipped: usize,
}

/// The registered tracks, the search filter over them, and the
/// registration jobs that fill them.
#[derive(Default)]
pub(crate) struct Library {
    tracks: Vec<Track>,
    skipped: Vec<PathBuf>,
    query: String,
    visible: Vec<usize>,
    pending: Option<PendingScan>,
    /// Appending registrations waiting for the running one.
    queued: VecDeque<Vec<PathBuf>>,
    wake: crate::WakeSlot,
}

impl Library {
    #[cfg(test)]
    pub(crate) fn from_tracks(tracks: Vec<Track>) -> Self {
        let mut library = Self {
            tracks,
            ..Self::default()
        };
        library.refresh_visible();
        library
    }

    pub(crate) fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    pub(crate) fn get(&self, index: usize) -> Option<&Track> {
        self.tracks.get(index)
    }

    /// The library indices the list shows: every track, or only
    /// the ones matching the search query, in library order.
    pub(crate) fn visible(&self) -> &[usize] {
        &self.visible
    }

    pub(crate) fn skipped(&self) -> &[PathBuf] {
        &self.skipped
    }

    /// Set the search query and refilter. The query is session
    /// state: it is never persisted, and it is reapplied as-is
    /// when the library changes.
    pub(crate) fn set_query(&mut self, query: &str) {
        query.clone_into(&mut self.query);
        self.refresh_visible();
    }

    pub(crate) fn is_filtering(&self) -> bool {
        search::is_active(&self.query)
    }

    fn refresh_visible(&mut self) {
        self.visible = search::filter_indices(&self.tracks, &self.query);
    }

    /// The next (or previous) track to play, stepping within
    /// the visible tracks and wrapping at their ends. When the
    /// current track is filtered out, its place in the
    /// library's order still anchors the step: the nearest
    /// visible track in that direction is next.
    pub(crate) fn neighbor(&self, current: Option<usize>, forward: bool) -> Option<usize> {
        let visible = &self.visible;
        let len = visible.len();
        if len == 0 {
            return None;
        }
        let Some(current) = current else {
            return Some(if forward {
                visible[0]
            } else {
                visible[len - 1]
            });
        };
        if let Ok(position) = visible.binary_search(&current) {
            return Some(if forward {
                visible[(position + 1) % len]
            } else {
                visible[(position + len - 1) % len]
            });
        }
        let partition = visible.partition_point(|index| *index < current);
        Some(if forward {
            visible[partition % len]
        } else if partition == 0 {
            visible[len - 1]
        } else {
            visible[partition - 1]
        })
    }

    /// Open dropped or picked paths as one registration job:
    /// the paths expand in place (a folder contributes its
    /// tracks where it stands, a file itself), duplicates keep
    /// their first position, and nothing is selected or
    /// played. When any path is a folder the job replaces the
    /// library: the list clears at once and the finished
    /// tracks stream in. Files alone append to the library,
    /// skipping ones already registered. The fingerprint
    /// snapshot is taken only when a job actually starts.
    pub(crate) fn open_paths(
        &mut self,
        paths: &[PathBuf],
        fingerprints: impl FnOnce() -> BTreeMap<String, FingerprintRecord>,
    ) -> OpenOutcome {
        let replace = paths.iter().any(|path| path.is_dir());
        self.start(paths.to_vec(), replace, fingerprints)
    }

    /// Scan a folder as the library, replacing what was
    /// registered.
    pub(crate) fn open_folder(
        &mut self,
        root: &Path,
        fingerprints: BTreeMap<String, FingerprintRecord>,
    ) -> OpenOutcome {
        self.start(vec![root.to_path_buf()], true, || fingerprints)
    }

    /// Restore the persisted library paths as a replacing job.
    pub(crate) fn restore(
        &mut self,
        paths: Vec<PathBuf>,
        fingerprints: BTreeMap<String, FingerprintRecord>,
    ) {
        self.start(paths, true, || fingerprints);
    }

    fn start(
        &mut self,
        paths: Vec<PathBuf>,
        replace: bool,
        fingerprints: impl FnOnce() -> BTreeMap<String, FingerprintRecord>,
    ) -> OpenOutcome {
        if !replace && self.pending.is_some() {
            self.queued.push_back(paths);
            return OpenOutcome::Queued;
        }
        if replace {
            self.queued.clear();
            self.tracks.clear();
            self.skipped.clear();
            self.refresh_visible();
        }
        let fingerprints = fingerprints();
        let (sender, receiver) = channel();
        let wake = self.wake.clone();
        // Expansion (walking folders) can itself be slow on a
        // cold disk, so it runs on the job thread too.
        thread::spawn(move || {
            let files = expand_paths(&paths);
            scan_files(files, fingerprints, &sender, Some(&wake));
        });
        self.pending = Some(PendingScan {
            receiver,
            skipped: 0,
        });
        OpenOutcome::Started { replace }
    }

    /// Whether a registration job is still streaming tracks in.
    pub(crate) fn is_scanning(&self) -> bool {
        self.pending.is_some() || !self.queued.is_empty()
    }

    pub(crate) fn set_wake(&mut self, wake: crate::Wake) {
        if let Ok(mut slot) = self.wake.lock() {
            *slot = Some(wake);
        }
    }

    /// Take in whatever the registration job has finished.
    pub(crate) fn poll(
        &mut self,
        fingerprints: impl FnOnce() -> BTreeMap<String, FingerprintRecord>,
    ) -> PollOutcome {
        let mut outcome = PollOutcome {
            changed: false,
            completed: None,
            fingerprint_updates: Vec::new(),
            persist_paths: None,
        };
        let Some(scan) = &mut self.pending else {
            return outcome;
        };
        loop {
            match scan.receiver.try_recv() {
                Ok(ScanEvent::Track(track, update)) => {
                    if let Some(update) = update {
                        outcome.fingerprint_updates.push(update);
                    }
                    if !self.tracks.iter().any(|known| known.path == track.path) {
                        self.tracks.push(track);
                        outcome.changed = true;
                    }
                }
                Ok(ScanEvent::Skipped(path)) => {
                    scan.skipped += 1;
                    self.skipped.push(path);
                }
                // Done, or the thread died without it: either
                // way the job is over.
                Ok(ScanEvent::Done) | Err(TryRecvError::Disconnected) => {
                    outcome.completed = Some(scan.skipped);
                    break;
                }
                Err(TryRecvError::Empty) => break,
            }
        }
        if outcome.completed.is_some() {
            self.pending = None;
            outcome.persist_paths =
                Some(self.tracks.iter().map(|track| track.path.clone()).collect());
            if let Some(paths) = self.queued.pop_front() {
                self.start(paths, false, fingerprints);
            }
        }
        if outcome.changed {
            self.refresh_visible();
        }
        outcome
    }
}
