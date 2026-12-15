//! `LoopNest`'s audio engine.

mod consumer;
mod demux;
mod error;
mod feeder;
mod loudness;
mod ogg;
mod player;
mod probe;
mod producer;

pub use error::{Error, Result};
pub use feeder::Feeder;
pub use loudness::{Loudness, TARGET_LUFS, measure_loudness, normalization_gain};
pub use player::{HeadlessPlayer, Player};
pub use probe::{ProbeInfo, fingerprint, probe_file};
pub use producer::{Chunk, Producer};
