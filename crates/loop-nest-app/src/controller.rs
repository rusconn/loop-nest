//! The player controller: the stores, the scanned library and the
//! current playback, driven by the GUI.

use std::path::{Path, PathBuf};

use loop_nest_audio::{Error, normalization_gain};
use loop_nest_core::{Pitch, PlaybackState, Track, TrackSettings, Volume};
use loop_nest_store::{
    CacheStore, ConfigStore, FingerprintRecord, FontConfig, LibraryStore, LoudnessRecord, Notice,
    TracksStore, UiConfig, WindowGeometry, WindowStore, app_paths,
};

use crate::{
    library::{Library, OpenOutcome},
    playback::{Playback, Transport},
    settings::{SaveTarget, SettingsEditor},
};

pub struct Controller {
    config: ConfigStore,
    tracks: TracksStore,
    stored_library: LibraryStore,
    window: WindowStore,
    fingerprints: CacheStore<FingerprintRecord>,
    loudness: CacheStore<LoudnessRecord>,
    notices: Vec<Notice>,
    library: Library,
    playback: Playback,
    settings: SettingsEditor,
}

impl Controller {
    /// Resolve the app paths, load the stores and restore the
    /// registered library. None when the platform gives no paths.
    #[must_use]
    pub fn start() -> Option<Self> {
        let paths = app_paths()?;
        let (config, config_notices) = ConfigStore::load(&paths.config_file);
        let (tracks, tracks_notice) = TracksStore::load(paths.tracks_file);
        let stored_library = LibraryStore::load(paths.library_file);
        let window = WindowStore::load(paths.window_file);
        let fingerprints = CacheStore::load(paths.fingerprints_file);
        let loudness = CacheStore::load(paths.loudness_file);
        let mut notices = config_notices;
        notices.extend(tracks_notice);
        let mut controller = Self {
            config,
            tracks,
            stored_library,
            window,
            fingerprints,
            loudness,
            notices,
            library: Library::default(),
            playback: Playback::new(),
            settings: SettingsEditor::default(),
        };
        let stored = controller.stored_library.paths.clone();
        if !stored.is_empty() {
            let fingerprints = controller.fingerprints.entries.clone();
            controller.library.restore(stored, fingerprints);
        }
        Some(controller)
    }

    /// Notices waiting to be shown: startup ones, and save
    /// failures from deferred settings written out along the
    /// way. Drained by the GUI.
    pub fn take_notices(&mut self) -> Vec<Notice> {
        std::mem::take(&mut self.notices)
    }

    /// The configured UI font, for the GUI to apply at startup.
    #[must_use]
    pub fn ui_config(&self) -> &UiConfig {
        &self.config.config.ui
    }

    pub fn font_config(&self) -> &FontConfig {
        &self.config.config.ui.font
    }

    #[must_use]
    pub fn tracks(&self) -> &[Track] {
        self.library.tracks()
    }

    /// The library indices the list shows: every track, or only
    /// the ones matching the search query, in library order.
    #[must_use]
    pub fn visible(&self) -> &[usize] {
        self.library.visible()
    }

    /// Register the callback background work uses to announce
    /// finished pieces (see [`crate::Wake`]).
    pub fn set_wake(&mut self, wake: crate::Wake) {
        self.library.set_wake(wake.clone());
        self.playback.set_wake(wake);
    }

    /// Set the search query and refilter the library.
    pub fn set_query(&mut self, query: &str) {
        self.library.set_query(query);
    }

    #[must_use]
    pub fn is_filtering(&self) -> bool {
        self.library.is_filtering()
    }

    #[must_use]
    pub fn current(&self) -> Option<&Track> {
        self.playback
            .current_index()
            .and_then(|index| self.library.get(index))
    }

    #[must_use]
    pub fn current_index(&self) -> Option<usize> {
        self.playback.current_index()
    }

    fn current_id(&self) -> Option<&str> {
        self.current().map(|track| track.id.as_str())
    }

    /// Open dropped or picked paths as one registration job;
    /// see `Library::open_paths`. A replacing job also stops
    /// playback and clears the selection at once.
    pub fn open_paths(&mut self, paths: &[PathBuf]) {
        self.flush_deferred();
        let outcome = self
            .library
            .open_paths(paths, || self.fingerprints.entries.clone());
        self.on_open(outcome);
    }

    fn on_open(&mut self, outcome: OpenOutcome) {
        if let OpenOutcome::Started { replace: true } = outcome {
            self.playback.clear_selection();
        }
    }

