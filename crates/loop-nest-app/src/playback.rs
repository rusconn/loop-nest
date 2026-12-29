//! Playback: the engine, the selected track, and the
//! loudness measurements that gate a track's start.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, TryRecvError, channel},
    },
    thread,
};

use loop_nest_audio::{Engine, Error, measure_loudness_cancellable, normalization_gain};
use loop_nest_core::{Pitch, PlaybackState, Resampling, Track, TrackSettings, Volume};
use loop_nest_store::LoudnessRecord;

/// A loudness measurement running on a background thread for a
/// track selected before its loudness was cached. Playback of
/// the selected track starts when the measurement lands,
/// unless the selection moved on or playback was paused
/// meanwhile.
struct PendingMeasurement {
    track: Track,
    index: usize,
    start_when_done: bool,
    receiver: Receiver<Option<LoudnessRecord>>,
    cancel: Arc<AtomicBool>,
}

/// What a transport action needs from the caller: nothing, or
/// a selection to make (nothing is loaded, so play means
/// selecting the current or first track).
pub(crate) enum Transport {
    Handled,
    SelectCurrent,
    SelectFirst,
}

pub(crate) struct Playback {
    current: Option<usize>,
    /// The single-stream engine, created on first use and
    /// kept for the session; `loaded` says whether a track
    /// is loaded into it.
    engine: Option<Engine>,
    loaded: bool,
    /// The current track's loudness normalization gain,
    /// multiplied into every volume applied to the engine.
    normalization_gain: f64,
    pending_measurements: Vec<PendingMeasurement>,
    /// Session state like the Web player's mute: it survives
    /// track changes and is not persisted.
    muted: bool,
    wake: crate::WakeSlot,
}

impl Playback {
    pub(crate) fn new() -> Self {
        Self {
            current: None,
            engine: None,
            loaded: false,
            normalization_gain: 1.0,
            pending_measurements: Vec::new(),
            muted: false,
            wake: crate::WakeSlot::default(),
        }
    }

    pub(crate) fn current_index(&self) -> Option<usize> {
        self.current
    }

    #[cfg(test)]
    pub(crate) fn set_current(&mut self, index: Option<usize>) {
        self.current = index;
    }

    pub(crate) fn muted(&self) -> bool {
        self.muted
    }

    pub(crate) fn set_wake(&mut self, wake: crate::Wake) {
        if let Ok(mut slot) = self.wake.lock() {
            *slot = Some(wake);
        }
    }

    /// The library was replaced: drop the selection, unload
    /// the track, and cancel any pending start.
    pub(crate) fn clear_selection(&mut self) {
        self.current = None;
        self.unload();
        self.cancel_pending_starts();
    }

    fn cancel_pending_starts(&mut self) {
        for pending in &mut self.pending_measurements {
            pending.start_when_done = false;
        }
    }

    /// Load the track at `index` and start playing it. The
    /// previous track stops at once. When `gain` is None the
    /// track's loudness is not cached yet: measurement runs on
    /// a background thread and playback starts when it lands
    /// (see `poll_measurements`); the UI never blocks on
    /// measurement.
    ///
    /// # Errors
    ///
    /// Returns the audio engine's error when the file cannot
    /// be loaded.
    pub(crate) fn select(
        &mut self,
        index: usize,
        track: Track,
        gain: Option<f64>,
        settings: TrackSettings,
        resampling: Resampling,
    ) -> Result<(), Error> {
        self.cancel_pending_starts();
        if let Some(gain) = gain {
            return self.start_track(index, &track, gain, settings, resampling);
        }
        self.unload();
        self.current = Some(index);
        self.normalization_gain = 1.0;
        if let Some(pending) = self
            .pending_measurements
            .iter_mut()
            .find(|pending| pending.track.id == track.id && !pending.cancel.load(Ordering::Relaxed))
        {
            pending.index = index;
            pending.start_when_done = true;
            return Ok(());
        }
        for pending in &self.pending_measurements {
            pending.cancel.store(true, Ordering::Relaxed);
        }
        let (sender, receiver) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let thread_cancel = Arc::clone(&cancel);
        let path = track.path.clone();
        let wake = self.wake.clone();
        thread::spawn(move || {
            let record = measure_loudness_cancellable(&path, &thread_cancel)
                .ok()
                .and_then(|measured| {
                    let lufs = measured.loop_lufs.unwrap_or(measured.integrated_lufs);
                    lufs.is_finite().then_some(LoudnessRecord {
                        lufs,
                        peak_dbfs: measured.peak_dbfs,
                    })
                });
            let _ = sender.send(record);
            crate::notify(&wake);
        });
        self.pending_measurements.push(PendingMeasurement {
            track,
            index,
            start_when_done: true,
            receiver,
            cancel,
        });
        Ok(())
    }

