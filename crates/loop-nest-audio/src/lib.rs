//! `LoopNest`'s audio engine.

mod consumer;
mod demux;
mod error;
mod feeder;
mod loudness;
mod ogg;
mod pending;
mod player;
mod probe;
mod producer;

pub use error::{Error, Result};
pub use feeder::Feeder;
pub use loudness::{Loudness, measure_loudness, measure_loudness_cancellable, normalization_gain};
pub use player::{Engine, HeadlessPlayer};
pub use probe::{ProbeInfo, fingerprint, probe_file};
pub use producer::{Chunk, Producer};
