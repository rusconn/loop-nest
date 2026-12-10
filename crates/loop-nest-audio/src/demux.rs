//! Packet feeding for non-Vorbis formats, via symphonia's demuxer.
//!
//! Position model: a packet's decoded output starts at the frame
//! its timestamp names (plus its start trim, which the decoders
//! have already applied to the output), and positions advance by
//! decoded frame counts from that anchor. A seek asks the demuxer
//! for a point well before the target and decodes-and-discards up
//! to it, so the decoder's post-reset smear (an mp3's bit reservoir,
//! an AAC frame's overlap) stays in the discarded span, exactly as
//! the Ogg feeder's page-early start keeps it before the target.

use std::path::{Path, PathBuf};

use symphonia::core::{
    audio::{
        Audio, AudioBuffer, Channels, GenericAudioBufferRef, conv::FromSample, sample::Sample,
    },
    codecs::audio::{
        AudioCodecParameters, AudioDecoder, AudioDecoderOptions, well_known::CODEC_ID_AAC,
    },
    formats::{FormatReader, SeekMode, SeekTo},
    packet::Packet,
    units::{TimeBase, Timestamp},
};

use crate::{
    Error, Result,
    probe::{isomp4_start_and_total, open_format},
};

/// How far before a seek target the feed starts decoding, so the
/// post-reset smear is discarded and the recent tail can prime the
/// consumer's resampler.
const PREROLL_FRAMES: u64 = 8192;

pub struct DemuxFeeder {
    path: PathBuf,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    params: AudioCodecParameters,
    track_id: u32,
    time_base: TimeBase,
    channels: usize,
    sample_rate: u32,
    total_frames: u64,
    /// Timeline frames before stream frame 0 (an isomp4 edit list's
    /// media start: the encoder priming). Zero for other formats,
    /// whose timelines already start at the first audible frame.
    start_offset: u64,
    /// Timeline position of the next frame the decoder will
    /// produce. The stream position of the first pending frame is
    /// `raw_pos - start_offset - pending_frames`. Meaningless until
    /// the first packet after a seek anchors it.
    raw_pos: i64,
    anchored: bool,
    pending: Vec<f32>,
    pending_pos: usize,
    decode_done: bool,
    /// The reader was driven to the end of the stream. Some
    /// readers (isomp4) cannot read again after that even after a
    /// seek, so the next seek reopens the file instead.
    exhausted: bool,
}

impl DemuxFeeder {
    /// Open a file through the demuxer and position the feed at 0.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`] if the file cannot be read,
    /// [`Error::Format`] if it holds no usable audio track, and
    /// [`Error::Decode`] if the decoder cannot be built.
    pub fn open(path: &Path, params: &AudioCodecParameters, track_id: u32) -> Result<DemuxFeeder> {
        let format = open_format(path)?;
        let (time_base, num_frames) = {
            let track = format
                .tracks()
                .iter()
                .find(|t| t.id == track_id)
                .ok_or_else(|| Error::Format("audio track missing".into()))?;
            (track.time_base, track.num_frames)
        };
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())
            .map_err(|e| Error::Decode(e.to_string()))?;
        let sample_rate = params.sample_rate.unwrap_or(0);
        if sample_rate == 0 {
            return Err(Error::Format("audio track has no sample rate".into()));
        }

        let (start_offset, total_frames) = match (params.codec, num_frames) {
            (CODEC_ID_AAC, _) => isomp4_start_and_total(path, sample_rate)
                .map_or((0, num_frames), |(delay, total)| (delay, Some(total))),
            _ => (0, num_frames),
        };

