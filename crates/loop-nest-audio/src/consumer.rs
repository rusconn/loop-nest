use std::{
    collections::VecDeque,
    sync::{Arc, atomic::Ordering},
};

use loop_nest_core::Resampling;
use rubato::{Adjustable, Resampler};

use crate::{
    player::{MAX_GAIN, Shared},
    producer::Chunk,
};

const HISTORY_FRAMES: usize = 8192;
/// Max source frames of priming input used when the resampler
/// (re)starts at a position.
const PRIME_FRAMES: usize = 2048;
/// Source frames per resampler process call.
const RESAMPLER_CHUNK: usize = 1024;

/// A span of resampled output with its own position mapping.
struct Segment {
    samples: Vec<f32>,
    /// Sample offset of the first unconsumed frame.
    pos: usize,
    /// Source position of the first frame in `samples`.
    start_source: f64,
    /// Source frames per output frame for this span.
    step: f64,
}

impl Segment {
    fn frames(&self, channels: usize) -> usize {
        (self.samples.len() - self.pos) / channels.max(1)
    }
}

pub(crate) fn build_resampler(kind: Resampling, ratio: f64, channels: usize) -> rubato::Async<f32> {
    // The ratio changes at runtime (live pitch): allow it to roam
    // a factor of 4 around the construction ratio, which covers
    // the app's whole pitch range from any starting point.
    match kind {
        Resampling::Linear => rubato::Async::<f32>::new_poly(
            ratio,
            4.0,
            rubato::PolynomialDegree::Linear,
            RESAMPLER_CHUNK,
            channels,
            rubato::FixedAsync::Input,
        )
        .expect("construct resampler"),
        Resampling::Sinc => {
            let params = rubato::SincInterpolationParameters {
                sinc_len: 128,
                f_cutoff: Some(0.95),
                oversampling_factor: 128,
                interpolation: rubato::SincInterpolationType::Cubic,
                window: rubato::WindowFunction::BlackmanHarris2,
            };
            rubato::Async::<f32>::new_sinc(
                ratio,
                4.0,
                &params,
                RESAMPLER_CHUNK,
                channels,
                rubato::FixedAsync::Input,
            )
            .expect("construct resampler")
        }
    }
}

/// The consumer half: lives inside the cpal callback (or in the
/// headless driver). It owns the varispeed resampler: the producer
/// supplies one continuous source-domain stream (loop wraps
/// included), and the rate is applied here, at the output — the
/// same place the Web version's playbackRate sits. A rate change
/// therefore lands within one output buffer, ramped by the
/// resampler, with no seek and no gap.
///
/// Rate model (varispeed): output frame j of a primed stream
/// corresponds to source position `start + j * step`, where
/// `step = file_rate * rate / device_rate`. At rate 1.0 with the
/// device at the file rate the resampler is bypassed entirely and
/// chunks play verbatim (bit-exact). The mode is chosen when a
/// generation starts; leaving the bypass mid-generation primes
/// the resampler from the recent output history, and once
/// resampling, ratio changes (including back to exactly 1.0) ride
/// the resampler's ramp until the next seek re-decides the mode.
///
/// Priming: on every (re)start the resampler is fed the source
/// frames just before the position (the chunk's pre-roll, or the
/// bypass history); that input's output span is discarded, so the
/// first kept frame is the position's. (rubato 5's output includes
/// the filter delay: content fed at input position `p` emerges at
/// output frame `p * ratio + output_delay - 1` — verified by
/// impulse probe — so the delay span is discarded separately and
/// does not advance the source mapping.)
// The bool fields are independent stream-state flags; a state
// enum would scatter the transitions they gate.
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct Consumer {
    shared: Arc<Shared>,
    pub(crate) channels: usize,
    file_rate: u32,
    device_rate: u32,
    total_frames: u64,
    resampling: Resampling,
    /// Chunk being consumed (copied from in bypass mode, staged
    /// into the resampler otherwise) and its consumed sample offset.
    current: Option<(Chunk, usize)>,
    /// Generation currently being rendered.
    active_generation: Option<u64>,
    /// Whether the active generation's first chunk was begun.
    generation_started: bool,
    /// Playhead in source frames (fractional while resampling).
    playhead_f: f64,
    /// Current output gain (f32 bits), ramped toward the shared
    /// target so volume changes do not click.
    gain_bits: u32,
    /// Bypass-mode tail of emitted source frames.
    history: VecDeque<f32>,
    /// Pending output of the previous generation, snapshotted at
    /// a seek to be faded out ahead of the new generation.
    fade_tail: Vec<f32>,
    /// Frames of `fade_tail` already emitted.
    fade_tail_done: usize,
    /// Fade-in progress for the active generation: frames applied
    /// so far, and the fade length in frames (0 = not armed).
    fade_in_done: usize,
    fade_frames: usize,
    /// Whether the previous render call was playing; the seek
    /// fade-out is only armed when playback was actually
    /// sounding (a generation starting from silence fades in
    /// instead).
    was_playing: bool,
    /// Transport gain: 1 while sounding, ramped toward 0 across
    /// a pause (and back on resume) over one fade length, so
    /// stopping never steps the waveform at full scale.
    transport: f32,
    // --- resample pipeline (a `Some` resampler = resample mode) ---
    resampler: Option<rubato::Async<f32>>,
    /// The resampler's current target ratio (output per input).
    cur_ratio: f64,
    /// Source frames staged for the resampler (interleaved).
    stage_in: Vec<f32>,
    stage_in_pos: usize,
    segments: VecDeque<Segment>,
    /// Recycled segment sample buffers, so steady-state
    /// resampling does not allocate per segment.
    segment_pool: Vec<Vec<f32>>,
    /// Scratch buffers for resampler input/output, reused
    /// across pumps instead of allocated per call.
    scratch_in: Vec<f32>,
    scratch_out: Vec<f32>,
    /// Output frames still to discard (resampler priming).
    prime_discard: usize,
    /// Leading output frames that are pure filter delay (they
    /// carry no source content and do not advance `prod_source`).
    /// Counts down as output is appended; `delay_frames` keeps the
    /// per-pipeline total for splice placement.
    delay_discard: usize,
    delay_frames: usize,
    /// Source position of the next output frame to be produced.
    prod_source: f64,
    /// Source frames fed into the resampler since the last reset
    /// (the priming input counts).
    fed_total: f64,
    /// Output frames produced since the last reset (discards count).
    produced_total: f64,
    /// Pending loop splices in the output stream: (output frame
    /// index at which the mapping resets, source position). The
    /// wrap happens in the input stream; tags must follow the output.
    splices: VecDeque<(f64, u64)>,
    /// Source position the next staged input frame should have; a
    /// mismatch at a chunk boundary is a loop splice.
    next_input_source: f64,
    /// Source position where the active generation started (the
    /// last seek target); used to compute the exact output length
    /// when flushing the tail.
    gen_start: f64,
    /// Total kept output frames of this generation (emitted plus
    /// still queued in segments).
    kept_total: usize,
    /// A `last` chunk was reached: drain the resampler tail.
    flushing: bool,
    /// The resampler tail has been flushed into the segments.
    flushed: bool,
}