    /// Scan a folder as the library, replacing what was
    /// registered.
    pub fn open_folder(&mut self, root: &Path) {
        self.flush_deferred();
        let fingerprints = self.fingerprints.entries.clone();
        let outcome = self.library.open_folder(root, fingerprints);
        self.on_open(outcome);
    }

    /// Whether a registration job is still streaming tracks in.
    #[must_use]
    pub fn is_scanning(&self) -> bool {
        self.library.is_scanning()
    }

    /// Take in whatever the registration job has finished.
    /// Returns whether the library changed, and, when the job
    /// completes, how many of its files could not be loaded.
    pub fn poll_scan(&mut self) -> (bool, Option<usize>) {
        let outcome = self.library.poll(|| self.fingerprints.entries.clone());
        for (key, record) in outcome.fingerprint_updates {
            self.fingerprints.entries.insert(key, record);
        }
        if let Some(paths) = outcome.persist_paths {
            self.fingerprints.save();
            self.stored_library.paths = paths;
            self.stored_library.save();
        }
        (outcome.changed, outcome.completed)
    }

    /// The settings a track plays with: its own entry when it has
    /// one, else the defaults. Nothing carries over between tracks.
    fn settings_for(&self, track: &Track) -> TrackSettings {
        self.tracks.get(&track.id).unwrap_or_default()
    }

    /// The normalization gain a track starts with, or None when
    /// its loudness still has to be measured first. With
    /// normalization disabled the gain is unity and nothing is
    /// measured, cached or not.
    fn gain_for(&self, record: Option<LoudnessRecord>) -> Option<f64> {
        let loudness = &self.config.config.audio.normalization;
        if !loudness.enabled {
            return Some(1.0);
        }
        record.map(|record| normalization_gain(record.lufs, record.peak_dbfs, loudness.target_lufs))
    }

    /// Load the track at `index` and start playing it. The
    /// previous track stops at once. When the track's loudness
    /// is not cached yet, measurement runs on a background
    /// thread and playback starts when it lands; the UI never
    /// blocks on measurement.
    ///
    /// # Errors
    ///
    /// Returns the audio engine's error when the file cannot be
    /// loaded.
    pub fn select(&mut self, index: usize) -> Result<(), Error> {
        // The previous track's stepped settings land before
        // the switch (and before a same-track reselect reads
        // the stored settings back).
        self.flush_deferred();
        let Some(track) = self.library.get(index).cloned() else {
            return Ok(());
        };
        let record = self.loudness.entries.get(&track.id).copied();
        let gain = self.gain_for(record);
        let settings = self.settings_for(&track);
        let resampling = self.config.config.audio.resampling.method();
        self.playback
            .select(index, track, gain, settings, resampling)
    }

    /// Collect finished loudness measurements: cache them, and
    /// start playback for the selected track whose measurement
    /// just landed. Returns the load error when that start
    /// fails.
    pub fn poll_pending_measurements(&mut self) -> Option<Error> {
        let current_id = self.current_id().map(str::to_owned);
        let target_lufs = self.config.config.audio.normalization.target_lufs;
        let resampling = self.config.config.audio.resampling.method();
        let tracks = &self.tracks;
        let (records, error) = self.playback.poll_measurements(
            current_id.as_deref(),
            target_lufs,
            resampling,
            |track| tracks.get(&track.id).unwrap_or_default(),
        );
        if !records.is_empty() {
            for (id, record) in records {
                self.loudness.entries.insert(id, record);
            }
            self.loudness.save();
        }
        error
    }

    /// Toggle playback; with nothing loaded, start the current
    /// (or first) track.
    ///
    /// # Errors
    ///
    /// Returns the audio engine's error when starting a track
    /// fails.
    pub fn toggle(&mut self) -> Result<(), Error> {
        let current_id = self.current_id().map(str::to_owned);
        match self.playback.toggle(current_id.as_deref()) {
            Transport::Handled => Ok(()),
            Transport::SelectCurrent => match self.playback.current_index() {
                Some(current) => self.select(current),
                None => Ok(()),
            },
            Transport::SelectFirst => match self.library.visible().first() {
                Some(&first) => self.select(first),
                None => Ok(()),
            },
        }
    }

    /// Resume the loaded track, or re-arm a pending start.
    pub fn play(&mut self) {
        let current_id = self.current_id().map(str::to_owned);
        if let Transport::SelectCurrent = self.playback.play(current_id.as_deref())
            && let Some(current) = self.playback.current_index()
        {
            let _ = self.select(current);
        }
    }