        let mut feeder = DemuxFeeder {
            path: path.to_path_buf(),
            format,
            decoder,
            params: params.clone(),
            track_id,
            time_base: time_base.unwrap_or_default(),
            channels: params.channels.as_ref().map_or(2, Channels::count),
            sample_rate,
            total_frames: total_frames.unwrap_or(0),
            start_offset,
            raw_pos: 0,
            anchored: false,
            pending: Vec::new(),
            pending_pos: 0,
            decode_done: false,
            exhausted: false,
        };
        if total_frames.is_none() {
            feeder.total_frames = feeder.scan_total();
        }
        feeder.seek_to(0);
        Ok(feeder)
    }

    /// Total frames by packet durations, for containers that do not
    /// declare a frame count. One demux pass, no decoding; the
    /// caller's seek back to 0 undoes the consumption.
    fn scan_total(&mut self) -> u64 {
        let mut total = 0u64;
        while let Ok(Some(packet)) = self.format.next_packet() {
            if packet.track_id != self.track_id {
                continue;
            }
            let start = self.units_to_frames(i128::from(packet.pts.get()));
            let end = start + self.units_to_frames(i128::from(packet.dur.get() as i64));
            total = total.max(end.max(0) as u64);
        }
        self.exhausted = true;
        total.saturating_sub(self.start_offset)
    }

    /// Convert timebase units to frames at the file's sample rate.
    fn units_to_frames(&self, units: i128) -> i64 {
        let frames = units * i128::from(self.time_base.numer.get()) * i128::from(self.sample_rate)
            / i128::from(self.time_base.denom.get());
        i64::try_from(frames).unwrap_or(if frames < 0 { i64::MIN } else { i64::MAX })
    }

    fn frames_to_units(&self, frames: u64) -> Timestamp {
        let units = i128::from(frames) * i128::from(self.time_base.denom.get())
            / (i128::from(self.time_base.numer.get()) * i128::from(self.sample_rate));
        Timestamp::new(i64::try_from(units).unwrap_or(i64::MAX))
    }

    fn pending_frames(&self) -> usize {
        (self.pending.len() - self.pending_pos) / self.channels.max(1)
    }

    /// Stream position of the first pending frame (or of the next
    /// frame to be decoded while nothing is pending), unclamped.
    fn stream_pos(&self) -> i64 {
        self.raw_pos - self.start_offset as i64 - self.pending_frames() as i64
    }

    /// Stream position of the first pending frame.
    #[must_use]
    pub fn frame_pos(&self) -> u64 {
        self.stream_pos().max(0) as u64
    }

    /// Feed one packet to the decoder and append its output to
    /// `pending`. Returns the number of frames produced.
    fn decode_packet(&mut self, packet: &Packet) -> Result<usize> {
        if !self.anchored {
            self.raw_pos = self.units_to_frames(i128::from(packet.pts.get()))
                + self.units_to_frames(i128::from(packet.trim_start.get() as i64));
            self.anchored = true;
        }
        let decoded = self
            .decoder
            .decode(packet)
            .map_err(|e| Error::Decode(e.to_string()))?;
        let frames = decoded.frames();
        if frames == 0 {
            return Ok(0);
        }
        match &decoded {
            GenericAudioBufferRef::F32(buf) => extend_as_f32(&mut self.pending, buf),
            GenericAudioBufferRef::F64(buf) => extend_as_f32(&mut self.pending, buf),
            GenericAudioBufferRef::S8(buf) => extend_as_f32(&mut self.pending, buf),
            GenericAudioBufferRef::S16(buf) => extend_as_f32(&mut self.pending, buf),
            GenericAudioBufferRef::S24(buf) => extend_as_f32(&mut self.pending, buf),
            GenericAudioBufferRef::S32(buf) => extend_as_f32(&mut self.pending, buf),
            GenericAudioBufferRef::U8(buf) => extend_as_f32(&mut self.pending, buf),
            GenericAudioBufferRef::U16(buf) => extend_as_f32(&mut self.pending, buf),
            GenericAudioBufferRef::U24(buf) => extend_as_f32(&mut self.pending, buf),
            GenericAudioBufferRef::U32(buf) => extend_as_f32(&mut self.pending, buf),
        }
        self.raw_pos += frames as i64;
        // Clamp the tail: the last packet overproduces past the
        // final frame. Excess frames never enter the accounting.
        let end = self.raw_pos - self.start_offset as i64;
        if end > self.total_frames as i64 {
            let excess = (end - self.total_frames as i64) as usize;
            let keep_samples = self.pending.len() - excess * self.channels;
            self.pending.truncate(keep_samples);
            self.raw_pos -= excess as i64;
        }
        Ok(frames)
    }

    /// Decode packets until `pending` holds at least `want` frames
    /// or the stream is exhausted.
    fn fill(&mut self, want: usize) {
        if self.pending_pos > 0 {
            self.pending.drain(..self.pending_pos);
            self.pending_pos = 0;
        }
        while self.pending_frames() < want && !self.decode_done {
            // Every frame is already decoded: stop without reading
            // past the last packet, which some readers do not
            // survive (see `exhausted`).
            if self.anchored && self.raw_pos - self.start_offset as i64 >= self.total_frames as i64
            {
                self.decode_done = true;
                break;
            }
            let Ok(Some(packet)) = self.format.next_packet() else {
                self.decode_done = true;
                self.exhausted = true;
                break;
            };
            if packet.track_id != self.track_id {
                continue;
            }
            if self.decode_packet(&packet).is_err() {
                self.decode_done = true;
            }
        }
    }

    /// Position the feed at `target` (stream numbering), decoding
    /// and discarding the pre-roll so the next frames taken are
    /// exactly the target's.
    ///
    /// Returns the discarded frames immediately before the target
    /// (the recent tail, capped at 8192 frames): exactly what a
    /// resampler downstream needs as priming input.
    pub fn seek_to(&mut self, target: u64) -> Vec<f32> {
        if self.exhausted {
            if let Ok(format) = open_format(&self.path) {
                self.format = format;
            }
            self.exhausted = false;
        }
        let target = target.min(self.total_frames);
        // Ask for a point two pre-rolls before the target's timeline
        // frame: the demuxer lands on a packet boundary at or before
        // it, and the decode-and-discard span absorbs both the
        // landing offset and the decoder's post-reset smear.
        let request = (target + self.start_offset).saturating_sub(2 * PREROLL_FRAMES);
        let _ = self.format.seek(
            SeekMode::Accurate,
            SeekTo::Timestamp {
                ts: self.frames_to_units(request),
                track_id: self.track_id,
            },
        );
        // A fresh decoder, not a reset: the AAC decoder's reset
        // leaves residue from the previous position in its state,
        // which colors the next decode (measured ~1e-3 after an
        // end-of-stream seek). A rebuilt decoder is bit-exact.
        match symphonia::default::get_codecs()
            .make_audio_decoder(&self.params, &AudioDecoderOptions::default())
        {
            Ok(decoder) => self.decoder = decoder,
            Err(_) => self.decoder.reset(),
        }
        self.pending.clear();
        self.pending_pos = 0;
        self.decode_done = false;
        self.anchored = false;
        self.raw_pos = 0;

        let mut discarded: Vec<f32> = Vec::new();
        loop {
            self.fill(1);
            let avail = self.pending_frames();
            if avail == 0 {
                break;
            }
            let behind = target as i64 - self.stream_pos();
            if behind <= 0 {
                break;
            }
            let drop = (behind as usize).min(avail);
            discarded.extend_from_slice(
                &self.pending[self.pending_pos..self.pending_pos + drop * self.channels],
            );
            self.pending_pos += drop * self.channels;
            if self.pending_pos >= self.pending.len() {
                self.pending.clear();
                self.pending_pos = 0;
            }
        }
        let cap = 8192 * self.channels;
        if discarded.len() > cap {
            discarded.drain(..discarded.len() - cap);
        }
        discarded
    }

    /// Take up to `max` frames from the feed. Returns the stream
    /// position of the first frame and the interleaved samples.
    pub fn take(&mut self, max: usize) -> (u64, Vec<f32>) {
        self.fill(max);
        let start = self.frame_pos();
        let n = max.min(self.pending_frames());
        let samples: Vec<f32> =
            self.pending[self.pending_pos..self.pending_pos + n * self.channels].to_vec();
        self.pending_pos += n * self.channels;
        if self.pending_pos >= self.pending.len() {
            self.pending.clear();
            self.pending_pos = 0;
        } else if self.pending_pos > 1 << 20 {
            self.pending.drain(..self.pending_pos);
            self.pending_pos = 0;
        }
        (start, samples)
    }

    /// True when the stream is exhausted and every frame is taken.
    pub fn at_eof(&mut self) -> bool {
        if !self.decode_done {
            self.fill(1);
        }
        self.decode_done && self.pending_frames() == 0
    }

    #[must_use]
    pub fn total_frames(&self) -> u64 {
        self.total_frames
    }

    #[must_use]
    pub fn channels(&self) -> usize {
        self.channels
    }

    #[must_use]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// The start offset, in the Ogg feeder's base-offset sense:
    /// decoded position minus stream position.
    #[must_use]
    pub fn base_offset(&self) -> i64 {
        self.start_offset as i64
    }
}

fn extend_as_f32<T>(pending: &mut Vec<f32>, buf: &AudioBuffer<T>)
where
    T: Sample,
    f32: FromSample<T>,
{
    pending.extend(buf.iter_interleaved().map(|s| f32::from_sample(s)));
}