impl Consumer {
    pub(crate) fn new(
        shared: Arc<Shared>,
        channels: usize,
        file_rate: u32,
        device_rate: u32,
        total_frames: u64,
        gain: f64,
        resampling: Resampling,
    ) -> Self {
        Self {
            shared,
            channels,
            file_rate,
            device_rate,
            total_frames,
            resampling,
            current: None,
            active_generation: None,
            generation_started: false,
            playhead_f: 0.0,
            gain_bits: (gain.clamp(0.0, MAX_GAIN) as f32).to_bits(),
            history: VecDeque::new(),
            fade_tail: Vec::new(),
            fade_tail_done: 0,
            fade_in_done: 0,
            fade_frames: 0,
            was_playing: false,
            // Nothing has sounded yet: start silent so the
            // first playback fades in like a resume does.
            transport: 0.0,
            resampler: None,
            cur_ratio: 1.0,
            stage_in: Vec::new(),
            stage_in_pos: 0,
            segments: VecDeque::new(),
            segment_pool: Vec::with_capacity(8),
            scratch_in: Vec::new(),
            scratch_out: Vec::new(),
            prime_discard: 0,
            delay_discard: 0,
            delay_frames: 0,
            prod_source: 0.0,
            fed_total: 0.0,
            produced_total: 0.0,
            splices: VecDeque::new(),
            next_input_source: 0.0,
            gen_start: 0.0,
            kept_total: 0,
            flushing: false,
            flushed: false,
        }
    }

    /// Source frames advanced per output frame at the current rate.
    fn target_step(&self) -> f64 {
        f64::from(self.file_rate) * self.shared.rate() / f64::from(self.device_rate)
    }

    /// Drop everything in flight when the generation moved (a
    /// seek or the start). The new generation's first chunk
    /// re-primes the pipeline from its own pre-roll when popped.
    fn sync_generation(&mut self) {
        let generation = self.shared.generation.load(Ordering::Relaxed);
        if self.active_generation != Some(generation) {
            // A new generation may be a new track: adopt its
            // source parameters before anything reads them.
            self.file_rate = self.shared.file_rate.load(Ordering::Relaxed);
            self.total_frames = self.shared.total_frames.load(Ordering::Relaxed);
            if self.was_playing && self.generation_started {
                self.arm_seek_fade();
            } else if self.shared.switch_fade.load(Ordering::Relaxed) {
                // A track switch from silence still gets the
                // long fade-in: the new track's head may start
                // loud, and its resampler starts cold (no
                // pre-roll exists before frame 0).
                self.fade_tail.clear();
                self.fade_tail_done = 0;
                self.fade_frames = self.switch_fade_len();
                self.fade_in_done = 0;
            } else {
                // A generation that starts from silence (playback
                // start, a paused seek) has nothing to fade out,
                // but it still fades in: a track that starts loud
                // must not step from zero to full scale at once.
                self.fade_tail.clear();
                self.fade_tail_done = 0;
                self.fade_frames = self.fade_len();
                self.fade_in_done = 0;
            }
            self.current = None;
            for segment in self.segments.drain(..) {
                if self.segment_pool.len() < 8 {
                    self.segment_pool.push(segment.samples);
                }
            }
            self.stage_in.clear();
            self.stage_in_pos = 0;
            self.flushing = false;
            self.flushed = false;
            self.resampler = None;
            self.active_generation = Some(generation);
            self.generation_started = false;
        }
    }