    /// Pause the loaded track, or cancel a pending start.
    pub fn pause(&mut self) {
        let current_id = self.current_id().map(str::to_owned);
        self.playback.pause(current_id.as_deref());
    }

    /// Stop the loaded track, or cancel a pending start.
    pub fn stop(&mut self) {
        let current_id = self.current_id().map(str::to_owned);
        self.playback.stop(current_id.as_deref());
    }

    /// Play the next of the visible tracks, wrapping at the end.
    ///
    /// # Errors
    ///
    /// Returns the audio engine's error when the file cannot be loaded.
    pub fn next_track(&mut self) -> Result<(), Error> {
        match self.library.neighbor(self.playback.current_index(), true) {
            Some(index) => self.select(index),
            None => Ok(()),
        }
    }

    /// Play the previous of the visible tracks, wrapping at the start.
    ///
    /// # Errors
    ///
    /// Returns the audio engine's error when the file cannot be loaded.
    pub fn previous_track(&mut self) -> Result<(), Error> {
        match self.library.neighbor(self.playback.current_index(), false) {
            Some(index) => self.select(index),
            None => Ok(()),
        }
    }

    /// The settings in effect now: the current track's, or the
    /// defaults when nothing is selected. A deferred save for
    /// the current track is already in effect, so it wins over
    /// the stored entry it has not reached yet.
    #[must_use]
    pub fn current_settings(&self) -> TrackSettings {
        let Some(track) = self.current() else {
            return TrackSettings::default();
        };
        let mut settings = self.settings_for(track);
        self.settings.apply_pending(&mut settings, &track.id);
        settings
    }

    /// Apply a volume to the playing track without persisting it
    /// (the live half of a slider drag).
    pub fn apply_volume(&self, volume: Volume) {
        self.playback.apply_volume(volume);
    }

    /// Whether the output is muted. Session state like the Web
    /// player's mute: it survives track changes and is not
    /// persisted.
    pub fn muted(&self) -> bool {
        self.playback.muted()
    }

    pub fn set_muted(&mut self, muted: bool) {
        let volume = self.current_settings().volume;
        self.playback.set_muted(muted, volume);
    }

    /// Apply a pitch to the player only (a slider drag in
    /// progress); it takes effect live at the output.
    pub fn apply_pitch(&self, pitch: Pitch) {
        self.playback.apply_pitch(pitch);
    }

    /// Defer saving the current track's volume (a keyboard
    /// step or a slider release); see
    /// `SettingsEditor::defer_volume`.
    pub fn defer_volume(&mut self, volume: Volume) -> Option<Notice> {
        let target = SaveTarget::of(self.current()?);
        self.settings.defer_volume(&mut self.tracks, target, volume)
    }

    /// Defer saving the current track's pitch, as
    /// `defer_volume` does for the volume.
    pub fn defer_pitch(&mut self, pitch: Pitch) -> Option<Notice> {
        let target = SaveTarget::of(self.current()?);
        self.settings.defer_pitch(&mut self.tracks, target, pitch)
    }

    /// Write out any deferred saves: on a track switch, a
    /// library replacement, and at exit, so a step taken just
    /// before any of them still lands. Save failures queue
    /// as notices for the GUI to show.
    pub fn flush_deferred(&mut self) {
        if let Some(notice) = self.settings.flush(&mut self.tracks) {
            self.notices.push(notice);
        }
    }

    #[must_use]
    pub fn window_geometry(&self) -> Option<WindowGeometry> {
        self.window.geometry
    }

    pub fn set_window_geometry(&mut self, geometry: WindowGeometry) {
        if self.window.geometry != Some(geometry) {
            self.window.geometry = Some(geometry);
            self.window.save();
        }
    }

    pub fn seek_to(&self, seconds: f64) {
        self.playback.seek_to(seconds);
    }

    pub fn seek_by(&self, delta: f64) {
        self.playback.seek_by(delta);
    }

    #[must_use]
    pub fn position(&self) -> f64 {
        self.playback.position()
    }

    #[must_use]
    pub fn duration(&self) -> f64 {
        self.playback.duration(self.current())
    }

    /// The playback state as presented; see
    /// `Playback::playback_state`.
    #[must_use]
    pub fn playback_state(&self) -> Option<PlaybackState> {
        self.playback.playback_state(self.current_id())
    }

