//! Packet feeding and chunk production: the heart of the engine.
//!
//! A `OggFeeder` owns the file, the page index and a symphonia Vorbis
//! decoder. It bypasses the symphonia demuxer: packets are read with
//! the Ogg cursor in `ogg.rs` and handed to the decoder directly.
//!
//! Position model (verified against the pinned symphonia sources and
//! by the `verify` harness):
//! - The Vorbis decoder takes its headers from
//!   `CodecParameters.extra_data`, so a decoder built from a normal
//!   probe accepts raw audio packets after `reset()`.
//! - Packet output counts are exact even for the first packet after a
//!   reset; only that packet's *content* is smeared (its overlap
//!   partner is missing). Starting the feed one page before the
//!   target page keeps the smeared packet entirely before the target.
//! - Raw decoder output differs from granule (loop-tag) numbering by
//!   one constant: the frames a demuxer would trim from the first
//!   packet. `OggFeeder::open` calibrates that constant per file by
//!   decoding the first pages and comparing against page granules.
//! - When the feed starts on a page that continues a packet, that
//!   packet's tail is skipped (it cannot be decoded), which would
//!   leave the position short by its output length. A one-time snap
//!   corrects this: once every packet completing on the start page
//!   has been fed, the pending frames are known to end exactly at
//!   that page's granule, so the position is recomputed from it.

use std::{fs::File, path::Path};

use symphonia::core::{
    audio::{Audio, Channels, GenericAudioBufferRef},
    codecs::audio::{
        AudioCodecParameters, AudioDecoder, AudioDecoderOptions, well_known::CODEC_ID_VORBIS,
    },
    packet::Packet,
    units::{Duration as PacketDuration, Timestamp},
};

use crate::{
    Error, Result,
    demux::DemuxFeeder,
    ogg::{PacketCursor, PageInfo, scan_pages},
};

pub struct OggFeeder {
    file: File,
    pages: Vec<PageInfo>,
    cursor: PacketCursor,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    channels: usize,
    sample_rate: u32,
    total_frames: u64,
    /// Raw decoded frames minus granule position (the first-packet
    /// trim a demuxer would apply). Calibrated at open.
    base_offset: i64,
    /// Page on which the first audio packet completes.
    first_audio_page: usize,
    /// Raw position of the next frame the decoder will produce.
    /// Invariant: the granule position of the first pending frame is
    /// `raw_pos - base_offset - pending_frames`.
    raw_pos: i64,
    pending: Vec<f32>,
    pending_pos: usize,
    /// Page whose granule will anchor the position once fully fed.
    snap_page: Option<usize>,
    decode_done: bool,
}

impl OggFeeder {
    /// Open a file, index its Ogg pages and calibrate the decoder.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`] if the file cannot be read,
    /// [`Error::Format`] if it holds no usable Ogg stream, and
    /// [`Error::Decode`] if the Vorbis decoder cannot be built or
    /// rejects the first packets.
    pub fn open(path: &Path, params: &AudioCodecParameters, track_id: u32) -> Result<OggFeeder> {
        let file = File::open(path)?;
        let pages = scan_pages(&file)?;
        if pages.is_empty() {
            return Err(Error::Format("no Ogg pages found".into()));
        }
        let total_frames = pages
            .iter()
            .rev()
            .find(|p| p.granule >= 0)
            .map_or(0, |p| p.granule as u64);
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())
            .map_err(|e| Error::Decode(e.to_string()))?;

