use std::path::PathBuf;

use crate::LoopRegion;

/// One track of the library.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    /// The track's persistent identity: the xxHash64 of the
    /// file's audio packets, as 16 lowercase hex characters.
    pub id: String,
    pub path: PathBuf,
    pub metadata: TrackMetadata,
    /// Total length in samples per channel (0 when the file does not say).
    pub samples: u64,
    pub sample_rate: u32,
    pub channels: u8,
    /// The loop region from the file's loop tags, when it has a valid one.
    pub loop_region: Option<LoopRegion>,
}

/// Display metadata read from a track's tags.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrackMetadata {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
}

impl Track {
    // Sample counts stay far below f64's exact-integer range
    // in practice; this is a display value.
    #[allow(clippy::cast_precision_loss)]
    #[must_use]
    pub fn duration_secs(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.samples as f64 / f64::from(self.sample_rate)
        }
    }
}