    /// Unload the current track; the engine and its stream
    /// stay open, fading to silence inside the stream.
    fn unload(&mut self) {
        if self.loaded {
            if let Some(engine) = &self.engine {
                engine.unload();
            }
            self.loaded = false;
        }
    }

    fn engine(&mut self, resampling: Resampling) -> Result<&Engine, Error> {
        if self.engine.is_none() {
            self.engine = Some(Engine::new(resampling)?);
        }
        Ok(self.engine.as_ref().expect("engine just created"))
    }

    fn start_track(
        &mut self,
        index: usize,
        track: &Track,
        gain: f64,
        settings: TrackSettings,
        resampling: Resampling,
    ) -> Result<(), Error> {
        let region = track.loop_region.map(|r| (r.start, Some(r.end)));
        let effective = if self.muted {
            0.0
        } else {
            settings.volume.as_rate() * gain
        };
        self.engine(resampling)?.load_and_play(
            &track.path,
            region,
            settings.pitch.as_rate(),
            effective,
        )?;
        self.normalization_gain = gain;
        self.loaded = true;
        self.current = Some(index);
        Ok(())
    }

    /// Collect finished loudness measurements: report them for
    /// caching, and start playback for the selected track
    /// whose measurement just landed. `current_id` is the id
    /// of the track now at the current index, guarding against
    /// a library replacement reusing the index. Returns the
    /// records to cache and the load error when a start fails.
    pub(crate) fn poll_measurements(
        &mut self,
        current_id: Option<&str>,
        target_lufs: f64,
        resampling: Resampling,
        settings_for: impl Fn(&Track) -> TrackSettings,
    ) -> (Vec<(String, LoudnessRecord)>, Option<Error>) {
        let mut records = Vec::new();
        let mut start: Option<(usize, Track, f64)> = None;
        let mut index = 0;
        while index < self.pending_measurements.len() {
            match self.pending_measurements[index].receiver.try_recv() {
                Ok(record) => {
                    let pending = self.pending_measurements.remove(index);
                    let gain = record.map_or(1.0, |record| {
                        records.push((pending.track.id.clone(), record));
                        normalization_gain(record.lufs, record.peak_dbfs, target_lufs)
                    });
                    if pending.start_when_done
                        && self.current == Some(pending.index)
                        && current_id == Some(pending.track.id.as_str())
                    {
                        start = Some((pending.index, pending.track, gain));
                    }
                }
                Err(TryRecvError::Empty) => index += 1,
                Err(TryRecvError::Disconnected) => {
                    self.pending_measurements.remove(index);
                }
            }
        }
        let error = start.and_then(|(index, track, gain)| {
            let settings = settings_for(&track);
            self.start_track(index, &track, gain, settings, resampling)
                .err()
        });
        (records, error)
    }

    fn pending_for_current(&mut self, current_id: Option<&str>) -> Option<&mut PendingMeasurement> {
        let current = self.current?;
        // The index alone is not enough: after a library
        // replacement the same index can hold another track
        // while an old measurement is still in flight.
        self.pending_measurements.iter_mut().find(|pending| {
            pending.index == current && Some(pending.track.id.as_str()) == current_id
        })
    }

    /// Toggle playback; with nothing loaded, the caller selects
    /// the current (or first) track.
    pub(crate) fn toggle(&mut self, current_id: Option<&str>) -> Transport {
        if self.loaded {
            if let Some(engine) = &self.engine {
                engine.toggle();
            }
            return Transport::Handled;
        }
        // While the selected track's loudness is being
        // measured, toggling pauses or resumes the pending
        // start.
        if let Some(pending) = self.pending_for_current(current_id) {
            pending.start_when_done = !pending.start_when_done;
            return Transport::Handled;
        }
        if self.current.is_some() {
            // Selected but not loaded: its pending start was
            // cancelled and the measurement has since landed.
            Transport::SelectCurrent
        } else {
            Transport::SelectFirst
        }
    }

    /// Resume the loaded track, or re-arm a pending start.
    pub(crate) fn play(&mut self, current_id: Option<&str>) -> Transport {
        if self.loaded {
            if let Some(engine) = &self.engine {
                engine.play();
            }
            Transport::Handled
        } else if let Some(pending) = self.pending_for_current(current_id) {
            pending.start_when_done = true;
            Transport::Handled
        } else if self.current.is_some() {
            Transport::SelectCurrent
        } else {
            Transport::Handled
        }
    }

