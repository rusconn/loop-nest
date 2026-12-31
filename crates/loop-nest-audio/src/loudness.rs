//! Integrated loudness measurement (ITU-R BS.1770), for volume
//! normalization. Streaming: the whole track is decoded once, but
//! only per-block energies are kept.

use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use crate::{Feeder, Result, probe::probe_track};

pub struct Loudness {
    /// Gated integrated loudness of the whole track, in LUFS.
    pub integrated_lufs: f64,
    /// Gated integrated loudness of the loop region, when the track
    /// has one, in LUFS.
    pub loop_lufs: Option<f64>,
    /// Sample peak of the whole track, in dBFS.
    pub peak_dbfs: f64,
    pub frames: u64,
}

/// Measure a track's loudness by decoding it once.
///
/// # Errors
/// Returns the probe/feeder errors for unreadable files.
pub fn measure_loudness(path: &Path) -> Result<Loudness> {
    measure_loudness_cancellable(path, &AtomicBool::new(false))
}

/// Like `measure_loudness`, but stops early when `cancel` is set,
/// returning an error.
///
/// # Errors
/// Returns the probe/feeder errors for unreadable files, or an
/// error when cancelled.
pub fn measure_loudness_cancellable(path: &Path, cancel: &AtomicBool) -> Result<Loudness> {
    let (params, track_id, info) = probe_track(path)?;
    let mut feeder = Feeder::open(path, &params, track_id)?;
    let channels = feeder.channels();
    let sample_rate = feeder.sample_rate();

    let mut whole = Meter::new(sample_rate, channels);
    let mut loop_meter = info
        .loop_start
        .zip(info.loop_end)
        .filter(|(start, end)| end > start)
        .map(|_| Meter::new(sample_rate, channels));
    let loop_region = info.loop_start.zip(info.loop_end);

    let mut peak = 0f32;
    let mut frames = 0u64;
    let mut samples = Vec::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(crate::Error::Cancelled);
        }
        let start = feeder.take_into(8192, &mut samples);
        if samples.is_empty() {
            break;
        }
        let chunk_frames = (samples.len() / channels) as u64;
        for &sample in &samples {
            peak = peak.max(sample.abs());
        }
        whole.feed(&samples);
        if let (Some(meter), Some((loop_start, loop_end))) = (&mut loop_meter, loop_region) {
            let from = loop_start.max(start);
            let to = loop_end.min(start + chunk_frames);
            if to > from {
                let a = ((from - start) as usize) * channels;
                let b = ((to - start) as usize) * channels;
                meter.feed(&samples[a..b]);
            }
        }
        frames += chunk_frames;
    }

    Ok(Loudness {
        integrated_lufs: whole.integrated(),
        loop_lufs: loop_meter.map(|meter| meter.integrated()),
        peak_dbfs: 20.0 * f64::from(peak).log10(),
        frames,
    })
}

/// The gain multiplier that brings a track measured at `lufs` to
/// `target_lufs`, capped so its sample peak stays at or below
/// -1 dBFS. Unity for non-finite measurements (silence, or material
/// too short to measure).
#[must_use]
pub fn normalization_gain(lufs: f64, peak_dbfs: f64, target_lufs: f64) -> f64 {
    if !lufs.is_finite() {
        return 1.0;
    }
    let gain_db = (target_lufs - lufs).min(-1.0 - peak_dbfs);
    10f64.powf(gain_db / 20.0)
}

/// K-weighting filters plus 400 ms block energies for one stream.
struct Meter {
    channels: usize,
    filters: Vec<[Biquad; 2]>,
    block_frames: usize,
    hop_frames: usize,
    // Sum of squared filtered samples per channel-weighted frame,
    // accumulated for the current hop; blocks are four hops.
    hop_energy: f64,
    hop_count: usize,
    hop_energies: Vec<f64>,
}

impl Meter {
    fn new(sample_rate: u32, channels: usize) -> Meter {
        let shelf = Biquad::high_shelf(sample_rate);
        let highpass = Biquad::highpass(sample_rate);
        Meter {
            channels,
            filters: (0..channels).map(|_| [shelf, highpass]).collect(),
            block_frames: (sample_rate as usize * 400) / 1000,
            hop_frames: (sample_rate as usize * 100) / 1000,
            hop_energy: 0.0,
            hop_count: 0,
            hop_energies: Vec::new(),
        }
    }

    fn feed(&mut self, samples: &[f32]) {
        for frame in samples.chunks_exact(self.channels) {
            let mut energy = 0.0;
            for (channel, &sample) in frame.iter().enumerate() {
                let [pre, rlb] = &mut self.filters[channel];
                let weighted = rlb.process(pre.process(f64::from(sample)));
                energy += weighted * weighted;
            }
            self.hop_energy += energy;
            self.hop_count += 1;
            if self.hop_count == self.hop_frames {
                self.hop_energies.push(self.hop_energy);
                self.hop_energy = 0.0;
                self.hop_count = 0;
            }
        }
    }

