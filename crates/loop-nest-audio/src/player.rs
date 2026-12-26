use std::{
    collections::VecDeque,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use loop_nest_core::{PlaybackState, Resampling};

use crate::{
    Error, Result,
    consumer::{Consumer, build_resampler},
    feeder::Feeder,
    probe,
    producer::{Chunk, Producer},
};

/// The largest output gain the facade accepts. Above 1 because
/// loudness normalization can boost quiet tracks (its peak cap
/// keeps the result below full scale).
pub(crate) const MAX_GAIN: f64 = 16.0;

pub(crate) struct Shared {
    pub(crate) queue: Mutex<VecDeque<Chunk>>,
    pub(crate) queued_frames: AtomicUsize,
    /// Current generation; bumped by every facade seek. The consumer
    /// plays only chunks of this generation.
    pub(crate) generation: AtomicU64,
    /// Generation the consumer has most recently started playing.
    pub(crate) seen_generation: AtomicU64,
    /// Playhead in frames, derived from consumed chunk tags (bypass)
    /// or from the resampler's segment mapping (resampled).
    pub(crate) playhead: AtomicU64,
    pub(crate) playing: AtomicBool,
    pub(crate) ended: AtomicBool,
    /// Target output gain (f32 bits), set by the facade; the
    /// consumer ramps its own gain toward it.
    pub(crate) gain_bits: AtomicU32,
    /// The consumer's transport gain (f32 bits), published every
    /// render: 1 while sounding, ramping to 0 across a pause.
    /// The facade waits on it before tearing the stream down.
    pub(crate) transport_bits: AtomicU32,
    /// Current playback rate (f64 bits), set by the facade; the
    /// consumer applies it at the output, so changes are live.
    pub(crate) rate_bits: AtomicU64,
    /// A resampler pre-built by the worker for a generation, so
    /// the consumer does not build one inside the callback:
    /// (generation, ratio bits, resampler). Built even for
    /// generations that start in the bypass, so a live pitch
    /// change out of the bypass can adopt it.
    pub(crate) spare: Mutex<Option<(u64, u64, rubato::Async<f32>)>>,
    /// The resampling kind every resampler of this player is
    /// built with, spares included.
    pub(crate) resampling: Resampling,
    /// Source parameters of the loaded track, adopted by the
    /// consumer when a generation starts.
    /// The next generation is a track switch (load/unload),
    /// not a seek: it gets a longer crossfade.
    pub(crate) switch_fade: AtomicBool,
    pub(crate) file_rate: AtomicU32,
    pub(crate) total_frames: AtomicU64,
}

impl Shared {
    pub(crate) fn new(gain: f64, rate: f64, resampling: Resampling) -> Self {
        Self {
            queue: Mutex::new(VecDeque::new()),
            queued_frames: AtomicUsize::new(0),
            generation: AtomicU64::new(0),
            seen_generation: AtomicU64::new(0),
            playhead: AtomicU64::new(0),
            playing: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            gain_bits: AtomicU32::new((gain.clamp(0.0, MAX_GAIN) as f32).to_bits()),
            transport_bits: AtomicU32::new(0.0f32.to_bits()),
            rate_bits: AtomicU64::new(rate.to_bits()),
            spare: Mutex::new(None),
            resampling,
            switch_fade: AtomicBool::new(false),
            file_rate: AtomicU32::new(0),
            total_frames: AtomicU64::new(0),
        }
    }

    pub(crate) fn rate(&self) -> f64 {
        f64::from_bits(self.rate_bits.load(Ordering::Relaxed))
    }
}

pub(crate) enum Command {
    Load(Box<Producer>, u64),
    Unload(u64),
    Seek(u64, u64),
    Shutdown,
}

/// The audio engine: one output stream kept open for the
/// engine's lifetime, fed by a producer worker whose feeder is
/// swapped per track. Track switches are generation changes
/// inside the one stream — the same mechanism as a seek — so
/// the previous track can never bleed into the next through a
/// second stream's device queue.
pub struct Engine {
    shared: Arc<Shared>,
    cmd_tx: mpsc::Sender<Command>,
    worker: Option<thread::JoinHandle<()>>,
    /// Keeps the output stream alive.
    _stream: cpal::Stream,
    /// Last seek target, reported as the position while the consumer
    /// has not caught up with the current generation yet.
    pending_target: AtomicU64,
    device_sample_rate: u32,
}

fn shutdown_worker(cmd_tx: &mpsc::Sender<Command>, worker: &mut Option<thread::JoinHandle<()>>) {
    let _ = cmd_tx.send(Command::Shutdown);
    if let Some(worker) = worker.take() {
        let _ = worker.join();
    }
}

impl Engine {
    /// Open the output stream (stereo, at the device's rate)
    /// and start the producer worker idle.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Output`] if no output device is
    /// available or the stream cannot be created or started.
    pub fn new(resampling: Resampling) -> Result<Engine> {
        let shared = Arc::new(Shared::new(1.0, 1.0, resampling));
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| Error::Output("no default output device".into()))?;
        let (config, device_sample_rate) = pick_output_config(&device, 2)?;

        let (cmd_tx, cmd_rx) = mpsc::channel::<Command>();
        let worker_shared = shared.clone();
        let mut worker = Some(thread::spawn(move || {
            worker_loop(cmd_rx, worker_shared, device_sample_rate);
        }));

        let mut consumer = Consumer::new(
            shared.clone(),
            config.channels as usize,
            0,
            device_sample_rate,
            0,
            1.0,
            resampling,
        );
        consumer.prewarm();

        let out_channels = config.channels as usize;
        let stream = match device.build_output_stream(
            config,
            move |data: &mut [f32], _info| {
                debug_assert_eq!(out_channels, consumer.channels);
                consumer.render(data);
            },
            |err| eprintln!("output stream error: {err}"),
            None,
        ) {
            Ok(stream) => stream,
            Err(e) => {
                shutdown_worker(&cmd_tx, &mut worker);
                return Err(Error::Output(e.to_string()));
            }
        };
        if let Err(e) = stream.play() {
            shutdown_worker(&cmd_tx, &mut worker);
            return Err(Error::Output(e.to_string()));
        }

        Ok(Engine {
            shared,
            cmd_tx,
            worker,
            _stream: stream,
            pending_target: AtomicU64::new(0),
            device_sample_rate,
        })
    }

    /// Load a file and start playing it, replacing whatever
    /// was loaded. The previous track fades out inside the
    /// same stream as the new one fades in.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`]/[`Error::Format`]/[`Error::Decode`]
    /// from probing and opening the file. On error the
    /// previously loaded track is left as it was.
    pub fn load_and_play(
        &self,
        path: &Path,
        region: Option<(u64, Option<u64>)>,
        rate: f64,
        gain: f64,
    ) -> Result<()> {
        let (params, track_id, _info) = probe::probe_track(path)?;
        let feeder = Feeder::open(path, &params, track_id)?;
        let total_frames = feeder.total_frames();
        let sample_rate = feeder.sample_rate();
        if sample_rate == 0 {
            return Err(Error::Format("unknown sample rate".into()));
        }
        let mut producer = Producer::new(feeder);
        producer.set_region(region);

        self.set_volume(gain);
        self.set_rate(rate);
        self.shared.file_rate.store(sample_rate, Ordering::Relaxed);
        self.shared
            .total_frames
            .store(total_frames, Ordering::Relaxed);
        self.pending_target.store(0, Ordering::Relaxed);
        self.shared.playhead.store(0, Ordering::Relaxed);
        self.shared.ended.store(false, Ordering::Relaxed);
        self.shared.switch_fade.store(true, Ordering::Relaxed);
        let generation = self.shared.generation.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self
            .cmd_tx
            .send(Command::Load(Box::new(producer), generation));
        self.shared.playing.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Unload the current track: playback fades to silence
    /// and the worker drops the feeder.
    pub fn unload(&self) {
        self.shared.playing.store(false, Ordering::Relaxed);
        self.shared.switch_fade.store(true, Ordering::Relaxed);
        let generation = self.shared.generation.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self.cmd_tx.send(Command::Unload(generation));
    }

    /// Set the output gain; the consumer ramps to it. Gains above
    /// 1 are accepted for loudness normalization boosts.
    pub fn set_volume(&self, gain: f64) {
        self.shared.gain_bits.store(
            (gain.clamp(0.0, MAX_GAIN) as f32).to_bits(),
            Ordering::Relaxed,
        );
    }

    pub fn play(&self) {
        if self.shared.ended.load(Ordering::Relaxed) {
            self.seek_to(0.0);
        }
        self.shared.playing.store(true, Ordering::Relaxed);
    }

    pub fn pause(&self) {
        self.shared.playing.store(false, Ordering::Relaxed);
    }

    pub fn toggle(&self) {
        if self.shared.playing.load(Ordering::Relaxed) {
            self.pause();
        } else {
            self.play();
        }
    }

    pub fn stop(&self) {
        self.pause();
        self.seek_to(0.0);
    }

    pub fn seek_to(&self, seconds: f64) {
        let frames = (seconds * f64::from(self.sample_rate())) as u64;
        self.seek_to_frames(frames);
    }

    pub fn seek_to_frames(&self, frames: u64) {
        let frames = frames.min(self.shared.total_frames.load(Ordering::Relaxed));
        self.shared.switch_fade.store(false, Ordering::Relaxed);
        let generation = self.shared.generation.fetch_add(1, Ordering::Relaxed) + 1;
        self.pending_target.store(frames, Ordering::Relaxed);
        self.shared.ended.store(false, Ordering::Relaxed);
        let _ = self.cmd_tx.send(Command::Seek(frames, generation));
    }

    pub fn rate(&self) -> f64 {
        self.shared.rate()
    }

    /// Change the playback rate (varispeed). The consumer applies
    /// it at the output with the resampler's ramp, so the change
    /// is live: it lands within one output buffer, with no seek,
    /// no gap and no click.
    pub fn set_rate(&self, rate: f64) {
        self.shared
            .rate_bits
            .store(rate.clamp(0.25, 4.0).to_bits(), Ordering::Relaxed);
    }

    /// Position in seconds. While the consumer has not yet reached
    /// the current generation (a seek is still filling), this is the
    /// seek target; afterwards it is the playhead.
    pub fn position(&self) -> f64 {
        let generation = self.shared.generation.load(Ordering::Relaxed);
        let seen = self.shared.seen_generation.load(Ordering::Relaxed);
        let frames = if seen < generation {
            self.pending_target.load(Ordering::Relaxed)
        } else {
            self.shared.playhead.load(Ordering::Relaxed)
        };
        frames as f64 / f64::from(self.sample_rate().max(1))
    }

    pub fn state(&self) -> PlaybackState {
        if self.shared.ended.load(Ordering::Relaxed) {
            PlaybackState::Stopped
        } else if self.shared.playing.load(Ordering::Relaxed) {
            PlaybackState::Playing
        } else {
            PlaybackState::Paused
        }
    }

    pub fn duration(&self) -> f64 {
        self.shared.total_frames.load(Ordering::Relaxed) as f64
            / f64::from(self.sample_rate().max(1))
    }

    fn sample_rate(&self) -> u32 {
        self.shared.file_rate.load(Ordering::Relaxed)
    }

    pub fn device_sample_rate(&self) -> u32 {
        self.device_sample_rate
    }

    pub fn channels(&self) -> usize {
        2
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // Tearing the stream down mid-waveform clicks: stop, wait
        // (bounded) for the consumer's transport fade to reach
        // silence, then wait for the device queue to drain. The
        // fade reaching silence only means a silence-ended buffer
        // was rendered; earlier full-level buffers may still be
        // queued in the device, and destroying the stream would
        // cut them off mid-waveform.
        if f32::from_bits(self.shared.transport_bits.load(Ordering::Relaxed)) > 0.0 {
            self.shared.playing.store(false, Ordering::Relaxed);
            let deadline = Instant::now() + Duration::from_millis(30);
            while f32::from_bits(self.shared.transport_bits.load(Ordering::Relaxed)) > 0.0
                && Instant::now() < deadline
            {
                thread::sleep(Duration::from_millis(1));
            }
            thread::sleep(Duration::from_millis(100));
        }
        let _ = self.cmd_tx.send(Command::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// A device-free driver pairing a `Producer` with the consumer,
/// for the `verify` harness: chunks are topped up from the
/// producer and rendered in fixed-size buffers, exactly as the
/// cpal callback would receive them.
pub struct HeadlessPlayer {
    shared: Arc<Shared>,
    consumer: Consumer,
    producer: Producer,
    pending_target: u64,
    device_rate: u32,
}

impl HeadlessPlayer {
    #[must_use]
    pub fn new(feeder: Feeder, device_rate: u32, rate: f64) -> Self {
        let file_rate = feeder.sample_rate();
        let total_frames = feeder.total_frames();
        let channels = 2;
        let shared = Arc::new(Shared::new(1.0, rate, Resampling::default()));
        shared.file_rate.store(file_rate, Ordering::Relaxed);
        shared.total_frames.store(total_frames, Ordering::Relaxed);
        shared.playing.store(true, Ordering::Relaxed);
        let consumer = Consumer::new(
            shared.clone(),
            channels,
            file_rate,
            device_rate,
            total_frames,
            1.0,
            Resampling::default(),
        );
        let player = Self {
            shared,
            consumer,
            producer: Producer::new(feeder),
            pending_target: 0,
            device_rate,
        };
        // Mirror the worker: a spare resampler per generation, so
        // the harness exercises the same adoption paths.
        build_spare(&player.producer, &player.shared, device_rate, 0);
        player
    }

    pub fn set_region(&mut self, region: Option<(u64, Option<u64>)>) {
        self.producer.set_region(region);
    }

    pub fn pause(&mut self) {
        self.shared.playing.store(false, Ordering::Relaxed);
    }

    pub fn play(&mut self) {
        self.shared.playing.store(true, Ordering::Relaxed);
    }

    pub fn seek_to_frames(&mut self, frames: u64) {
        let generation = self.shared.generation.fetch_add(1, Ordering::Relaxed) + 1;
        self.pending_target = frames;
        self.shared.ended.store(false, Ordering::Relaxed);
        self.producer.seek(frames, generation);
        build_spare(&self.producer, &self.shared, self.device_rate, generation);
    }

    pub fn set_rate(&mut self, rate: f64) {
        self.shared
            .rate_bits
            .store(rate.clamp(0.25, 4.0).to_bits(), Ordering::Relaxed);
    }

    /// Playhead in source frames, with the facade's pinning: while
    /// the consumer has not reached the current generation, this
    /// is the seek target.
    #[must_use]
    pub fn playhead_frames(&self) -> u64 {
        let generation = self.shared.generation.load(Ordering::Relaxed);
        let seen = self.shared.seen_generation.load(Ordering::Relaxed);
        if seen < generation {
            self.pending_target
        } else {
            self.shared.playhead.load(Ordering::Relaxed)
        }
    }

    /// Top the queue up from the producer and render one buffer.
    ///
    /// # Panics
    ///
    /// Panics if the internal queue lock is poisoned.
    pub fn render(&mut self, out: &mut [f32]) {
        let channels = self.producer.channels().max(1);
        let capacity = (self.producer.feeder().sample_rate() as usize) * 4;
        while self.shared.queued_frames.load(Ordering::Relaxed) < capacity {
            match self.producer.next_chunk() {
                Some(chunk) => {
                    let frames = chunk.samples.len() / channels;
                    self.shared
                        .queued_frames
                        .fetch_add(frames, Ordering::Relaxed);
                    self.shared
                        .queue
                        .lock()
                        .expect("queue lock")
                        .push_back(chunk);
                }
                None => break,
            }
        }
        self.consumer.render(out);
    }
}

fn drain_queue(shared: &Shared) {
    let drained = {
        let mut queue = shared.queue.lock().expect("queue lock");
        let mut frames = 0usize;
        while let Some(chunk) = queue.pop_front() {
            frames += chunk.samples.len() / 2;
        }
        frames
    };
    shared.queued_frames.fetch_sub(drained, Ordering::Relaxed);
}

// `command` arrives by value because the channel hands over
// ownership; the handler only reads its fields.
#[allow(clippy::needless_pass_by_value)]
fn handle_command(
    producer: &mut Option<Producer>,
    command: Command,
    shared: &Shared,
    device_rate: u32,
) -> bool {
    match command {
        Command::Load(new_producer, generation) => {
            *producer = Some(*new_producer);
            if let Some(producer) = producer {
                producer.seek(0, generation);
            }
            drain_queue(shared);
            if let Some(producer) = producer {
                build_spare(producer, shared, device_rate, generation);
            }
            true
        }
        Command::Unload(_generation) => {
            *producer = None;
            drain_queue(shared);
            true
        }
        Command::Seek(target, generation) => {
            if let Some(producer) = producer {
                producer.seek(target, generation);
                // Drop the queued chunks: they belong to older
                // generations, and while paused the consumer
                // never pops, so leaving them would keep the
                // queue full and block this generation's chunks
                // until playback resumes. Whoever removes a
                // chunk subtracts its frames, keeping the
                // accounting exact.
                drain_queue(shared);
                build_spare(producer, shared, device_rate, generation);
            }
            true
        }
        Command::Shutdown => false,
    }
}

/// Pre-build the resampler a generation may need — for its first
/// callback when it starts resampled, or for a live pitch change
/// out of the bypass — so the consumer never builds one inside
/// the callback. Construction happens outside the spare lock:
/// it takes milliseconds, and the consumer may want the lock
/// inside the callback.
fn build_spare(producer: &Producer, shared: &Shared, device_rate: u32, generation: u64) {
    let feeder = producer.feeder();
    let step = f64::from(feeder.sample_rate()) * shared.rate() / f64::from(device_rate);
    let ratio = 1.0 / step;
    let resampler = build_resampler(shared.resampling, ratio, producer.channels());
    let mut spare = shared.spare.lock().expect("spare lock");
    *spare = Some((generation, ratio.to_bits(), resampler));
}

// The receiver and the shared state move into the worker thread
// and are owned by it for the thread's lifetime.
#[allow(clippy::needless_pass_by_value)]
fn worker_loop(cmd_rx: mpsc::Receiver<Command>, shared: Arc<Shared>, device_rate: u32) {
    let mut producer: Option<Producer> = None;
    loop {
        // Drain pending commands first: seeks and loads must
        // not wait behind a full queue.
        match cmd_rx.try_recv() {
            Ok(command) => {
                if !handle_command(&mut producer, command, &shared, device_rate) {
                    return;
                }
                continue;
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => return,
        }

        let Some(active) = producer.as_mut() else {
            // Nothing loaded: idle until a command.
            match cmd_rx.recv() {
                Ok(command) => {
                    if !handle_command(&mut producer, command, &shared, device_rate) {
                        return;
                    }
                }
                Err(_) => return,
            }
            continue;
        };
        // The queue holds about 4 seconds of source frames.
        let capacity_frames = (active.feeder().sample_rate() as usize) * 4;
        if shared.queued_frames.load(Ordering::Relaxed) < capacity_frames {
            match active.next_chunk() {
                Some(chunk) => {
                    let frames = chunk.samples.len() / 2;
                    shared.queued_frames.fetch_add(frames, Ordering::Relaxed);
                    shared.queue.lock().expect("queue lock").push_back(chunk);
                }
                None => {
                    // Stream over (no region): idle until a command.
                    match cmd_rx.recv() {
                        Ok(command) => {
                            if !handle_command(&mut producer, command, &shared, device_rate) {
                                return;
                            }
                        }
                        Err(_) => return,
                    }
                }
            }
        } else {
            // Queue full: sleep until a command or a timeout.
            // Commands wake this at once; the timeout only
            // bounds how soon a draining queue is refilled, and
            // the queue holds seconds, so it can be long. While
            // paused nothing drains, and this is the worker's
            // only wakeup.
            match cmd_rx.recv_timeout(Duration::from_millis(200)) {
                Ok(command) => {
                    if !handle_command(&mut producer, command, &shared, device_rate) {
                        return;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

/// Pick an output config with the file's channel count, at the
/// device's preferred sample rate when a supported range allows
/// it. The consumer resamples to whatever rate is chosen here.
/// Fails when the device offers no configuration with that
/// count: the engine is interleaved at the file's count, so a
/// mismatched stream would garble the audio.
fn pick_output_config(
    device: &cpal::Device,
    want_channels: usize,
) -> Result<(cpal::StreamConfig, u32)> {
    let default = device
        .default_output_config()
        .map_err(|e| Error::Output(e.to_string()))?;
    let default_rate = default.sample_rate();
    if default.channels() as usize == want_channels {
        let mut config = default.config();
        config.buffer_size = cpal::BufferSize::Fixed(512);
        return Ok((config, default_rate));
    }
    if let Ok(configs) = device.supported_output_configs() {
        for range in configs {
            if range.channels() as usize != want_channels {
                continue;
            }
            let rate = if range.min_sample_rate() <= default_rate
                && default_rate <= range.max_sample_rate()
            {
                default_rate
            } else {
                range.max_sample_rate()
            };
            let mut config = range.with_sample_rate(rate).config();
            config.buffer_size = cpal::BufferSize::Fixed(512);
            return Ok((config, rate));
        }
    }
    Err(Error::Output(format!(
        "no output configuration with {want_channels} channels"
    )))
}