    /// Pause the loaded track, or cancel a pending start.
    pub(crate) fn pause(&mut self, current_id: Option<&str>) {
        if self.loaded {
            if let Some(engine) = &self.engine {
                engine.pause();
            }
        } else if let Some(pending) = self.pending_for_current(current_id) {
            pending.start_when_done = false;
        }
    }

    /// Stop the loaded track, or cancel a pending start.
    pub(crate) fn stop(&mut self, current_id: Option<&str>) {
        if self.loaded {
            if let Some(engine) = &self.engine {
                engine.stop();
            }
        } else if let Some(pending) = self.pending_for_current(current_id) {
            pending.start_when_done = false;
        }
    }

    /// Apply a volume to the playing track without persisting
    /// it (the live half of a slider drag).
    pub(crate) fn apply_volume(&self, volume: Volume) {
        if self.loaded
            && let Some(engine) = &self.engine
        {
            engine.set_volume(volume.as_rate() * self.normalization_gain);
        }
    }

    pub(crate) fn set_muted(&mut self, muted: bool, volume: Volume) {
        self.muted = muted;
        if self.loaded
            && let Some(engine) = &self.engine
        {
            let gain = if muted {
                0.0
            } else {
                volume.as_rate() * self.normalization_gain
            };
            engine.set_volume(gain);
        }
    }

    /// Apply a pitch to the engine only (a slider drag in
    /// progress); it takes effect live at the output.
    pub(crate) fn apply_pitch(&self, pitch: Pitch) {
        if self.loaded
            && let Some(engine) = &self.engine
        {
            engine.set_rate(pitch.as_rate());
        }
    }

    pub(crate) fn seek_to(&self, seconds: f64) {
        if self.loaded
            && let Some(engine) = &self.engine
        {
            engine.seek_to(seconds);
        }
    }

    pub(crate) fn seek_by(&self, delta: f64) {
        if self.loaded {
            self.seek_to(self.position() + delta);
        }
    }

    pub(crate) fn position(&self) -> f64 {
        if self.loaded {
            self.engine.as_ref().map_or(0.0, Engine::position)
        } else {
            0.0
        }
    }

    pub(crate) fn duration(&self, current: Option<&Track>) -> f64 {
        if self.loaded {
            self.engine.as_ref().map_or(0.0, Engine::duration)
        } else {
            current.map_or(0.0, Track::duration_secs)
        }
    }

    /// The playback state as presented: a track whose loudness
    /// measurement is still running already counts as playing
    /// (or paused, when its pending start was cancelled), so
    /// the transport display does not flicker through a stopped
    /// state for the few hundred milliseconds measurement
    /// takes.
    pub(crate) fn playback_state(&self, current_id: Option<&str>) -> Option<PlaybackState> {
        if self.loaded {
            return self.engine.as_ref().map(Engine::state);
        }
        let current = self.current?;
        // As in `pending_for_current`, the index alone is not
        // enough after a library replacement.
        self.pending_measurements
            .iter()
            .find(|pending| {
                pending.index == current && Some(pending.track.id.as_str()) == current_id
            })
            .map(|pending| {
                if pending.start_when_done {
                    PlaybackState::Playing
                } else {
                    PlaybackState::Paused
                }
            })
    }

    pub(crate) fn is_playing(&self, current_id: Option<&str>) -> bool {
        self.playback_state(current_id) == Some(PlaybackState::Playing)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use loop_nest_core::TrackMetadata;

    use super::*;

    fn pending(id: &str, start_when_done: bool) -> PendingMeasurement {
        let (_sender, receiver) = channel();
        PendingMeasurement {
            track: Track {
                id: id.to_owned(),
                path: PathBuf::new(),
                metadata: TrackMetadata {
                    title: None,
                    artist: None,
                    album: None,
                },
                samples: 0,
                sample_rate: 0,
                channels: 0,
                loop_region: None,
            },
            index: 0,
            start_when_done,
            receiver,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    #[test]
    fn playback_state_ignores_a_pending_measurement_for_another_track() {
        // After a library replacement, the same index can hold a
        // different track; a measurement left over from the old
        // library must not decide the presented state.
        let mut playback = Playback::new();
        playback.current = Some(0);
        playback
            .pending_measurements
            .push(pending("old-track", false));
        assert_eq!(playback.playback_state(Some("new-track")), None);
        assert_eq!(
            playback.playback_state(Some("old-track")),
            Some(PlaybackState::Paused)
        );
    }
}
