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
    /// Source-domain samples awaiting expansion to stereo, for
    /// non-stereo files; capacity reused across chunks.
    scratch: Vec<f32>,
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
            scratch: Vec::new(),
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

    /// Channels of the chunks this producer emits: always
    /// stereo, the engine's fixed output layout. Mono is
    /// duplicated; extra channels beyond the first two are
    /// dropped.
    #[must_use]
    pub fn channels(&self) -> usize {
        2
    }

    pub fn seek(&mut self, target: u64, generation: u64) {
        let prime = self.feeder.seek_to(target);
        self.prime = if self.feeder.channels() == 2 {
            prime
        } else {
            self.expand(&prime)
        };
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
        // A wrap that produces nothing (a file whose packets all
        // fail to decode, say) must not retry forever: two wraps
        // cover the region-end wrap followed by the EOF wrap,
        // and a third attempt ends the stream instead.
        let mut wraps = 0;
        loop {
            let pos = self.feeder.frame_pos();

            // At (or past) the region end: wrap before producing
            // more, unless this pass started past it (an outro
            // pass).
            if let Some((start, Some(end))) = self.region
                && pos >= end
                && !self.past_region_end
            {
                wraps += 1;
                if wraps > 2 {
                    break;
                }
                let _ = self.feeder.seek_to(start);
                continue;
            }
            let limit = match self.region {
                Some((_, Some(end))) if !self.past_region_end => want.min((end - pos) as usize),
                _ => want,
            };
            // Stereo chunks move the taken buffer as is; other
            // layouts take into the reused scratch and expand
            // from it, so a chunk costs one allocation either way.
            let (start_frame, samples) = if self.feeder.channels() == 2 {
                self.feeder.take(limit)
            } else {
                let start = self.feeder.take_into(limit, &mut self.scratch);
                (start, self.expand(&self.scratch))
            };
            if samples.is_empty() {
                // The feeder ran out: EOF (or a region end beyond
                // EOF). Wrap to the region start — or to 0 for an
                // outro pass and for a regionless stream
                // (whole-file loop).
                let target = if self.feeder.total_frames() == 0 {
                    None
                } else {
                    Some(match self.region {
                        Some((start, _)) if !self.past_region_end => start,
                        _ => 0,
                    })
                };
                if let Some(target) = target {
                    wraps += 1;
                    if wraps <= 2 {
                        self.past_region_end = false;
                        let _ = self.feeder.seek_to(target);
                        continue;
                    }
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
            return Some(Chunk {
                generation: self.generation,
                start_frame,
                samples,
                prime: std::mem::take(&mut self.prime),
                last: false,
            });
        }
        self.ended = true;
        Some(Chunk {
            generation: self.generation,
            start_frame: self.feeder.frame_pos(),
            samples: Vec::new(),
            prime: Vec::new(),
            last: true,
        })
    }

    /// Expand non-stereo samples to the stereo chunk layout:
    /// mono duplicated, extra channels beyond the first two
    /// dropped.
    fn expand(&self, samples: &[f32]) -> Vec<f32> {
        match self.feeder.channels() {
            1 => samples
                .iter()
                .flat_map(|&sample| [sample, sample])
                .collect(),
            channels => samples
                .chunks_exact(channels)
                .flat_map(|frame| [frame[0], frame[1]])
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::probe;

    #[test]
    fn mono_chunks_are_duplicated_to_stereo() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mono.ogg");
        let (params, track_id, _info) = probe::probe_track(&path).unwrap();
        let feeder = Feeder::open(&path, &params, track_id).unwrap();
        assert_eq!(feeder.channels(), 1);
        let mut producer = Producer::new(feeder);
        assert_eq!(producer.channels(), 2);
        let chunk = producer.next_chunk().unwrap();
        assert_ne!(chunk.samples.len(), 0);
        assert_eq!(chunk.samples.len() % 2, 0);
        for pair in chunk.samples.as_chunks::<2>().0 {
            assert_eq!(pair[0], pair[1]);
        }
    }
}