    pub(crate) fn render(&mut self, out: &mut [f32]) {
        let mut written = 0usize;
        let playing = self.shared.playing.load(Ordering::Relaxed);
        if !playing && self.transport == 0.0 {
            // Silent: snap the output gain to its target instead
            // of ramping, so a volume or mute change made while
            // paused does not leak sound on resume.
            self.gain_bits = self.shared.gain_bits.load(Ordering::Relaxed);
        }
        if playing || self.transport > 0.0 {
            // Only adopt a new generation while playing: syncing
            // during the pause fade-out would start rendering
            // the new track into the fading tail and consume
            // its fade-in before playback actually begins,
            // which made track heads sound unstable.
            if playing {
                self.sync_generation();
            }
            // While the transport fade is running out, render
            // only the frames the fade still needs; the playhead
            // must not run ahead into the silence after it.
            let limit = if playing {
                out.len()
            } else {
                let frames = (self.transport * self.fade_len() as f32).ceil() as usize;
                (frames * self.channels.max(1)).min(out.len())
            };
            written = self.emit_fade_tail(&mut out[..limit]);
            if self.current.is_none() {
                self.pop_next();
            }
            if self.generation_started {
                self.apply_rate_change();
                let n = if self.resampler.is_some() {
                    self.render_resampled(&mut out[written..limit])
                } else {
                    self.render_bypass(&mut out[written..limit])
                };
                self.apply_fade_in(&mut out[written..written + n]);
                written += n;
            }
        }
        for sample in &mut out[written..] {
            *sample = 0.0;
        }
        if written == 0 && !playing {
            // Nothing was emitted, so the output is already
            // silent and there is nothing to fade.
            self.transport = 0.0;
        } else {
            self.apply_transport_fade(&mut out[..written], playing);
        }
        self.shared
            .transport_bits
            .store(self.transport.to_bits(), Ordering::Relaxed);
        self.was_playing = playing;
    }

    /// Ramp the transport gain toward 1 while playing and toward
    /// 0 while paused, over one fade length. The gain only ever
    /// holds values stepped toward the two exact targets, so the
    /// comparisons against them are exact.
    #[allow(clippy::float_cmp)]
    fn apply_transport_fade(&mut self, samples: &mut [f32], playing: bool) {
        let target: f32 = if playing { 1.0 } else { 0.0 };
        if self.transport == target {
            return;
        }
        let channels = self.channels.max(1);
        let step = 1.0 / self.fade_len().max(1) as f32;
        for frame in samples.chunks_mut(channels) {
            if self.transport < target {
                self.transport = (self.transport + step).min(target);
            } else {
                self.transport = (self.transport - step).max(target);
            }
            for sample in frame {
                *sample *= self.transport;
            }
        }
    }

    /// Crossfade length for a track switch (10 ms), in
    /// output frames.
    fn switch_fade_len(&self) -> usize {
        (self.device_rate as usize * 10) / 1000
    }

    /// Fade length in output frames (5 ms, the usual
    /// click-avoidance length; shorter left low notes
    /// thumping at cuts).
    fn fade_len(&self) -> usize {
        (self.device_rate as usize * 5) / 1000
    }

    /// Snapshot up to one fade length of the previous
    /// generation's pending output and arm the fade-out / fade-in
    /// pair for the switch `sync_generation` is making.
    fn arm_seek_fade(&mut self) {
        let channels = self.channels.max(1);
        // A track switch crossfades longer than a seek: the
        // two sides are unrelated waveforms, and the new
        // track's resampler starts cold at its head.
        let frames = if self.shared.switch_fade.load(Ordering::Relaxed) {
            self.switch_fade_len()
        } else {
            self.fade_len()
        };
        self.fade_tail.clear();
        self.fade_tail_done = 0;
        if self.resampler.is_some() {
            let mut left = frames;
            for seg in &self.segments {
                if left == 0 {
                    break;
                }
                let take = seg.frames(channels).min(left);
                self.fade_tail
                    .extend_from_slice(&seg.samples[seg.pos..seg.pos + take * channels]);
                left -= take;
            }
        } else if let Some((chunk, offset)) = &self.current {
            let avail = (chunk.samples.len() - *offset) / channels;
            let take = avail.min(frames);
            self.fade_tail
                .extend_from_slice(&chunk.samples[*offset..*offset + take * channels]);
        }
        self.fade_frames = frames;
        self.fade_in_done = 0;
    }

