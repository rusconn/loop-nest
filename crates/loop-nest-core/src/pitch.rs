/// Playback pitch in percent: `50..=150` (100 is the original speed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pitch(u8);

impl Pitch {
    const MIN: u8 = 50;
    const MAX: u8 = 150;
    const DEFAULT: Self = Self(100);

    /// Creates a value from a raw number (as read from storage),
    /// clamped into range.
    #[must_use]
    pub fn new(value: u64) -> Self {
        Self(
            u8::try_from(value)
                .unwrap_or(u8::MAX)
                .clamp(Self::MIN, Self::MAX),
        )
    }

    #[must_use]
    pub fn get(self) -> u8 {
        self.0
    }

    /// The pitch as a rate multiplier (`100` → `1.0`), for the audio engine.
    #[must_use]
    pub fn as_rate(self) -> f64 {
        f64::from(self.0) / 100.0
    }
}

impl Default for Pitch {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_into_range() {
        assert_eq!(Pitch::new(125).get(), 125);
        assert_eq!(Pitch::new(10).get(), 50);
        assert_eq!(Pitch::new(300).get(), 150);
        assert_eq!(Pitch::default().get(), 100);
        assert!((Pitch::new(125).as_rate() - 1.25).abs() < f64::EPSILON);
    }
}