        let mut feeder = OggFeeder {
            file,
            pages,
            cursor: PacketCursor::new(),
            decoder,
            track_id,
            channels: params.channels.as_ref().map_or(2, Channels::count),
            sample_rate: params.sample_rate.unwrap_or(0),
            total_frames,
            base_offset: 0,
            first_audio_page: 0,
            raw_pos: 0,
            pending: Vec::new(),
            pending_pos: 0,
            snap_page: None,
            decode_done: false,
        };
        feeder.calibrate()?;
        feeder.seek_to(0);
        Ok(feeder)
    }

    /// Decode the first pages with a fresh decoder and measure the
    /// constant offset between raw output counts and page granules.
    /// Also records the page of the first audio packet. Leaves the
    /// feeder dirty; `open` repositions it afterwards.
    fn calibrate(&mut self) -> Result<()> {
        self.decoder.reset();
        self.cursor.set_page(0, &self.pages);
        let mut raw: i64 = 0;
        let mut offset: Option<i64> = None;
        let mut last_completed: Option<usize> = None;
        let mut first_audio: Option<usize> = None;
        let mut checked_pages = 0usize;

        while checked_pages < 4 {
            let Some(packet) = self.cursor.next_packet(&self.file, &self.pages)? else {
                break;
            };
            // A packet completing on a later page means the previous
            // page is fully fed: check its granule against the count.
            if let Some(prev) = last_completed {
                if packet.completes_on_page > prev {
                    if let Some(granule) = self.granule_of(prev) {
                        offset = Some(raw - granule);
                        checked_pages += 1;
                    }
                    last_completed = Some(packet.completes_on_page);
                }
            } else {
                last_completed = Some(packet.completes_on_page);
            }
            if packet.partial || is_header_packet(&packet.data) {
                continue;
            }
            if first_audio.is_none() {
                first_audio = Some(packet.completes_on_page);
            }
            raw += self.decode_packet(&packet.data)? as i64;
        }
        self.base_offset = offset.unwrap_or(0);
        self.first_audio_page = first_audio.unwrap_or(0);
        Ok(())
    }

    fn granule_of(&self, page: usize) -> Option<i64> {
        let g = self.pages.get(page)?.granule;
        if g >= 0 { Some(g) } else { None }
    }

    /// Granule position at the start of a page: the running granule
    /// of the pages before it (pages completing no packet inherit).
    fn page_start(&self, page: usize) -> u64 {
        let mut pos = 0i64;
        for p in self.pages.iter().take(page) {
            if p.granule >= 0 {
                pos = p.granule;
            }
        }
        pos.max(0) as u64
    }

    /// The page whose granule range contains `target`.
    fn containing_page(&self, target: u64) -> usize {
        for (i, p) in self.pages.iter().enumerate() {
            if p.granule > target as i64 {
                return i;
            }
        }
        self.pages.len() - 1
    }

    fn pending_frames(&self) -> usize {
        (self.pending.len() - self.pending_pos) / self.channels.max(1)
    }

    /// Granule position of the first pending frame (or of the next
    /// frame to be decoded while nothing is pending).
    #[must_use]
    pub fn frame_pos(&self) -> u64 {
        (self.raw_pos - self.base_offset - self.pending_frames() as i64).max(0) as u64
    }

    /// Feed one audio packet to the decoder and append its output to
    /// `pending`. Returns the number of frames produced.
    fn decode_packet(&mut self, data: &[u8]) -> Result<usize> {
        // Trims stay zero: stream start/end handling lives in the
        // base_offset calibration and the tail clamp below, not in
        // per-packet trims.
        let packet = Packet::new(
            self.track_id,
            Timestamp::new(self.raw_pos.max(0)),
            PacketDuration::ZERO,
            data,
        );
        let decoded = self
            .decoder
            .decode(&packet)
            .map_err(|e| Error::Decode(e.to_string()))?;
        let GenericAudioBufferRef::F32(buf) = decoded else {
            return Err(Error::Decode("decoder produced non-f32 samples".into()));
        };
        let frames = buf.frames();
        if frames == 0 {
            return Ok(0);
        }
        self.pending.extend(buf.iter_interleaved());
        self.raw_pos += frames as i64;
        // Clamp the tail: the last packet overproduces past the
        // final granule. Excess frames never enter the accounting.
        let end = self.raw_pos - self.base_offset;
        if end > self.total_frames as i64 {
            let excess = (end - self.total_frames as i64) as usize;
            let keep_samples = self.pending.len() - excess * self.channels;
            self.pending.truncate(keep_samples);
            self.raw_pos -= excess as i64;
        }
        Ok(frames)
    }

    /// Apply the pending snap: every packet completing on the snap
    /// page has been fed, so the raw count must equal that page's
    /// granule plus the calibration offset. (When the start page
    /// continued a packet, the skipped tail left the count short by
    /// exactly its output length; this corrects it.)
    fn apply_snap(&mut self) {
        if let Some(page) = self.snap_page.take()
            && let Some(granule) = self.granule_of(page)
        {
            self.raw_pos = granule + self.base_offset;
        }
    }

    /// Decode packets until `pending` holds at least `want` frames
    /// or the stream is exhausted.
    fn fill(&mut self, want: usize) {
        // Compact the consumed prefix so the buffer's capacity
        // tracks the remainder (< one packet), not the history.
        if self.pending_pos > 0 {
            self.pending.drain(..self.pending_pos);
            self.pending_pos = 0;
        }
        while self.pending_frames() < want && !self.decode_done {
            let Ok(Some(packet)) = self.cursor.next_packet(&self.file, &self.pages) else {
                self.decode_done = true;
                self.apply_snap();
                break;
            };
            // A packet completing past the snap page means the snap
            // page is fully fed: anchor before decoding this packet.
            if let Some(sp) = self.snap_page
                && packet.completes_on_page > sp
            {
                self.apply_snap();
            }
            if packet.partial || is_header_packet(&packet.data) {
                continue;
            }
            if self.decode_packet(&packet.data).is_err() {
                self.decode_done = true;
            }
        }
    }

    /// Position the feed at `target` (granule numbering), decoding
    /// and discarding the pre-roll so the next frames taken are
    /// exactly the target's. The feed starts one page before the
    /// target's page, which primes the decoder's overlap with real
    /// audio and confines the post-reset smear to before the target.
    ///
    /// Returns the discarded frames immediately before the target
    /// (the recent tail, capped at 8192 frames): exactly what a
    /// resampler downstream needs as priming input.
    pub fn seek_to(&mut self, target: u64) -> Vec<f32> {
        let target = target.min(self.total_frames);
        let containing = self.containing_page(target);
        // Targets in the first audio page start at page 0 so that no
        // audio packet is skipped.
        let start_page = if containing <= self.first_audio_page {
            0
        } else {
            containing - 1
        };

        self.decoder.reset();
        self.cursor.set_page(start_page, &self.pages);
        self.pending.clear();
        self.pending_pos = 0;
        self.decode_done = false;
        self.raw_pos = if start_page == 0 {
            0
        } else {
            self.page_start(start_page) as i64 + self.base_offset
        };
        self.snap_page = Some(start_page);

        // Decode and discard until the target. The discarded span is
        // at most about two pages of audio.
        let mut discarded: Vec<f32> = Vec::new();
        while self.frame_pos() < target && !self.decode_done {
            self.fill(1);
            let avail = self.pending_frames();
            if avail == 0 {
                break;
            }
            let drop = ((target - self.frame_pos()) as usize).min(avail);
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

    /// Take up to `max` frames from the feed. Returns the granule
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

    #[must_use]
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    #[must_use]
    pub fn base_offset(&self) -> i64 {
        self.base_offset
    }
}

/// Vorbis header packets (id/comment/setup) have the type bit set;
/// audio packets have it clear. Headers configure the decoder via
/// `extra_data` and must never be fed as audio.
fn is_header_packet(data: &[u8]) -> bool {
    data.first().is_none_or(|b| b & 1 == 1)
}

/// The packet source behind the producer: the hand-rolled Ogg
/// feeder for Vorbis, the demuxer-backed feeder for every other
/// codec. Both present the same surface to the producer.
pub enum Feeder {
    Ogg(OggFeeder),
    Demux(DemuxFeeder),
}

impl Feeder {
    /// Open a file with the feeder its codec calls for.
    ///
    /// # Errors
    ///
    /// Returns the chosen feeder's open errors.
    pub fn open(path: &Path, params: &AudioCodecParameters, track_id: u32) -> Result<Feeder> {
        if params.codec == CODEC_ID_VORBIS {
            Ok(Feeder::Ogg(OggFeeder::open(path, params, track_id)?))
        } else {
            Ok(Feeder::Demux(DemuxFeeder::open(path, params, track_id)?))
        }
    }

    pub fn seek_to(&mut self, target: u64) -> Vec<f32> {
        match self {
            Feeder::Ogg(feeder) => feeder.seek_to(target),
            Feeder::Demux(feeder) => feeder.seek_to(target),
        }
    }

    pub fn take(&mut self, max: usize) -> (u64, Vec<f32>) {
        match self {
            Feeder::Ogg(feeder) => feeder.take(max),
            Feeder::Demux(feeder) => feeder.take(max),
        }
    }

    #[must_use]
    pub fn frame_pos(&self) -> u64 {
        match self {
            Feeder::Ogg(feeder) => feeder.frame_pos(),
            Feeder::Demux(feeder) => feeder.frame_pos(),
        }
    }

    #[must_use]
    pub fn total_frames(&self) -> u64 {
        match self {
            Feeder::Ogg(feeder) => feeder.total_frames(),
            Feeder::Demux(feeder) => feeder.total_frames(),
        }
    }

    #[must_use]
    pub fn channels(&self) -> usize {
        match self {
            Feeder::Ogg(feeder) => feeder.channels(),
            Feeder::Demux(feeder) => feeder.channels(),
        }
    }

    #[must_use]
    pub fn sample_rate(&self) -> u32 {
        match self {
            Feeder::Ogg(feeder) => feeder.sample_rate(),
            Feeder::Demux(feeder) => feeder.sample_rate(),
        }
    }

    #[must_use]
    pub fn page_count(&self) -> usize {
        match self {
            Feeder::Ogg(feeder) => feeder.page_count(),
            Feeder::Demux(_) => 0,
        }
    }

    #[must_use]
    pub fn base_offset(&self) -> i64 {
        match self {
            Feeder::Ogg(feeder) => feeder.base_offset(),
            Feeder::Demux(feeder) => feeder.base_offset(),
        }
    }
}