    /// Gated integrated loudness in LUFS; -inf for silence or for
    /// material shorter than one block.
    fn integrated(&self) -> f64 {
        // Block energies: mean square over each 400 ms window.
        let blocks: Vec<f64> = self
            .hop_energies
            .windows(4)
            .map(|hops| hops.iter().sum::<f64>() / self.block_frames as f64)
            .collect();
        gated_loudness(&blocks)
    }
}

fn block_loudness(mean_square: f64) -> f64 {
    -0.691 + 10.0 * mean_square.log10()
}

fn gated_loudness(blocks: &[f64]) -> f64 {
    let above_absolute: Vec<f64> = blocks
        .iter()
        .copied()
        .filter(|&energy| block_loudness(energy) > -70.0)
        .collect();
    if above_absolute.is_empty() {
        return f64::NEG_INFINITY;
    }
    let ungated = block_loudness(mean(&above_absolute));
    let relative_threshold = ungated - 10.0;
    let gated: Vec<f64> = above_absolute
        .into_iter()
        .filter(|&energy| block_loudness(energy) > relative_threshold)
        .collect();
    block_loudness(mean(&gated))
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

#[derive(Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    x: [f64; 2],
    y: [f64; 2],
}

impl Biquad {
    fn process(&mut self, input: f64) -> f64 {
        let output = self.b[0] * input + self.b[1] * self.x[0] + self.b[2] * self.x[1]
            - self.a[0] * self.y[0]
            - self.a[1] * self.y[1];
        self.x = [input, self.x[0]];
        self.y = [output, self.y[0]];
        output
    }

    /// BS.1770 pre-filter (high shelf), RBJ cookbook form.
    fn high_shelf(sample_rate: u32) -> Biquad {
        let f0 = 1_681.974_450_955_533;
        let gain_db = 3.999_843_853_973_347;
        let q = 0.707_175_236_955_419_6;
        let a = 10f64.powf(gain_db / 40.0);
        let w = 2.0 * std::f64::consts::PI * f0 / f64::from(sample_rate);
        let alpha = w.sin() / (2.0 * q);
        let cos = w.cos();
        let sqrt_a = a.sqrt();
        let b0 = a * ((a + 1.0) + (a - 1.0) * cos + 2.0 * sqrt_a * alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos - 2.0 * sqrt_a * alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cos + 2.0 * sqrt_a * alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos);
        let a2 = (a + 1.0) - (a - 1.0) * cos - 2.0 * sqrt_a * alpha;
        Biquad::normalized([b0, b1, b2], [a0, a1, a2])
    }

    /// BS.1770 RLB weighting (highpass), RBJ cookbook form.
    fn highpass(sample_rate: u32) -> Biquad {
        let f0 = 38.135_470_876_024_44;
        let q = 0.500_327_037_323_877_3;
        let w = 2.0 * std::f64::consts::PI * f0 / f64::from(sample_rate);
        let alpha = w.sin() / (2.0 * q);
        let cos = w.cos();
        let b0 = f64::midpoint(1.0, cos);
        let b1 = -(1.0 + cos);
        let b2 = b0;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos;
        let a2 = 1.0 - alpha;
        Biquad::normalized([b0, b1, b2], [a0, a1, a2])
    }

    fn normalized(b: [f64; 3], a: [f64; 3]) -> Biquad {
        Biquad {
            b: [b[0] / a[0], b[1] / a[0], b[2] / a[0]],
            a: [a[1] / a[0], a[2] / a[0]],
            x: [0.0; 2],
            y: [0.0; 2],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_brings_loudness_to_target() {
        // -8 LUFS needs -10 dB to reach -18.
        let gain = normalization_gain(-8.0, -3.0, -18.0);
        assert!((gain - 10f64.powf(-0.5)).abs() < 1e-12);
    }

    #[test]
    fn gain_is_capped_by_peak() {
        // -20 LUFS would take +2 dB, but the -0.5 dBFS peak caps
        // the gain at -0.5 dB.
        let gain = normalization_gain(-20.0, -0.5, -18.0);
        assert!((gain - 10f64.powf(-0.5 / 20.0)).abs() < 1e-12);
    }

    #[test]
    fn gain_follows_the_target() {
        // The same -8 LUFS track needs only -6 dB to reach -14.
        let gain = normalization_gain(-8.0, -3.0, -14.0);
        assert!((gain - 10f64.powf(-6.0 / 20.0)).abs() < 1e-12);
    }

    #[test]
    fn gain_is_unity_for_silence() {
        assert!(
            (normalization_gain(f64::NEG_INFINITY, f64::NEG_INFINITY, -18.0) - 1.0).abs()
                < f64::EPSILON
        );
    }
}
