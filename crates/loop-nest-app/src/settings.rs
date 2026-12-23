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

/// Deferred settings saves, at most one per kind. A deferred
/// value is already in effect (see `apply_pending`); committing
/// writes it to the tracks store.
#[derive(Default)]
pub(crate) struct SettingsEditor {
    pending_volume: Option<(SaveTarget, Volume)>,
    pending_pitch: Option<(SaveTarget, Pitch)>,
}

impl SettingsEditor {
    /// Overlay deferred values for the track `id` onto its
    /// stored settings: they are in effect before they land.
    pub(crate) fn apply_pending(&self, settings: &mut TrackSettings, id: &str) {
        if let Some((target, volume)) = &self.pending_volume
            && target.id == id
        {
            settings.volume = *volume;
        }
        if let Some((target, pitch)) = &self.pending_pitch
            && target.id == id
        {
            settings.pitch = *pitch;
        }
    }

    /// Drop a deferred volume save without writing it (an
    /// immediate save supersedes it).
    pub(crate) fn discard_volume(&mut self) {
        self.pending_volume = None;
    }

    pub(crate) fn discard_pitch(&mut self) {
        self.pending_pitch = None;
    }

    /// Write `settings` as the target track's entry.
    pub(crate) fn persist(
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

    /// Set the volume of the target track's entry. The stored
    /// entry is re-read first, so a save of the pitch that
    /// landed in the meantime is not rolled back.
    pub(crate) fn set_volume_for(
        tracks: &mut TracksStore,
        target: &SaveTarget,
        volume: Volume,
    ) -> Option<Notice> {
        let mut settings = tracks.get(&target.id).unwrap_or_default();
        settings.volume = volume;
        Self::persist(tracks, target, settings)
    }

    /// Set the pitch of the target track's entry, as
    /// `set_volume_for` does for the volume.
    pub(crate) fn set_pitch_for(
        tracks: &mut TracksStore,
        target: &SaveTarget,
        pitch: Pitch,
    ) -> Option<Notice> {
        let mut settings = tracks.get(&target.id).unwrap_or_default();
        settings.pitch = pitch;
        Self::persist(tracks, target, settings)
    }

    /// Defer a volume save (a keyboard step): the value is in
    /// effect through `apply_pending` right away, and
    /// `commit_volume` writes it out once the burst settles. A
    /// save still pending for another track is written out
    /// first, so replacing it loses nothing.
    pub(crate) fn defer_volume(
        &mut self,
        tracks: &mut TracksStore,
        target: SaveTarget,
        volume: Volume,
    ) -> Option<Notice> {
        let target_id = target.id().to_owned();
        let replaced = self.pending_volume.replace((target, volume));
        if let Some((old_target, old_volume)) = replaced
            && old_target.id() != target_id
        {
            return Self::set_volume_for(tracks, &old_target, old_volume);
        }
        None
    }

    /// Defer a pitch save, as `defer_volume` does for the
    /// volume.
    pub(crate) fn defer_pitch(
        &mut self,
        tracks: &mut TracksStore,
        target: SaveTarget,
        pitch: Pitch,
    ) -> Option<Notice> {
        let target_id = target.id().to_owned();
        let replaced = self.pending_pitch.replace((target, pitch));
        if let Some((old_target, old_pitch)) = replaced
            && old_target.id() != target_id
        {
            return Self::set_pitch_for(tracks, &old_target, old_pitch);
        }
        None
    }

    /// Write out a deferred volume save, if one is pending.
    pub(crate) fn commit_volume(&mut self, tracks: &mut TracksStore) -> Option<Notice> {
        let (target, volume) = self.pending_volume.take()?;
        Self::set_volume_for(tracks, &target, volume)
    }

    /// Write out a deferred pitch save, if one is pending.
    pub(crate) fn commit_pitch(&mut self, tracks: &mut TracksStore) -> Option<Notice> {
        let (target, pitch) = self.pending_pitch.take()?;
        Self::set_pitch_for(tracks, &target, pitch)
    }

    /// Write out any deferred saves (the app is exiting, so a
    /// step taken just before the quit still lands).
    pub(crate) fn flush(&mut self, tracks: &mut TracksStore) {
        self.commit_volume(tracks);
        self.commit_pitch(tracks);
    }
}