    /// Emit the armed fade-out tail (the previous generation's
    /// last frames, ramped to zero) at the head of `out`.
    fn emit_fade_tail(&mut self, out: &mut [f32]) -> usize {
        let channels = self.channels.max(1);
        let total = self.fade_tail.len() / channels;
        let fade = self.fade_frames.max(1) as f32;
        let mut written = 0usize;
        while self.fade_tail_done < total && written + channels <= out.len() {
            let done = self.fade_tail_done;
            let n = (total - done).min((out.len() - written) / channels);
            let span = &mut out[written..written + n * channels];
            span.copy_from_slice(&self.fade_tail[done * channels..(done + n) * channels]);
            let target = self.shared.gain_bits.load(Ordering::Relaxed);
            apply_gain(&mut self.gain_bits, channels, span, target);
            for (j, frame) in span.chunks_mut(channels).enumerate() {
                let m = 1.0 - (done + j + 1) as f32 / fade;
                for sample in frame {
                    *sample *= m;
                }
            }
            self.fade_tail_done += n;
            written += n * channels;
        }
        if self.fade_tail_done >= total {
            self.fade_tail.clear();
            self.fade_tail_done = 0;
        }
        written
    }

    /// Apply the armed fade-in ramp to the first frames of the
    /// active generation's output in `samples`.
    fn apply_fade_in(&mut self, samples: &mut [f32]) {
        if self.fade_in_done >= self.fade_frames {
            return;
        }
        let channels = self.channels.max(1);
        let total = self.fade_frames.max(1) as f32;
        for (j, frame) in samples.chunks_mut(channels).enumerate() {
            let idx = self.fade_in_done + j;
            if idx >= self.fade_frames {
                break;
            }
            let m = (idx + 1) as f32 / total;
            for sample in frame {
                *sample *= m;
            }
        }
        self.fade_in_done = (self.fade_in_done + samples.len() / channels).min(self.fade_frames);
    }

    /// React to a rate change within the active generation: ride
    /// the resampler's ramp, or leave the bypass (primed from the
    /// output history). Switching back to the bypass never happens
    /// mid-generation; the mode is re-decided at the next seek.
    // The rate is a discrete setting, never a measured value, so
    // the exact comparison against 1.0 is the correct test.
    #[allow(clippy::float_cmp)]
    fn apply_rate_change(&mut self) {
        let step = self.target_step();
        if let Some(resampler) = &mut self.resampler {
            let ratio = 1.0 / step;
            if (ratio - self.cur_ratio).abs() > 1e-12 {
                match resampler.set_resample_ratio(ratio, true) {
                    Ok(()) => self.cur_ratio = ratio,
                    // Beyond the roam range around the construction
                    // ratio: rebuild at the new ratio, primed from
                    // whatever input is still staged. (The app's
                    // pitch range never reaches this.)
                    Err(_) => self.rebuild_resampler(ratio),
                }
            }
        } else if step != 1.0 {
            self.enter_resample(1.0 / step);
        }
    }

    /// Start the resampler at the current playhead, primed from
    /// the bypass history (the source frames just emitted).
    fn enter_resample(&mut self, ratio: f64) {
        let generation = self.active_generation.expect("active generation");
        let resampler = self.take_spare_any(generation, ratio);
        self.delay_frames = resampler.output_delay().saturating_sub(1);
        self.delay_discard = self.delay_frames;
        let history_frames = self.history.len() / self.channels;
        let prime_frames = history_frames.min(PRIME_FRAMES);
        let skip = (history_frames - prime_frames) * self.channels;
        self.stage_in.clear();
        self.stage_in_pos = 0;
        self.stage_in
            .extend(self.history.iter().skip(skip).copied());
        self.history.clear();
        self.reset_mapping(self.playhead_f - prime_frames as f64, prime_frames, ratio);
        self.next_input_source = self.playhead_f;
        self.cur_ratio = ratio;
        self.resampler = Some(resampler);
    }

    /// Rebuild the resampler at a new ratio mid-generation (the
    /// out-of-roam-range fallback of `apply_rate_change`). The
    /// staged input carries over; the filter restarts cold, which
    /// costs a few milliseconds of transient at the switch.
    fn rebuild_resampler(&mut self, ratio: f64) {
        let staged = self.stage_frames();
        let staged_samples: Vec<f32> = self.stage_in[self.stage_in_pos..].to_vec();
        let resampler = build_resampler(self.resampling, ratio, self.channels);
        self.delay_frames = resampler.output_delay().saturating_sub(1);
        self.delay_discard = self.delay_frames;
        self.segments.clear();
        self.splices.clear();
        self.stage_in = staged_samples;
        self.stage_in_pos = 0;
        // The staged input starts at the playhead's source
        // position minus what the segments still held; the mapping
        // restarts from the next unproduced source frame.
        let start = self.next_input_source - staged as f64;
        self.reset_mapping(start, 0, ratio);
        self.cur_ratio = ratio;
        self.resampler = Some(resampler);
    }

