use crate::{Tempo, Volume};

/// The settings kept per track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TrackSettings {
    pub volume: Volume,
    pub tempo: Tempo,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_100_percent() {
        let settings = TrackSettings::default();
        assert_eq!(settings.volume.get(), 100);
        assert_eq!(settings.tempo.get(), 100);
    }
}
