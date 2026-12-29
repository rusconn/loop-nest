//! Per-track settings editing: immediate saves, and deferred
//! ones that a burst of keyboard steps coalesces into.

use loop_nest_core::{Pitch, Track, TrackSettings, Volume};
use loop_nest_store::{Notice, TrackEntry, TracksStore};

/// The track a settings save belongs to, with the entry
/// metadata the save stores alongside the settings. Taken from
/// the current track; a debounced save carries one until it
/// fires.
pub struct SaveTarget {
    id: String,
    name: Option<String>,
    title: Option<String>,
}

impl SaveTarget {
    pub(crate) fn of(track: &Track) -> Self {
        Self {
            id: track.id.clone(),
            name: track
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned()),
            title: track.metadata.title.clone(),
        }
    }

    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }
}

/// One deferred save slot: at most one pending value, already
/// in effect through `apply_pending`; committing writes it to
/// the tracks store.
struct Deferred<T> {
    pending: Option<(SaveTarget, T)>,
}

impl<T> Default for Deferred<T> {
    fn default() -> Self {
        Self { pending: None }
    }
}

impl<T: Copy> Deferred<T> {
    /// Overlay the deferred value for the track `id` onto its
    /// stored settings: it is in effect before it lands.
    fn apply_pending(
        &self,
        settings: &mut TrackSettings,
        id: &str,
        set: fn(&mut TrackSettings, T),
    ) {
        if let Some((target, value)) = &self.pending
            && target.id == id
        {
            set(settings, *value);
        }
    }

    /// Drop the deferred save without writing it (an immediate
    /// save supersedes it).
    fn discard(&mut self) {
        self.pending = None;
    }

    /// Defer a save (a keyboard step): the value is in effect
    /// through `apply_pending` right away, and `commit` writes
    /// it out once the burst settles. A save still pending for
    /// another track is written out first, so replacing it
    /// loses nothing.
    fn defer(
        &mut self,
        tracks: &mut TracksStore,
        target: SaveTarget,
        value: T,
        set: fn(&mut TrackSettings, T),
    ) -> Option<Notice> {
        let target_id = target.id().to_owned();
        let replaced = self.pending.replace((target, value));
        if let Some((old_target, old_value)) = replaced
            && old_target.id() != target_id
        {
            return set_for(tracks, &old_target, old_value, set);
        }
        None
    }

    /// Write out the deferred save, if one is pending.
    fn commit(
        &mut self,
        tracks: &mut TracksStore,
        set: fn(&mut TrackSettings, T),
    ) -> Option<Notice> {
        let (target, value) = self.pending.take()?;
        set_for(tracks, &target, value, set)
    }
}

/// Write `settings` as the target track's entry.
fn persist(
    tracks: &mut TracksStore,
    target: &SaveTarget,
    settings: TrackSettings,
) -> Option<Notice> {
    tracks.set(
        target.id.clone(),
        TrackEntry {
            settings,
            name: target.name.clone(),
            title: target.title.clone(),
        },
    );
    tracks.save()
}

/// Set one setting of the target track's entry. The stored
/// entry is re-read first, so a save of the other setting that
/// landed in the meantime is not rolled back.
fn set_for<T>(
    tracks: &mut TracksStore,
    target: &SaveTarget,
    value: T,
    set: fn(&mut TrackSettings, T),
) -> Option<Notice> {
    let mut settings = tracks.get(&target.id).unwrap_or_default();
    set(&mut settings, value);
    persist(tracks, target, settings)
}

fn set_volume(settings: &mut TrackSettings, volume: Volume) {
    settings.volume = volume;
}

fn set_pitch(settings: &mut TrackSettings, pitch: Pitch) {
    settings.pitch = pitch;
}

/// Deferred settings saves, one slot per kind.
#[derive(Default)]
pub(crate) struct SettingsEditor {
    volume: Deferred<Volume>,
    pitch: Deferred<Pitch>,
}

impl SettingsEditor {
    pub(crate) fn apply_pending(&self, settings: &mut TrackSettings, id: &str) {
        self.volume.apply_pending(settings, id, set_volume);
        self.pitch.apply_pending(settings, id, set_pitch);
    }

    pub(crate) fn discard_volume(&mut self) {
        self.volume.discard();
    }

    pub(crate) fn discard_pitch(&mut self) {
        self.pitch.discard();
    }

    /// Write `settings` as the target track's entry.
    pub(crate) fn persist(
        tracks: &mut TracksStore,
        target: &SaveTarget,
        settings: TrackSettings,
    ) -> Option<Notice> {
        persist(tracks, target, settings)
    }

    pub(crate) fn set_volume_for(
        tracks: &mut TracksStore,
        target: &SaveTarget,
        volume: Volume,
    ) -> Option<Notice> {
        set_for(tracks, target, volume, set_volume)
    }

    pub(crate) fn set_pitch_for(
        tracks: &mut TracksStore,
        target: &SaveTarget,
        pitch: Pitch,
    ) -> Option<Notice> {
        set_for(tracks, target, pitch, set_pitch)
    }

    pub(crate) fn defer_volume(
        &mut self,
        tracks: &mut TracksStore,
        target: SaveTarget,
        volume: Volume,
    ) -> Option<Notice> {
        self.volume.defer(tracks, target, volume, set_volume)
    }

    pub(crate) fn defer_pitch(
        &mut self,
        tracks: &mut TracksStore,
        target: SaveTarget,
        pitch: Pitch,
    ) -> Option<Notice> {
        self.pitch.defer(tracks, target, pitch, set_pitch)
    }

    pub(crate) fn commit_volume(&mut self, tracks: &mut TracksStore) -> Option<Notice> {
        self.volume.commit(tracks, set_volume)
    }

    pub(crate) fn commit_pitch(&mut self, tracks: &mut TracksStore) -> Option<Notice> {
        self.pitch.commit(tracks, set_pitch)
    }

    /// Write out any deferred saves (the app is exiting, so a
    /// step taken just before the quit still lands).
    pub(crate) fn flush(&mut self, tracks: &mut TracksStore) {
        self.commit_volume(tracks);
        self.commit_pitch(tracks);
    }
}