    /// Reset the output-mapping bookkeeping for a pipeline whose
    /// first kept output frame must be source position
    /// `prod_source + prime_frames`. `prime_frames` of input before
    /// that position are already (or will be) staged.
    fn reset_mapping(&mut self, prod_source: f64, prime_frames: usize, ratio: f64) {
        self.prime_discard = (prime_frames as f64 * ratio).round() as usize;
        self.prod_source = prod_source;
        self.fed_total = 0.0;
        self.produced_total = 0.0;
        self.splices.clear();
        self.segments.clear();
        self.kept_total = 0;
    }

    /// Take the worker's pre-built resampler for this generation
    /// when its ratio still matches; build one otherwise.
    // The ratio is a cache key here: the worker computed it from
    // the same inputs, so bit equality is the correct test.
    #[allow(clippy::float_cmp)]
    fn take_spare(&mut self, generation: u64, ratio: f64) -> rubato::Async<f32> {
        let mut spare = self.shared.spare.lock().expect("spare lock");
        let usable = matches!(
            &*spare,
            Some((spare_gen, bits, _)) if *spare_gen == generation && f64::from_bits(*bits) == ratio
        );
        if usable {
            return spare.take().expect("spare present").2;
        }
        *spare = None;
        drop(spare);
        build_resampler(self.resampling, ratio, self.channels)
    }

    /// Adopt the worker's pre-built resampler for this generation
    /// whatever ratio it was built at, re-aiming it at `ratio`:
    /// the construction roam (a factor of 4) covers the app's
    /// whole pitch range from any starting ratio. Builds one when
    /// no spare is waiting (the headless driver builds its own
    /// spares; a rate changed between the build and now can also
    /// leave the slot empty or stale).
    fn take_spare_any(&mut self, generation: u64, ratio: f64) -> rubato::Async<f32> {
        let spare = {
            let mut slot = self.shared.spare.lock().expect("spare lock");
            match &*slot {
                Some((spare_gen, _, _)) if *spare_gen == generation => {
                    slot.take().map(|(_, _, resampler)| resampler)
                }
                _ => {
                    *slot = None;
                    None
                }
            }
        };
        let Some(mut resampler) = spare else {
            return build_resampler(self.resampling, ratio, self.channels);
        };
        if resampler.set_resample_ratio(ratio, false).is_err() {
            return build_resampler(self.resampling, ratio, self.channels);
        }
        resampler
    }

    /// Begin the active generation at its first chunk: fix the
    /// playhead at the chunk's tag, choose the mode by the current
    /// rate, and (when resampling) prime the pipeline from the
    /// chunk's pre-roll.
    fn begin_generation(&mut self, chunk: &Chunk) {
        // A new generation can bring a different gain (a new
        // track's volume x normalization, which can differ
        // from the previous track's by a large factor). Snap
        // to it under the generation's fade-in instead of
        // ramping: the ramp's time constant would otherwise
        // amplify (or bury) the head. Snapping here, not at
        // the generation sync, keeps the previous
        // generation's fade-out tail at its own gain.
        self.gain_bits = self.shared.gain_bits.load(Ordering::Relaxed);
        self.generation_started = true;
        self.gen_start = chunk.start_frame as f64;
        self.playhead_f = chunk.start_frame as f64;
        self.shared
            .playhead
            .store(chunk.start_frame, Ordering::Relaxed);
        self.kept_total = 0;
        self.flushing = false;
        self.flushed = false;
        // Exact comparison: see apply_rate_change.
        #[allow(clippy::float_cmp)]
        let bypass = self.target_step() == 1.0;
        if bypass {
            self.resampler = None;
            return;
        }
        let ratio = 1.0 / self.target_step();
        let resampler = self.take_spare(chunk.generation, ratio);
        self.delay_frames = resampler.output_delay().saturating_sub(1);
        self.delay_discard = self.delay_frames;
        self.stage_in.clear();
        self.stage_in_pos = 0;
        // At the very head of a track there is no pre-roll;
        // prime with silence instead, so the resampler's
        // filter settles before the first real frame instead
        // of ringing on it.
        let prime_frames = if chunk.prime.is_empty() && chunk.start_frame == 0 {
            self.stage_in.resize(PRIME_FRAMES * self.channels, 0.0);
            PRIME_FRAMES
        } else {
            self.stage_in.extend_from_slice(&chunk.prime);
            chunk.prime.len() / self.channels
        };
        self.reset_mapping(
            chunk.start_frame as f64 - prime_frames as f64,
            prime_frames,
            ratio,
        );
        self.next_input_source = chunk.start_frame as f64;
        self.cur_ratio = ratio;
        self.resampler = Some(resampler);
    }

