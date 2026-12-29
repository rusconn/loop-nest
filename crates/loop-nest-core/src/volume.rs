/// Playback volume in percent: `50..=150` in steps of 5,
/// default 100. The range matches pitch; silence is the
/// mute's job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Volume(u8);

impl Volume {
    const MIN: u8 = 50;
    const MAX: u8 = 150;
    const DEFAULT: Self = Self(100);

    /// Creates a value from a raw number (as read from storage),
    /// snapped to the nearest step of 5 and clamped into range.
    #[must_use]
    pub fn new(value: u64) -> Self {
        let clamped = u8::try_from(value)
            .unwrap_or(u8::MAX)
            .clamp(Self::MIN, Self::MAX);
        Self((clamped + 2) / 5 * 5)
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
        assert_eq!(Volume::new(97).get(), 95);
        assert_eq!(Volume::new(98).get(), 100);
        assert_eq!(Volume::new(40).get(), 50);
        assert_eq!(Volume::new(250).get(), 150);
        assert_eq!(Volume::default().get(), 100);
        assert!((Volume::new(50).as_rate() - 0.25).abs() < f64::EPSILON);
        assert!((Volume::new(150).as_rate() - 2.25).abs() < f64::EPSILON);
        assert!((Volume::new(100).as_rate() - 1.0).abs() < f64::EPSILON);
    }
}
