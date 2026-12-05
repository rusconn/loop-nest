//! The player controller: the stores, the scanned library and the
//! current playback, driven by the GUI.

use std::path::{Path, PathBuf};

use loop_nest_audio::{Error, Player};
use loop_nest_core::{PlaybackState, Tempo, Track, TrackSettings, Volume};
use loop_nest_store::{
    ConfigStore, Notice, StateStore, TrackEntry, TracksStore, WindowGeometry, app_paths,
};

use crate::library::{load_tracks, scan_library};

pub struct Controller {
    tracks: TracksStore,
    state: StateStore,
    notices: Vec<Notice>,
    library: Vec<Track>,
    skipped: Vec<PathBuf>,
    current: Option<usize>,
    player: Option<Player>,
    muted: bool,
}

impl Controller {
    /// Resolve the app paths, load the stores and restore the
    /// registered library. None when the platform gives no paths.
    #[must_use]
    pub fn start() -> Option<Self> {
        let paths = app_paths()?;
        // Loaded for its notice; nothing retains the config store
        // until the app has settings to keep in it.
        let (_config, config_notice) = ConfigStore::load(paths.config_file);
        let (tracks, tracks_notice) = TracksStore::load(paths.tracks_file);
        let state = StateStore::load(paths.state_file);
        let notices = [config_notice, tracks_notice]
            .into_iter()
            .flatten()
            .collect();
        let mut controller = Self {
            tracks,
            state,
            notices,
            library: Vec::new(),
            skipped: Vec::new(),
            current: None,
            player: None,
            muted: false,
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
            let outcome = load_tracks(&stored, &mut controller.state.state);
            controller.library = outcome.tracks;
            controller.skipped = outcome.skipped;
            controller.sync_library_state();
        }
        Some(controller)
    }

    #[must_use]
    pub fn notices(&self) -> &[Notice] {
        &self.notices
    }

    #[must_use]
    pub fn tracks(&self) -> &[Track] {
        &self.library
    }

    #[must_use]
    pub fn skipped(&self) -> &[PathBuf] {
        &self.skipped
    }

    #[must_use]
    pub fn current(&self) -> Option<&Track> {
        self.current.and_then(|index| self.library.get(index))
    }

    #[must_use]
    pub fn current_index(&self) -> Option<usize> {
        self.current
    }

    /// Open dropped paths, in order: a folder replaces the
    /// library; a file is added to the library unless it is
    /// already registered. Nothing is selected or played.
    pub fn open_paths(&mut self, paths: &[PathBuf]) {
        for path in paths {
            if path.is_dir() {
                self.scan(path);
                continue;
            }
            let Ok(canonical) = path.canonicalize() else {
                self.skipped.push(path.clone());
                continue;
            };
            if self.library.iter().any(|track| track.path == canonical) {
                continue;
            }
            let outcome = load_tracks(std::slice::from_ref(&canonical), &mut self.state.state);
            if outcome.tracks.is_empty() {
                self.skipped.extend(outcome.skipped);
            } else {
                self.library.extend(outcome.tracks);
            }
        }
        self.sync_library_state();
    }

    /// Scan a folder as the library, replacing what was registered.
    pub fn open_folder(&mut self, root: &Path) {
        self.scan(root);
        self.sync_library_state();
    }

    fn scan(&mut self, root: &Path) {
        let outcome = scan_library(root, &mut self.state.state);
        self.library = outcome.tracks;
        self.skipped = outcome.skipped;
        self.current = None;
        self.player = None;
    }

    /// Persist the library's track paths in the state file.
    fn sync_library_state(&mut self) {
        self.state.state.library = self
            .library
            .iter()
            .map(|track| track.path.clone())
            .collect();
        self.state.save();
    }

    /// The settings a track plays with: its own entry when it has
    /// one, else the defaults. Nothing carries over between tracks.
    fn settings_for(&self, track: &Track) -> TrackSettings {
        self.tracks.get(&track.id).unwrap_or_default()
    }

    /// Load the track at `index` and start playing it. On failure
    /// the previous playback is left untouched.
    ///
    /// # Errors
    ///
    /// Returns the audio engine's error when the file cannot be loaded.
    pub fn select(&mut self, index: usize) -> Result<(), Error> {
        let Some(track) = self.library.get(index) else {
            return Ok(());
        };
        let settings = self.settings_for(track);
        let region = track.loop_region.map(|r| (r.start, Some(r.end)));
        let gain = if self.muted {
            0.0
        } else {
            settings.volume.as_rate()
        };
        let player = Player::load_and_play(&track.path, region, settings.tempo.as_rate(), gain)?;
        self.player = Some(player);
        self.current = Some(index);
        Ok(())
    }