    /// Pop the next chunk of the active generation into `current`.
    /// Stale chunks are dropped; a `last` chunk ends the stream
    /// (bypass) or starts the tail flush (resampling). Returns
    /// whether a chunk was popped.
    fn pop_next(&mut self) -> bool {
        // The output callback can run before the first
        // generation is adopted (the stream starts before
        // playback does); there is nothing to pop yet.
        let Some(generation) = self.active_generation else {
            return false;
        };
        loop {
            let chunk = {
                let mut queue = self.shared.queue.lock().expect("queue lock");
                queue.pop_front()
            };
            let Some(chunk) = chunk else {
                return false;
            };
            let frames = chunk.samples.len() / self.channels.max(1);
            self.shared
                .queued_frames
                .fetch_sub(frames, Ordering::Relaxed);
            if chunk.generation != generation {
                continue; // Stale: drop without playing.
            }
            self.shared
                .seen_generation
                .store(chunk.generation, Ordering::Relaxed);
            if !self.generation_started {
                self.begin_generation(&chunk);
            }
            if chunk.last {
                if self.resampler.is_some() {
                    self.flushing = true;
                } else {
                    self.shared.ended.store(true, Ordering::Relaxed);
                    self.shared.playing.store(false, Ordering::Relaxed);
                }
                return false;
            }
            if self.resampler.is_none() {
                // Bypass: the tag is authoritative — the playhead
                // restarts from the chunk's declared position (this
                // is what makes loop wraps land exactly).
                self.playhead_f = chunk.start_frame as f64;
                self.shared
                    .playhead
                    .store(chunk.start_frame, Ordering::Relaxed);
            }
            self.current = Some((chunk, 0));
            return true;
        }
    }

    fn render_bypass(&mut self, out: &mut [f32]) -> usize {
        let mut written = 0usize;
        while written < out.len() {
            if self.current.is_none() && !self.pop_next() {
                break;
            }
            let (chunk, offset) = self.current.as_mut().expect("current chunk");
            let avail = chunk.samples.len() - *offset;
            if avail == 0 {
                self.current = None;
                continue;
            }
            let n = avail.min(out.len() - written);
            out[written..written + n].copy_from_slice(&chunk.samples[*offset..*offset + n]);
            push_history(
                &mut self.history,
                self.channels,
                &chunk.samples[*offset..*offset + n],
            );
            let target = self.shared.gain_bits.load(Ordering::Relaxed);
            apply_gain(
                &mut self.gain_bits,
                self.channels,
                &mut out[written..written + n],
                target,
            );
            *offset += n;
            written += n;
            self.playhead_f += (n / self.channels) as f64;
            self.shared
                .playhead
                .store(self.playhead_f.round().max(0.0) as u64, Ordering::Relaxed);
            if *offset >= chunk.samples.len() {
                self.current = None;
            }
        }
        written
    }

    fn stage_frames(&self) -> usize {
        (self.stage_in.len() - self.stage_in_pos) / self.channels.max(1)
    }

    fn segment_frames(&self) -> usize {
        self.segments.iter().map(|s| s.frames(self.channels)).sum()
    }

    /// Make progress toward having output to emit: run the
    /// resampler, flush its tail, or stage more input. False when
    /// no progress is possible right now.
    fn produce_step(&mut self) -> bool {
        if self.pump_once() {
            return true;
        }
        if self.flushing {
            return self.flush_once();
        }
        self.stage_input()
    }

    /// Stage the current chunk's remaining samples as resampler
    /// input, recording a loop splice where a chunk boundary
    /// breaks the source mapping's continuity.
    fn stage_input(&mut self) -> bool {
        if self.flushing {
            return false;
        }
        loop {
            if self.current.is_none() && !self.pop_next() {
                return false;
            }
            if self.flushing {
                return false; // pop_next reached the last chunk.
            }
            let (start_frame, offset, len) = {
                let (chunk, offset) = self.current.as_ref().expect("current chunk");
                (chunk.start_frame, *offset, chunk.samples.len())
            };
            if offset >= len {
                self.current = None;
                continue;
            }
            if offset == 0 {
                let start = start_frame as f64;
                if (start - self.next_input_source).abs() > 0.5 {
                    let input_index = self.fed_total + self.stage_frames() as f64;
                    let output_index = input_index * self.cur_ratio + self.delay_frames as f64;
                    self.splices.push_back((output_index, start_frame));
                }
                self.next_input_source = start;
            }
            let n = len - offset;
            {
                let (chunk, offset) = self.current.as_mut().expect("current chunk");
                self.stage_in
                    .extend_from_slice(&chunk.samples[*offset..*offset + n]);
                *offset += n;
            }
            self.next_input_source += (n / self.channels) as f64;
            return true;
        }
    }

