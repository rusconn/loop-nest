/// Playback volume in percent: `0..=100`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Volume(u8);

impl Volume {
    const MIN: u8 = 0;
    const MAX: u8 = 100;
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

    /// The volume as a gain multiplier (`100` → `1.0`), for the audio engine.
    /// The square of the linear value: perceived loudness is
    /// logarithmic, so a linear gain leaves the top of the range
    /// feeling unresponsive (100 → 80 would be only −1.9 dB).
    #[must_use]
    pub fn as_rate(self) -> f64 {
        let linear = f64::from(self.0) / 100.0;
        linear * linear
    }
}

impl Default for Volume {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_into_range() {
        assert_eq!(Volume::new(40).get(), 40);
        assert_eq!(Volume::new(250).get(), 100);
        assert_eq!(Volume::default().get(), 100);
        assert!((Volume::new(40).as_rate() - 0.16).abs() < f64::EPSILON);
        assert!((Volume::new(0).as_rate() - 0.0).abs() < f64::EPSILON);
        assert!((Volume::new(100).as_rate() - 1.0).abs() < f64::EPSILON);
    }
}