    /// Toggle playback; with nothing loaded, start the current (or
    /// first) track.
    ///
    /// # Errors
    ///
    /// Returns the audio engine's error when starting a track fails.
    pub fn toggle(&mut self) -> Result<(), Error> {
        match &self.player {
            Some(player) => {
                player.toggle();
                Ok(())
            }
            None if !self.library.is_empty() => self.select(self.current.unwrap_or(0)),
            None => Ok(()),
        }
    }

    /// Resume the loaded track.
    pub fn play(&self) {
        if let Some(player) = &self.player {
            player.play();
        }
    }

    /// Pause the loaded track.
    pub fn pause(&self) {
        if let Some(player) = &self.player {
            player.pause();
        }
    }

    /// Stop the loaded track.
    pub fn stop(&self) {
        if let Some(player) = &self.player {
            player.stop();
        }
    }

    /// Play the next track in the library, wrapping at the end.
    ///
    /// # Errors
    ///
    /// Returns the audio engine's error when the file cannot be loaded.
    pub fn next_track(&mut self) -> Result<(), Error> {
        match self.neighbor_index(true) {
            Some(index) => self.select(index),
            None => Ok(()),
        }
    }

    /// Play the previous track in the library, wrapping at the start.
    ///
    /// # Errors
    ///
    /// Returns the audio engine's error when the file cannot be loaded.
    pub fn previous_track(&mut self) -> Result<(), Error> {
        match self.neighbor_index(false) {
            Some(index) => self.select(index),
            None => Ok(()),
        }
    }

    fn neighbor_index(&self, forward: bool) -> Option<usize> {
        let len = self.library.len();
        if len == 0 {
            return None;
        }
        Some(match (self.current, forward) {
            (None, true) => 0,
            (None, false) => len - 1,
            (Some(current), true) => (current + 1) % len,
            (Some(current), false) => (current + len - 1) % len,
        })
    }

    /// The settings in effect now: the current track's, or the
    /// defaults when nothing is selected.
    #[must_use]
    pub fn current_settings(&self) -> TrackSettings {
        self.current()
            .map_or_else(TrackSettings::default, |track| self.settings_for(track))
    }

    /// Apply a volume to the playing track without persisting it
    /// (the live half of a slider drag).
    pub fn apply_volume(&self, volume: Volume) {
        if let Some(player) = &self.player {
            player.set_volume(volume.as_rate());
        }
    }

    /// Whether the output is muted. Session state like the Web
    /// player's mute: it survives track changes and is not
    /// persisted.
    pub fn muted(&self) -> bool {
        self.muted
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        if let Some(player) = &self.player {
            let gain = if muted {
                0.0
            } else {
                self.current_settings().volume.as_rate()
            };
            player.set_volume(gain);
        }
    }

    /// Set the volume: applied and stored in the current track's
    /// entry.
    pub fn set_volume(&mut self, volume: Volume) -> Option<Notice> {
        self.apply_volume(volume);
        let mut settings = self.current_settings();
        settings.volume = volume;
        self.persist_settings(settings)
    }

    /// Apply a tempo to the player only (a slider drag in
    /// progress); it takes effect live at the output.
    pub fn apply_tempo(&self, tempo: Tempo) {
        if let Some(player) = &self.player {
            player.set_rate(tempo.as_rate());
        }
    }

    /// Set the tempo: applied and stored in the current track's
    /// entry.
    pub fn set_tempo(&mut self, tempo: Tempo) -> Option<Notice> {
        self.apply_tempo(tempo);
        let mut settings = self.current_settings();
        settings.tempo = tempo;
        self.persist_settings(settings)
    }

