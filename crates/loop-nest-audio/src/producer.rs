//! Turns a `Feeder` into a stream of source-domain chunks.

use crate::feeder::Feeder;

/// A decoded chunk of audio, tagged for the consumer.
pub struct Chunk {
    pub generation: u64,
    /// Source (granule) position of the first frame.
    pub start_frame: u64,
    /// Interleaved f32 samples at the file's sample rate.
    pub samples: Vec<f32>,
    /// Source frames immediately before `start_frame` (the seek
    /// pre-roll), carried only by the first chunk of a generation:
    /// priming input for the consumer's resampler. Empty otherwise.
    pub prime: Vec<f32>,
    /// The final chunk of a non-looping stream.
    pub last: bool,
}

const FIRST_CHUNK_FRAMES: usize = 512;
const CHUNK_FRAMES: usize = 4096;

/// Turns a `Feeder` into a stream of source-domain chunks,
/// applying the loop region here: the wrap seek happens in the
/// source stream, so the consumer's resampler sees one continuous
/// looped signal and never manages the region. Rate conversion is
/// the consumer's job; chunks are the feeder's frames verbatim
/// (bit-exact).
// The bool fields are independent stream-state flags; a state
// enum would scatter the transitions they gate.
#[allow(clippy::struct_excessive_bools)]
pub struct Producer {
    feeder: Feeder,
    region: Option<(u64, Option<u64>)>,
    /// The playhead was seeked past the region end: the outro plays
    /// out to EOF and wraps to 0, and the region applies from there.
    past_region_end: bool,
    generation: u64,
    small_next: bool,
    ended: bool,
    /// Pre-roll for the next chunk (set by `seek`).
    prime: Vec<f32>,
}

impl Producer {
    #[must_use]
    pub fn new(feeder: Feeder) -> Producer {
        Producer {
            feeder,
            region: None,
            past_region_end: false,
            generation: 0,
            small_next: true,
            ended: false,
            prime: Vec::new(),
        }
    }

    pub fn set_region(&mut self, region: Option<(u64, Option<u64>)>) {
        // A region starting at or past EOF can never be played:
        // the wrap seek would land on EOF and retry forever. Drop
        // it (the track then loops whole), and clamp the end.
        let total = self.feeder.total_frames();
        self.region = region
            .filter(|(start, end)| end.is_none_or(|e| e > *start))
            .filter(|(start, _)| *start < total)
            .map(|(start, end)| (start, end.map(|e| e.min(total))));
    }

    pub fn seek(&mut self, target: u64, generation: u64) {
        self.prime = self.feeder.seek_to(target);
        self.past_region_end = matches!(self.region, Some((_, Some(end)))
            if target >= end && end < self.feeder.total_frames());
        self.generation = generation;
        self.small_next = true;
        self.ended = false;
    }

    #[must_use]
    pub fn feeder(&self) -> &Feeder {
        &self.feeder
    }

    /// Produce the next chunk, or None after the final chunk of a
    /// non-looping stream was emitted.
    pub fn next_chunk(&mut self) -> Option<Chunk> {
        if self.ended {
            return None;
        }
        let want = if self.small_next {
            FIRST_CHUNK_FRAMES
        } else {
            CHUNK_FRAMES
        };
        let pos = self.feeder.frame_pos();

        // At (or past) the region end: wrap before producing more,
        // unless this pass started past it (an outro pass).
        if let Some((start, Some(end))) = self.region
            && pos >= end
            && !self.past_region_end
        {
            let _ = self.feeder.seek_to(start);
            return self.next_chunk();
        }
        let limit = match self.region {
            Some((_, Some(end))) if !self.past_region_end => want.min((end - pos) as usize),
            _ => want,
        };
        let (start_frame, samples) = self.feeder.take(limit);
        if samples.is_empty() {
            // The feeder ran out: EOF (or a region end beyond EOF).
            // Wrap to the region start — or to 0 for an outro pass
            // and for a regionless stream (whole-file loop).
            let target = if self.feeder.total_frames() == 0 {
                None
            } else {
                Some(match self.region {
                    Some((start, _)) if !self.past_region_end => start,
                    _ => 0,
                })
            };
            if let Some(target) = target {
                self.past_region_end = false;
                let _ = self.feeder.seek_to(target);
                return self.next_chunk();
            }
            self.ended = true;
            return Some(Chunk {
                generation: self.generation,
                start_frame,
                samples: Vec::new(),
                prime: Vec::new(),
                last: true,
            });
        }
        self.small_next = false;
        Some(Chunk {
            generation: self.generation,
            start_frame,
            samples,
            prime: std::mem::take(&mut self.prime),
            last: false,
        })
    }
}