    /// Run the resampler over staged input while a full input chunk
    /// is available, appending kept output as a segment.
    fn pump_once(&mut self) -> bool {
        let Some(resampler) = &self.resampler else {
            return false;
        };
        let need = resampler.input_frames_next();
        if self.stage_frames() < need {
            return false;
        }
        let channels = self.channels;
        let mut outbuf = std::mem::take(&mut self.scratch_out);
        let produced = {
            let resampler = self.resampler.as_mut().expect("resampler");
            let input = rubato::audioadapter_buffers::direct::InterleavedSlice::new(
                &self.stage_in[self.stage_in_pos..self.stage_in_pos + need * channels],
                channels,
                need,
            )
            .expect("input view");
            let out_frames = resampler.output_frames_max();
            outbuf.resize(out_frames * channels, 0.0);
            let mut output = rubato::audioadapter_buffers::direct::InterleavedSlice::new_mut(
                &mut outbuf,
                channels,
                out_frames,
            )
            .expect("output view");
            if let Ok((_consumed, produced)) =
                resampler.process_into_buffer(&input, &mut output, None)
            {
                produced
            } else {
                self.scratch_out = outbuf;
                return false;
            }
        };
        self.stage_in_pos += need * channels;
        self.fed_total += need as f64;
        self.append_output(&outbuf, produced);
        self.scratch_out = outbuf;
        // Compact the staging buffer: drop the consumed prefix so
        // the Vec cannot grow by one staged take per cycle forever.
        if self.stage_in_pos > 0 {
            self.stage_in.drain(..self.stage_in_pos);
            self.stage_in_pos = 0;
        }
        true
    }

    /// Append produced interleaved output to the segment queue,
    /// splitting at pending loop splices: a splice resets the
    /// source mapping to the wrap target at exactly the output
    /// frame where the wrapped audio emerges from the resampler.
    fn append_output(&mut self, interleaved: &[f32], produced: usize) {
        let mut offset = 0usize;
        while offset < produced {
            if let Some(&(at, start)) = self.splices.front() {
                let frames_to_splice = (at - self.produced_total).round() as i64;
                if frames_to_splice <= 0 {
                    self.splices.pop_front();
                    self.prod_source = start as f64;
                    continue;
                }
                let n = (frames_to_splice as usize).min(produced - offset);
                self.append_span(interleaved, offset, n);
                offset += n;
            } else {
                self.append_span(interleaved, offset, produced - offset);
                offset = produced;
            }
        }
    }

    /// Append `n` produced frames starting at interleaved frame
    /// `offset`, applying the priming discard and advancing the
    /// source position.
    fn append_span(&mut self, interleaved: &[f32], offset: usize, n: usize) {
        let channels = self.channels;
        let step = 1.0 / self.cur_ratio;
        self.produced_total += n as f64;
        // The leading filter-delay span carries no content: drop
        // it without advancing the source mapping.
        let delay_skip = self.delay_discard.min(n);
        self.delay_discard -= delay_skip;
        let rest = n - delay_skip;
        let skip = self.prime_discard.min(rest);
        self.prime_discard -= skip;
        self.prod_source += skip as f64 * step;
        let keep = rest - skip;
        if keep == 0 {
            return;
        }
        let start = self.prod_source;
        let from = (offset + delay_skip + skip) * channels;
        let mut samples = self.segment_pool.pop().unwrap_or_default();
        samples.clear();
        samples.extend_from_slice(&interleaved[from..from + keep * channels]);
        self.prod_source += keep as f64 * step;
        self.kept_total += keep;
        self.segments.push_back(Segment {
            samples,
            pos: 0,
            start_source: start,
            step,
        });
    }

    /// Flush the resampler tail (end of a non-looping stream).
    /// rubato 5 has no end-of-stream signal: partial calls feed
    /// the staged remainder (then silence) and the withheld tail
    /// emerges. Production is driven by the kept-frame target —
    /// the stream's exact output length — and any overshoot is
    /// trimmed afterwards. One partial call per invocation.
    fn flush_once(&mut self) -> bool {
        if self.flushed {
            return false;
        }
        let expected_kept = ((self.total_frames as f64 - self.gen_start) * self.cur_ratio)
            .round()
            .max(0.0) as usize;
        if self.kept_total >= expected_kept {
            self.flushed = true;
            let emitted = self.kept_total - self.segment_frames();
            self.trim_segments(expected_kept.saturating_sub(emitted));
            return false;
        }
        let channels = self.channels;
        let staged = self.stage_frames();
        let mut inbuf = std::mem::take(&mut self.scratch_in);
        let mut outbuf = std::mem::take(&mut self.scratch_out);
        let produced = {
            let Some(resampler) = self.resampler.as_mut() else {
                self.flushed = true;
                return false;
            };
            // The input buffer must always hold a full chunk;
            // partial_len marks how much of it is real input (the
            // rest is silence padding).
            let need = resampler.input_frames_next();
            inbuf.clear();
            inbuf.resize(need * channels, 0.0);
            if staged > 0 {
                let avail = staged.min(need);
                inbuf[..avail * channels].copy_from_slice(
                    &self.stage_in[self.stage_in_pos..self.stage_in_pos + avail * channels],
                );
            }
            let input =
                rubato::audioadapter_buffers::direct::InterleavedSlice::new(&inbuf, channels, need)
                    .expect("input view");
            let out_frames = resampler.output_frames_max();
            outbuf.resize(out_frames * channels, 0.0);
            let mut output = rubato::audioadapter_buffers::direct::InterleavedSlice::new_mut(
                &mut outbuf,
                channels,
                out_frames,
            )
            .expect("output view");
            let indexing = rubato::Indexing {
                input_offset: 0,
                output_offset: 0,
                partial_len: Some(staged.min(need)),
                active_channels_mask: None,
            };
            let Ok((_consumed, produced)) =
                resampler.process_into_buffer(&input, &mut output, Some(&indexing))
            else {
                self.flushed = true;
                self.scratch_in = inbuf;
                self.scratch_out = outbuf;
                return false;
            };
            produced
        };
        self.scratch_in = inbuf;
        self.stage_in.clear();
        self.stage_in_pos = 0;
        if produced == 0 {
            self.flushed = true;
            self.scratch_out = outbuf;
            return false;
        }
        self.append_output(&outbuf, produced);
        self.scratch_out = outbuf;
        true
    }

