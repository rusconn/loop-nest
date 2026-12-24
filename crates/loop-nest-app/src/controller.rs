//! The player controller: the stores, the scanned library and the
//! current playback, driven by the GUI.

use std::path::{Path, PathBuf};

use loop_nest_audio::{Error, normalization_gain};
use loop_nest_core::{Pitch, PlaybackState, Resampling, Track, TrackSettings, Volume};
use loop_nest_store::{
    CacheStore, Config, ConfigStore, FontConfig, LoudnessRecord, Notice, StateStore, TracksStore,
    WindowGeometry, app_paths,
};

use crate::{
    library::{Library, OpenOutcome},
    playback::{Playback, Transport},
    settings::{SaveTarget, SettingsEditor},
};

pub struct Controller {
    config: ConfigStore,
    tracks: TracksStore,
    state: StateStore,
    cache: CacheStore,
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
        let (config, config_notices) = ConfigStore::load(paths.config_file);
        let (tracks, tracks_notice) = TracksStore::load(paths.tracks_file);
        let state = StateStore::load(paths.state_file);
        let mut cache = CacheStore::load(paths.cache_file);
        // One-time migration: older builds kept the caches in
        // state.json. Adopt them when cache.json has none yet;
        // the next state save drops the legacy keys.
        if cache.cache.fingerprints.is_empty() && cache.cache.loudness.is_empty() {
            cache.cache.fingerprints = state.state.fingerprints.clone();
            cache.cache.loudness = state.state.loudness.clone();
        }
        let mut notices = config_notices;
        notices.extend(tracks_notice);
        let mut controller = Self {
            config,
            tracks,
            state,
            cache,
            notices,
            library: Library::default(),
            playback: Playback::new(),
            settings: SettingsEditor::default(),
        };
        let stored = controller.state.state.library.clone();
        if stored.is_empty() {
            // One-time migration: older builds stored only the last
            // folder, so seed the library by scanning it once.
            if let Some(folder) = controller.state.state.last_folder.clone()
                && folder.is_dir()
            {
                controller.open_folder(&folder);
            }
        } else {
            let fingerprints = controller.cache.cache.fingerprints.clone();
            controller.library.restore(stored, fingerprints);
        }
        Some(controller)
    }

    #[must_use]
    pub fn notices(&self) -> &[Notice] {
        &self.notices
    }

    /// The configured UI font, for the GUI to apply at startup.
    #[must_use]
    pub fn font_config(&self) -> &FontConfig {
        &self.config.config.font
    }

    /// The app-wide settings, for the settings screen.
    #[must_use]
    pub fn config(&self) -> &Config {
        &self.config.config
    }

    /// Whether settings may be written back: false when the
    /// config file could not be parsed, so the screen shows
    /// the settings read-only.
    #[must_use]
    pub fn config_editable(&self) -> bool {
        self.config.editable()
    }

    pub fn set_loudness_enabled(&mut self, enabled: bool) -> Option<Notice> {
        self.config.set_loudness_enabled(enabled)
    }

    pub fn set_target_lufs(&mut self, target_lufs: f64) -> Option<Notice> {
        self.config.set_target_lufs(target_lufs)
    }

    pub fn set_font_family(&mut self, family: Option<String>) -> Option<Notice> {
        self.config.set_font_family(family)
    }

    pub fn set_font_size(&mut self, size: f64) -> Option<Notice> {
        self.config.set_font_size(size)
    }

    pub fn set_font_weight(&mut self, weight: i64) -> Option<Notice> {
        self.config.set_font_weight(weight)
    }

    pub fn set_resampling(&mut self, resampling: Resampling) -> Option<Notice> {
        self.config.set_resampling(resampling)
    }

    /// The config file's path, creating it with a commented
    /// template first when it does not exist, for the
    /// "open config file" action.
    pub fn ensure_config_file(&self) -> (PathBuf, Option<Notice>) {
        (self.config.path().to_path_buf(), self.config.ensure_file())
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
    pub fn skipped(&self) -> &[PathBuf] {
        self.library.skipped()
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
        let outcome = self
            .library
            .open_paths(paths, || self.cache.cache.fingerprints.clone());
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
        let fingerprints = self.cache.cache.fingerprints.clone();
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
        let outcome = self.library.poll(|| self.cache.cache.fingerprints.clone());
        for (key, record) in outcome.fingerprint_updates {
            self.cache.cache.fingerprints.insert(key, record);
        }
        if let Some(paths) = outcome.persist_paths {
            self.cache.save();
            self.state.state.library = paths;
            self.state.save();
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
        let loudness = &self.config.config.loudness;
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
        let Some(track) = self.library.get(index).cloned() else {
            return Ok(());
        };
        let record = self.cache.cache.loudness.get(&track.id).copied();
        let gain = self.gain_for(record);
        let settings = self.settings_for(&track);
        let resampling = self.config.config.audio.resampling();
        self.playback
            .select(index, track, gain, settings, resampling)
    }

    /// Collect finished loudness measurements: cache them, and
    /// start playback for the selected track whose measurement
    /// just landed. Returns the load error when that start
    /// fails.
    pub fn poll_pending_measurements(&mut self) -> Option<Error> {
        let current_id = self.current_id().map(str::to_owned);
        let target_lufs = self.config.config.loudness.target_lufs;
        let resampling = self.config.config.audio.resampling();
        let tracks = &self.tracks;
        let (records, error) = self.playback.poll_measurements(
            current_id.as_deref(),
            target_lufs,
            resampling,
            |track| tracks.get(&track.id).unwrap_or_default(),
        );
        if !records.is_empty() {
            for (id, record) in records {
                self.cache.cache.loudness.insert(id, record);
            }
            self.cache.save();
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

    /// Set the volume: applied and stored in the current track's
    /// entry.
    pub fn set_volume(&mut self, volume: Volume) -> Option<Notice> {
        // An immediate save supersedes a deferred one.
        self.settings.discard_volume();
        self.apply_volume(volume);
        let mut settings = self.current_settings();
        settings.volume = volume;
        self.persist_settings(settings)
    }

    /// Apply a pitch to the player only (a slider drag in
    /// progress); it takes effect live at the output.
    pub fn apply_pitch(&self, pitch: Pitch) {
        self.playback.apply_pitch(pitch);
    }

    /// Set the pitch: applied and stored in the current track's
    /// entry.
    pub fn set_pitch(&mut self, pitch: Pitch) -> Option<Notice> {
        // An immediate save supersedes a deferred one.
        self.settings.discard_pitch();
        self.apply_pitch(pitch);
        let mut settings = self.current_settings();
        settings.pitch = pitch;
        self.persist_settings(settings)
    }

    fn persist_settings(&mut self, settings: TrackSettings) -> Option<Notice> {
        let target = self.save_target()?;
        SettingsEditor::persist(&mut self.tracks, &target, settings)
    }

    /// The current track as the target of a settings save. A
    /// debounced save holds on to one, to find its track again
    /// after the selection has moved on.
    #[must_use]
    pub fn save_target(&self) -> Option<SaveTarget> {
        self.current().map(SaveTarget::of)
    }

    /// Set the volume of the target track's entry.
    pub fn set_volume_for(&mut self, target: &SaveTarget, volume: Volume) -> Option<Notice> {
        SettingsEditor::set_volume_for(&mut self.tracks, target, volume)
    }

    /// Set the pitch of the target track's entry.
    pub fn set_pitch_for(&mut self, target: &SaveTarget, pitch: Pitch) -> Option<Notice> {
        SettingsEditor::set_pitch_for(&mut self.tracks, target, pitch)
    }

    /// Defer a volume save (a keyboard step); see
    /// `SettingsEditor::defer_volume`.
    pub fn defer_volume(&mut self, target: SaveTarget, volume: Volume) -> Option<Notice> {
        self.settings.defer_volume(&mut self.tracks, target, volume)
    }

    /// Defer a pitch save, as `defer_volume` does for the
    /// volume.
    pub fn defer_pitch(&mut self, target: SaveTarget, pitch: Pitch) -> Option<Notice> {
        self.settings.defer_pitch(&mut self.tracks, target, pitch)
    }

    /// Write out a deferred volume save, if one is pending.
    pub fn commit_volume(&mut self) -> Option<Notice> {
        self.settings.commit_volume(&mut self.tracks)
    }

    /// Write out a deferred pitch save, if one is pending.
    pub fn commit_pitch(&mut self) -> Option<Notice> {
        self.settings.commit_pitch(&mut self.tracks)
    }

    /// Write out any deferred saves (the app is exiting, so a
    /// step taken just before the quit still lands).
    pub fn flush_deferred(&mut self) {
        self.settings.flush(&mut self.tracks);
    }

    #[must_use]
    pub fn window_geometry(&self) -> Option<WindowGeometry> {
        self.state.state.window
    }

    pub fn set_window_geometry(&mut self, geometry: WindowGeometry) {
        if self.state.state.window != Some(geometry) {
            self.state.state.window = Some(geometry);
            self.state.save();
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
        self.playback.playback_state()
    }

    #[must_use]
    pub fn is_playing(&self) -> bool {
        self.playback.is_playing()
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
            channels: 2,
            loop_region: None,
        }
    }

    fn controller(tracks: TracksStore, state: StateStore) -> Controller {
        Controller {
            config: ConfigStore::load(PathBuf::from("/nonexistent/config.toml")).0,
            tracks,
            state,
            cache: CacheStore::load(PathBuf::from("/nonexistent/cache.json")),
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
        let state = StateStore::load(dir.path().join("state.json"));
        let mut controller = controller(tracks, state);
        let record = LoudnessRecord {
            lufs: -8.0,
            peak_dbfs: -3.0,
        };

        assert_eq!(controller.gain_for(None), None, "measurement needed");
        controller.config.config.loudness.enabled = false;
        assert_eq!(controller.gain_for(None), Some(1.0));
        assert_eq!(controller.gain_for(Some(record)), Some(1.0));

        controller.config.config.loudness.enabled = true;
        controller.config.config.loudness.target_lufs = -14.0;
        let gain = controller.gain_for(Some(record)).unwrap();
        assert!((gain - 10f64.powf(-6.0 / 20.0)).abs() < 1e-12);
    }

    #[test]
    fn open_paths_adds_files_and_a_folder_replaces() {
        let dir = tempfile::tempdir().unwrap();
        fs::copy(fixture("tiny.ogg"), dir.path().join("song.ogg")).unwrap();
        fs::copy(fixture("tiny-retagged.ogg"), dir.path().join("other.ogg")).unwrap();
        let (tracks, _) = TracksStore::load(dir.path().join("tracks.json"));
        let state = StateStore::load(dir.path().join("state.json"));
        let mut controller = controller(tracks, state);
        controller.library = Library::default();

        // Dropped files register just themselves, streaming in.
        controller.open_paths(&[dir.path().join("song.ogg"), dir.path().join("other.ogg")]);
        drain_scan(&mut controller);
        assert_eq!(controller.tracks().len(), 2);
        assert_eq!(controller.state.state.library.len(), 2);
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
        assert_eq!(controller.state.state.library.len(), 2);
    }

    #[test]
    fn settings_fall_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let (tracks, _) = TracksStore::load(dir.path().join("tracks.json"));
        let state = StateStore::load(dir.path().join("state.json"));
        let controller = controller(tracks, state);
        let settings = controller.settings_for(&track("0123456789abcdef"));
        assert_eq!(settings.volume.get(), 100);
        assert_eq!(settings.pitch.get(), 100);
    }

    #[test]
    fn set_volume_persists_to_track_entry() {
        let dir = tempfile::tempdir().unwrap();
        let tracks_path = dir.path().join("tracks.json");
        let (tracks, _) = TracksStore::load(tracks_path.clone());
        let state = StateStore::load(dir.path().join("state.json"));
        let mut controller = controller(tracks, state);
        controller.playback.set_current(Some(0));
        let notice = controller.set_volume(Volume::new(60));
        assert!(notice.is_none());
        assert_eq!(controller.current_settings().volume.get(), 60);
        let (reloaded, _) = TracksStore::load(tracks_path);
        let saved = reloaded.get("0123456789abcdef").unwrap();
        assert_eq!(saved.volume.get(), 60);
        assert_eq!(saved.pitch.get(), 100);
    }

    #[test]
    fn set_volume_for_finds_its_track_after_the_selection_moves() {
        let dir = tempfile::tempdir().unwrap();
        let tracks_path = dir.path().join("tracks.json");
        let (tracks, _) = TracksStore::load(tracks_path.clone());
        let state = StateStore::load(dir.path().join("state.json"));
        let mut controller = controller(tracks, state);
        controller.library =
            Library::from_tracks(vec![track("0123456789abcdef"), track("fedcba9876543210")]);
        controller.playback.set_current(Some(0));
        let target = controller.save_target().unwrap();
        // The selection moves on before the debounced save fires.
        controller.playback.set_current(Some(1));
        let notice = controller.set_volume_for(&target, Volume::new(60));
        assert!(notice.is_none());
        let (reloaded, _) = TracksStore::load(tracks_path);
        let saved = reloaded.get("0123456789abcdef").unwrap();
        assert_eq!(saved.volume.get(), 60);
        assert!(reloaded.get("fedcba9876543210").is_none());
    }

    #[test]
    fn set_volume_for_keeps_the_stored_pitch() {
        let dir = tempfile::tempdir().unwrap();
        let tracks_path = dir.path().join("tracks.json");
        let (tracks, _) = TracksStore::load(tracks_path.clone());
        let state = StateStore::load(dir.path().join("state.json"));
        let mut controller = controller(tracks, state);
        controller.playback.set_current(Some(0));
        let target = controller.save_target().unwrap();
        controller.set_pitch(Pitch::new(125));
        controller.set_volume_for(&target, Volume::new(60));
        let (reloaded, _) = TracksStore::load(tracks_path);
        let saved = reloaded.get("0123456789abcdef").unwrap();
        assert_eq!(saved.volume.get(), 60);
        assert_eq!(saved.pitch.get(), 125);
    }

    #[test]
    fn deferred_volume_is_in_effect_before_it_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let tracks_path = dir.path().join("tracks.json");
        let (tracks, _) = TracksStore::load(tracks_path.clone());
        let state = StateStore::load(dir.path().join("state.json"));
        let mut controller = controller(tracks, state);
        controller.playback.set_current(Some(0));
        let target = controller.save_target().unwrap();
        controller.defer_volume(target, Volume::new(60));
        assert_eq!(controller.current_settings().volume.get(), 60);
        let (stored, _) = TracksStore::load(tracks_path.clone());
        assert!(stored.get("0123456789abcdef").is_none());
        controller.commit_volume();
        let (stored, _) = TracksStore::load(tracks_path);
        let saved = stored.get("0123456789abcdef").unwrap();
        assert_eq!(saved.volume.get(), 60);
    }

    #[test]
    fn deferred_save_for_another_track_is_written_when_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let tracks_path = dir.path().join("tracks.json");
        let (tracks, _) = TracksStore::load(tracks_path.clone());
        let state = StateStore::load(dir.path().join("state.json"));
        let mut controller = controller(tracks, state);
        controller.library =
            Library::from_tracks(vec![track("0123456789abcdef"), track("fedcba9876543210")]);
        controller.playback.set_current(Some(0));
        let target = controller.save_target().unwrap();
        controller.defer_volume(target, Volume::new(60));
        controller.playback.set_current(Some(1));
        // The first track's deferred value does not leak into
        // the second track's settings in effect.
        assert_eq!(controller.current_settings().volume.get(), 100);
        let target = controller.save_target().unwrap();
        controller.defer_volume(target, Volume::new(65));
        assert_eq!(controller.current_settings().volume.get(), 65);
        let (stored, _) = TracksStore::load(tracks_path.clone());
        let first = stored.get("0123456789abcdef").unwrap();
        assert_eq!(first.volume.get(), 60);
        assert!(stored.get("fedcba9876543210").is_none());
        controller.commit_volume();
        let (stored, _) = TracksStore::load(tracks_path);
        let second = stored.get("fedcba9876543210").unwrap();
        assert_eq!(second.volume.get(), 65);
    }

    #[test]
    fn immediate_set_volume_supersedes_a_deferred_one() {
        let dir = tempfile::tempdir().unwrap();
        let tracks_path = dir.path().join("tracks.json");
        let (tracks, _) = TracksStore::load(tracks_path.clone());
        let state = StateStore::load(dir.path().join("state.json"));
        let mut controller = controller(tracks, state);
        controller.playback.set_current(Some(0));
        let target = controller.save_target().unwrap();
        controller.defer_volume(target, Volume::new(60));
        controller.set_volume(Volume::new(70));
        // Nothing is left to commit: the drag's value stands.
        controller.commit_volume();
        let (stored, _) = TracksStore::load(tracks_path);
        let saved = stored.get("0123456789abcdef").unwrap();
        assert_eq!(saved.volume.get(), 70);
    }

    #[test]
    fn set_pitch_without_a_track_persists_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (tracks, _) = TracksStore::load(dir.path().join("tracks.json"));
        let state = StateStore::load(dir.path().join("state.json"));
        let mut controller = controller(tracks, state);
        let notice = controller.set_pitch(Pitch::new(125));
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
        let state = StateStore::load(dir.path().join("state.json"));
        let controller = controller(tracks, state);
        let settings = controller.settings_for(&track("0123456789abcdef"));
        assert_eq!(settings.volume.get(), 55);
        assert_eq!(settings.pitch.get(), 80);
    }
}