    fn persist_settings(&mut self, settings: TrackSettings) -> Option<Notice> {
        let track = self.current()?;
        self.tracks.set(
            track.id.clone(),
            TrackEntry {
                settings,
                name: track
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned()),
                title: track.metadata.title.clone(),
            },
        );
        self.tracks.save()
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
        if let Some(player) = &self.player {
            player.seek_to(seconds);
        }
    }

    pub fn seek_by(&self, delta: f64) {
        if self.player.is_some() {
            self.seek_to(self.position() + delta);
        }
    }

    #[must_use]
    pub fn position(&self) -> f64 {
        self.player.as_ref().map_or(0.0, Player::position)
    }

    #[must_use]
    pub fn duration(&self) -> f64 {
        match &self.player {
            Some(player) => player.duration(),
            None => self.current().map_or(0.0, Track::duration_secs),
        }
    }

    #[must_use]
    pub fn playback_state(&self) -> Option<PlaybackState> {
        self.player.as_ref().map(Player::state)
    }

    #[must_use]
    pub fn is_playing(&self) -> bool {
        self.playback_state() == Some(PlaybackState::Playing)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use loop_nest_core::{Tempo, TrackMetadata, Volume};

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
            tracks,
            state,
            notices: Vec::new(),
            library: vec![track("0123456789abcdef")],
            skipped: Vec::new(),
            current: None,
            player: None,
            muted: false,
        }
    }

    #[test]
    fn open_paths_adds_files_and_a_folder_replaces() {
        let dir = tempfile::tempdir().unwrap();
        fs::copy(fixture("tiny.ogg"), dir.path().join("song.ogg")).unwrap();
        fs::copy(fixture("tiny-retagged.ogg"), dir.path().join("other.ogg")).unwrap();
        let (tracks, _) = TracksStore::load(dir.path().join("tracks.json"));
        let state = StateStore::load(dir.path().join("state.json"));
        let mut controller = controller(tracks, state);
        controller.library.clear();

        // Dropped files register just themselves, all at once.
        controller.open_paths(&[dir.path().join("song.ogg"), dir.path().join("other.ogg")]);
        assert_eq!(controller.tracks().len(), 2);
        assert_eq!(controller.state.state.library.len(), 2);
        assert_eq!(
            controller.current_index(),
            None,
            "nothing is selected for playback"
        );

        // Dropping the same files again registers nothing new.
        controller.open_paths(&[dir.path().join("song.ogg")]);
        assert_eq!(controller.tracks().len(), 2);

        // A dropped folder replaces the library with its scan.
        controller.open_paths(&[dir.path().to_path_buf()]);
        assert_eq!(controller.tracks().len(), 2);
        assert_eq!(controller.state.state.library.len(), 2);
    }

    #[test]
    fn neighbor_index_wraps_both_ways() {
        let dir = tempfile::tempdir().unwrap();
        let (tracks, _) = TracksStore::load(dir.path().join("tracks.json"));
        let state = StateStore::load(dir.path().join("state.json"));
        let mut controller = controller(tracks, state);
        controller.library.push(track("aaaaaaaaaaaaaaaa"));
        controller.library.push(track("bbbbbbbbbbbbbbbb"));
        assert_eq!(controller.library.len(), 3);

        assert_eq!(controller.neighbor_index(true), Some(0));
        assert_eq!(controller.neighbor_index(false), Some(2));
        controller.current = Some(0);
        assert_eq!(controller.neighbor_index(true), Some(1));
        assert_eq!(controller.neighbor_index(false), Some(2));
        controller.current = Some(2);
        assert_eq!(controller.neighbor_index(true), Some(0));
        assert_eq!(controller.neighbor_index(false), Some(1));

        controller.library.clear();
        assert_eq!(controller.neighbor_index(true), None);
        assert_eq!(controller.neighbor_index(false), None);
    }

    #[test]
    fn settings_fall_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let (tracks, _) = TracksStore::load(dir.path().join("tracks.json"));
        let state = StateStore::load(dir.path().join("state.json"));
        let controller = controller(tracks, state);
        let settings = controller.settings_for(&track("0123456789abcdef"));
        assert_eq!(settings.volume.get(), 100);
        assert_eq!(settings.tempo.get(), 100);
    }

    #[test]
    fn set_volume_persists_to_track_entry() {
        let dir = tempfile::tempdir().unwrap();
        let tracks_path = dir.path().join("tracks.json");
        let (tracks, _) = TracksStore::load(tracks_path.clone());
        let state = StateStore::load(dir.path().join("state.json"));
        let mut controller = controller(tracks, state);
        controller.current = Some(0);
        let notice = controller.set_volume(Volume::new(30));
        assert!(notice.is_none());
        assert_eq!(controller.current_settings().volume.get(), 30);
        let (reloaded, _) = TracksStore::load(tracks_path);
        let saved = reloaded.get("0123456789abcdef").unwrap();
        assert_eq!(saved.volume.get(), 30);
        assert_eq!(saved.tempo.get(), 100);
    }

    #[test]
    fn set_tempo_without_a_track_persists_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (tracks, _) = TracksStore::load(dir.path().join("tracks.json"));
        let state = StateStore::load(dir.path().join("state.json"));
        let mut controller = controller(tracks, state);
        let notice = controller.set_tempo(Tempo::new(125));
        assert!(notice.is_none());
        assert!(controller.tracks.get("0123456789abcdef").is_none());
        assert_eq!(controller.current_settings().tempo.get(), 100);
    }

    #[test]
    fn track_entry_wins_over_running_values() {
        let dir = tempfile::tempdir().unwrap();
        let (mut tracks, _) = TracksStore::load(dir.path().join("tracks.json"));
        tracks.set(
            "0123456789abcdef".to_owned(),
            TrackEntry {
                settings: TrackSettings {
                    volume: Volume::new(10),
                    tempo: Tempo::new(80),
                },
                name: None,
                title: None,
            },
        );
        let state = StateStore::load(dir.path().join("state.json"));
        let controller = controller(tracks, state);
        let settings = controller.settings_for(&track("0123456789abcdef"));
        assert_eq!(settings.volume.get(), 10);
        assert_eq!(settings.tempo.get(), 80);
    }
}
