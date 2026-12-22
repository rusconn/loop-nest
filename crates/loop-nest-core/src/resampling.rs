use std::str::FromStr;

/// How pitch changes and sample-rate conversion are resampled.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Resampling {
    /// Linear interpolation: a fraction of a sinc resampler's
    /// CPU cost, with no anti-aliasing filter, so pitching up
    /// folds high frequencies back down.
    #[default]
    Linear,
    /// A windowed sinc resampler: transparent, at roughly twice
    /// the CPU cost while resampling.
    Sinc,
}

impl Resampling {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Sinc => "sinc",
        }
    }
}

impl FromStr for Resampling {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "linear" => Ok(Self::Linear),
            "sinc" => Ok(Self::Sinc),
            _ => Err(()),
        }
    }
}