    #[must_use]
    pub fn is_playing(&self) -> bool {
        self.playback.is_playing(self.current_id())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use loop_nest_core::{Pitch, TrackMetadata, Volume};

    use super::*;
    use loop_nest_store::TrackEntry;

    fn fixture(name: &str) -> PathBuf {
        // The fixtures live with the audio crate's tests; the workspace layout
        // makes this path stable.
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../loop-nest-audio/tests/fixtures")
            .join(name)
    }

    fn track(id: &str) -> Track {
        Track {
            path: PathBuf::from("/music/song.ogg"),
            id: id.to_owned(),
            metadata: TrackMetadata::default(),
            samples: 44_100,
            sample_rate: 44_100,
            loop_region: None,
        }
    }

    fn controller(tracks: TracksStore, stored_library: LibraryStore) -> Controller {
        Controller {
            config: ConfigStore::load(Path::new("/nonexistent/config.toml")).0,
            tracks,
            stored_library,
            window: WindowStore::load(PathBuf::from("/nonexistent/window.json")),
            fingerprints: CacheStore::load(PathBuf::from("/nonexistent/fingerprints.json")),
            loudness: CacheStore::load(PathBuf::from("/nonexistent/loudness.json")),
            notices: Vec::new(),
            library: Library::from_tracks(vec![track("0123456789abcdef")]),
            playback: Playback::new(),
            settings: SettingsEditor::default(),
        }
    }

    fn drain_scan(controller: &mut Controller) {
        while controller.is_scanning() {
            controller.poll_scan();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn gain_for_skips_measurement_when_normalization_is_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let (tracks, _) = TracksStore::load(dir.path().join("tracks.json"));
        let stored_library = LibraryStore::load(dir.path().join("library.json"));
        let mut controller = controller(tracks, stored_library);
        let record = LoudnessRecord {
            lufs: -8.0,
            peak_dbfs: -3.0,
        };

        assert_eq!(controller.gain_for(None), None, "measurement needed");
        controller.config.config.audio.normalization.enabled = false;
        assert_eq!(controller.gain_for(None), Some(1.0));
        assert_eq!(controller.gain_for(Some(record)), Some(1.0));

        controller.config.config.audio.normalization.enabled = true;
        controller.config.config.audio.normalization.target_lufs = -14.0;
        let gain = controller.gain_for(Some(record)).unwrap();
        assert!((gain - 10f64.powf(-6.0 / 20.0)).abs() < 1e-12);
    }

    #[test]
    fn open_paths_adds_files_and_a_folder_replaces() {
        let dir = tempfile::tempdir().unwrap();
        fs::copy(fixture("tiny.ogg"), dir.path().join("song.ogg")).unwrap();
        fs::copy(fixture("tiny-retagged.ogg"), dir.path().join("other.ogg")).unwrap();
        let (tracks, _) = TracksStore::load(dir.path().join("tracks.json"));
        let stored_library = LibraryStore::load(dir.path().join("library.json"));
        let mut controller = controller(tracks, stored_library);
        controller.library = Library::default();

        // Dropped files register just themselves, streaming in.
        controller.open_paths(&[dir.path().join("song.ogg"), dir.path().join("other.ogg")]);
        drain_scan(&mut controller);
        assert_eq!(controller.tracks().len(), 2);
        assert_eq!(controller.stored_library.paths.len(), 2);
        assert_eq!(
            controller.current_index(),
            None,
            "nothing is selected for playback"
        );

        // Dropping the same files again registers nothing new.
        controller.open_paths(&[dir.path().join("song.ogg")]);
        drain_scan(&mut controller);
        assert_eq!(controller.tracks().len(), 2);

        // A dropped folder replaces the library with its scan.
        controller.open_paths(&[dir.path().to_path_buf()]);
        drain_scan(&mut controller);
        assert_eq!(controller.tracks().len(), 2);
        assert_eq!(controller.stored_library.paths.len(), 2);
    }

    #[test]
    fn settings_fall_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let (tracks, _) = TracksStore::load(dir.path().join("tracks.json"));
        let stored_library = LibraryStore::load(dir.path().join("library.json"));
        let controller = controller(tracks, stored_library);
        let settings = controller.settings_for(&track("0123456789abcdef"));
        assert_eq!(settings.volume.get(), 100);
        assert_eq!(settings.pitch.get(), 100);
    }

    #[test]
    fn deferred_volume_persists_to_track_entry_on_flush() {
        let dir = tempfile::tempdir().unwrap();
        let tracks_path = dir.path().join("tracks.json");
        let (tracks, _) = TracksStore::load(tracks_path.clone());
        let stored_library = LibraryStore::load(dir.path().join("library.json"));
        let mut controller = controller(tracks, stored_library);
        controller.playback.set_current(Some(0));
        let notice = controller.defer_volume(Volume::new(60));
        assert!(notice.is_none());
        assert_eq!(controller.current_settings().volume.get(), 60);
        controller.flush_deferred();
        let (reloaded, _) = TracksStore::load(tracks_path);
        let saved = reloaded.get("0123456789abcdef").unwrap();
        assert_eq!(saved.volume.get(), 60);
        assert_eq!(saved.pitch.get(), 100);
    }

    #[test]
    fn deferred_volume_is_in_effect_before_it_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let tracks_path = dir.path().join("tracks.json");
        let (tracks, _) = TracksStore::load(tracks_path.clone());
        let stored_library = LibraryStore::load(dir.path().join("library.json"));
        let mut controller = controller(tracks, stored_library);
        controller.playback.set_current(Some(0));
        controller.defer_volume(Volume::new(60));
        assert_eq!(controller.current_settings().volume.get(), 60);
        let (stored, _) = TracksStore::load(tracks_path.clone());
        assert!(stored.get("0123456789abcdef").is_none());
        controller.flush_deferred();
        let (stored, _) = TracksStore::load(tracks_path);
        let saved = stored.get("0123456789abcdef").unwrap();
        assert_eq!(saved.volume.get(), 60);
    }

