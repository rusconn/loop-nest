//! The decoded-sample buffer both feeders share: frames the
//! decoder produced that the producer has not taken yet, with
//! a consumed prefix that is compacted away instead of
//! shifting on every take.

/// Frames of pre-roll a seek returns as priming input.
pub(crate) const PRIME_FRAMES: usize = 8192;

pub(crate) struct PendingBuffer {
    samples: Vec<f32>,
    pos: usize,
    channels: usize,
}

impl PendingBuffer {
    pub(crate) fn new(channels: usize) -> Self {
        Self {
            samples: Vec::new(),
            pos: 0,
            channels,
        }
    }

    pub(crate) fn frames(&self) -> usize {
        (self.samples.len() - self.pos) / self.channels.max(1)
    }

    pub(crate) fn clear(&mut self) {
        self.samples.clear();
        self.pos = 0;
    }

    /// Drop the consumed prefix so the buffer's capacity tracks
    /// the remainder (< one packet), not the history.
    pub(crate) fn compact(&mut self) {
        if self.pos > 0 {
            self.samples.drain(..self.pos);
            self.pos = 0;
        }
    }

    /// The backing samples, for the decoder to append into.
    pub(crate) fn samples_mut(&mut self) -> &mut Vec<f32> {
        &mut self.samples
    }

    /// Drop `excess` frames from the tail: the last packet
    /// overproduces past the final frame, and excess frames
    /// never enter the accounting.
    pub(crate) fn truncate_tail(&mut self, excess: usize) {
        let keep = self.samples.len() - excess * self.channels;
        self.samples.truncate(keep);
    }

    /// Move `drop` frames from the head into `discarded` (a
    /// seek's decode-and-discard span).
    pub(crate) fn drop_into(&mut self, drop: usize, discarded: &mut Vec<f32>) {
        discarded.extend_from_slice(&self.samples[self.pos..self.pos + drop * self.channels]);
        self.pos += drop * self.channels;
        if self.pos >= self.samples.len() {
            self.clear();
        }
    }

    /// Take up to `max` frames from the head into a caller-owned
    /// buffer whose capacity is reused across calls.
    pub(crate) fn take_into(&mut self, max: usize, out: &mut Vec<f32>) {
        let n = max.min(self.frames());
        out.clear();
        out.extend_from_slice(&self.samples[self.pos..self.pos + n * self.channels]);
        self.pos += n * self.channels;
        if self.pos >= self.samples.len() {
            self.clear();
        } else if self.pos > 1 << 20 {
            self.compact();
        }
    }
}

/// Cap a seek's discarded span to the recent tail a resampler
/// downstream needs as priming input.
pub(crate) fn prime_tail(mut discarded: Vec<f32>, channels: usize) -> Vec<f32> {
    let cap = PRIME_FRAMES * channels;
    if discarded.len() > cap {
        discarded.drain(..discarded.len() - cap);
    }
    discarded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_into_reuses_the_callers_buffer() {
        let mut pending = PendingBuffer::new(2);
        pending
            .samples_mut()
            .extend_from_slice(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        let mut out = Vec::new();
        pending.take_into(2, &mut out);
        assert_eq!(out, [1.0, 2.0, 3.0, 4.0]);
        let ptr = out.as_ptr();
        pending.take_into(2, &mut out);
        assert_eq!(out, [5.0, 6.0]);
        assert_eq!(out.as_ptr(), ptr);
    }
}