    /// Drop kept output beyond `frames` frames, from the back.
    fn trim_segments(&mut self, frames: usize) {
        let channels = self.channels;
        while self.segment_frames() > frames {
            let excess = self.segment_frames() - frames;
            let back = self.segments.back_mut().expect("segment");
            let back_frames = back.frames(channels);
            if back_frames <= excess {
                self.segments.pop_back();
            } else {
                let keep = back_frames - excess;
                back.samples.truncate(back.pos + keep * channels);
            }
        }
    }

    fn render_resampled(&mut self, out: &mut [f32]) -> usize {
        let channels = self.channels.max(1);
        let mut written = 0usize;
        while written < out.len() {
            if self.segment_frames() == 0 {
                if !self.produce_step() {
                    break;
                }
                continue;
            }
            let (n, start_source, step, seg_frames_done) = {
                let seg = self.segments.front_mut().expect("segment available");
                let n = seg.frames(channels).min((out.len() - written) / channels);
                if n == 0 {
                    break;
                }
                out[written..written + n * channels]
                    .copy_from_slice(&seg.samples[seg.pos..seg.pos + n * channels]);
                seg.pos += n * channels;
                (n, seg.start_source, seg.step, seg.pos / channels)
            };
            let target = self.shared.gain_bits.load(Ordering::Relaxed);
            apply_gain(
                &mut self.gain_bits,
                channels,
                &mut out[written..written + n * channels],
                target,
            );
            self.playhead_f = start_source + seg_frames_done as f64 * step;
            self.shared
                .playhead
                .store(self.playhead_f.round().max(0.0) as u64, Ordering::Relaxed);
            written += n * channels;
            if self
                .segments
                .front()
                .is_some_and(|s| s.frames(channels) == 0)
                && let Some(done) = self.segments.pop_front()
                && self.segment_pool.len() < 8
            {
                self.segment_pool.push(done.samples);
            }
        }
        if self.flushing && self.flushed && self.segment_frames() == 0 {
            self.shared.ended.store(true, Ordering::Relaxed);
            self.shared.playing.store(false, Ordering::Relaxed);
        }
        written
    }
}

/// Append emitted source frames to the bypass history, keeping
/// only the most recent [`HISTORY_FRAMES`].
fn push_history(history: &mut VecDeque<f32>, channels: usize, samples: &[f32]) {
    history.extend(samples.iter().copied());
    let cap = HISTORY_FRAMES * channels;
    while history.len() > cap {
        history.pop_front();
    }
}

/// Apply `target_bits`' gain to `samples`, ramping the current
/// gain (kept in `gain_bits`) toward it per frame so changes do
/// not click. A steady gain of 1.0 passes samples through
/// untouched.
fn apply_gain(gain_bits: &mut u32, channels: usize, samples: &mut [f32], target_bits: u32) {
    if *gain_bits == target_bits {
        if target_bits != 1.0f32.to_bits() {
            let gain = f32::from_bits(target_bits);
            for sample in samples {
                *sample *= gain;
            }
        }
        return;
    }
    let target = f32::from_bits(target_bits);
    let mut gain = f32::from_bits(*gain_bits);
    for frame in samples.chunks_mut(channels.max(1)) {
        gain += (target - gain) * 0.001;
        if (target - gain).abs() < 0.0001 {
            gain = target;
        }
        for sample in frame {
            *sample *= gain;
        }
    }
    *gain_bits = gain.to_bits();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_before_first_playback_is_silent() {
        // The output callback can run before playback starts
        // and before any generation is adopted; it must emit
        // silence, not panic.
        let shared = Arc::new(Shared::new(1.0, 1.0, Resampling::Linear));
        let mut consumer = Consumer::new(shared, 2, 0, 48_000, 0, 1.0, Resampling::Linear);
        let mut out = [1.0f32; 64];
        consumer.render(&mut out);
        assert!(out.iter().all(|sample| *sample == 0.0));
    }
}