    #[test]
    fn deferred_save_for_another_track_is_written_when_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let tracks_path = dir.path().join("tracks.json");
        let (tracks, _) = TracksStore::load(tracks_path.clone());
        let stored_library = LibraryStore::load(dir.path().join("library.json"));
        let mut controller = controller(tracks, stored_library);
        controller.library =
            Library::from_tracks(vec![track("0123456789abcdef"), track("fedcba9876543210")]);
        controller.playback.set_current(Some(0));
        controller.defer_volume(Volume::new(60));
        controller.playback.set_current(Some(1));
        // The first track's deferred value does not leak into
        // the second track's settings in effect.
        assert_eq!(controller.current_settings().volume.get(), 100);
        controller.defer_volume(Volume::new(65));
        assert_eq!(controller.current_settings().volume.get(), 65);
        let (stored, _) = TracksStore::load(tracks_path.clone());
        let first = stored.get("0123456789abcdef").unwrap();
        assert_eq!(first.volume.get(), 60);
        assert!(stored.get("fedcba9876543210").is_none());
        controller.flush_deferred();
        let (stored, _) = TracksStore::load(tracks_path);
        let second = stored.get("fedcba9876543210").unwrap();
        assert_eq!(second.volume.get(), 65);
    }

    #[test]
    fn later_deferred_volume_replaces_an_earlier_one() {
        let dir = tempfile::tempdir().unwrap();
        let tracks_path = dir.path().join("tracks.json");
        let (tracks, _) = TracksStore::load(tracks_path.clone());
        let stored_library = LibraryStore::load(dir.path().join("library.json"));
        let mut controller = controller(tracks, stored_library);
        controller.playback.set_current(Some(0));
        controller.defer_volume(Volume::new(60));
        controller.defer_volume(Volume::new(70));
        controller.flush_deferred();
        let (stored, _) = TracksStore::load(tracks_path);
        let saved = stored.get("0123456789abcdef").unwrap();
        assert_eq!(saved.volume.get(), 70);
    }

    #[test]
    fn defer_pitch_without_a_track_persists_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (tracks, _) = TracksStore::load(dir.path().join("tracks.json"));
        let stored_library = LibraryStore::load(dir.path().join("library.json"));
        let mut controller = controller(tracks, stored_library);
        let notice = controller.defer_pitch(Pitch::new(125));
        assert!(notice.is_none());
        assert!(controller.tracks.get("0123456789abcdef").is_none());
        assert_eq!(controller.current_settings().pitch.get(), 100);
    }

    #[test]
    fn track_entry_wins_over_running_values() {
        let dir = tempfile::tempdir().unwrap();
        let (mut tracks, _) = TracksStore::load(dir.path().join("tracks.json"));
        tracks.set(
            "0123456789abcdef".to_owned(),
            TrackEntry {
                settings: TrackSettings {
                    volume: Volume::new(55),
                    pitch: Pitch::new(80),
                },
                name: None,
                title: None,
            },
        );
        let stored_library = LibraryStore::load(dir.path().join("library.json"));
        let controller = controller(tracks, stored_library);
        let settings = controller.settings_for(&track("0123456789abcdef"));
        assert_eq!(settings.volume.get(), 55);
        assert_eq!(settings.pitch.get(), 80);
    }
}
