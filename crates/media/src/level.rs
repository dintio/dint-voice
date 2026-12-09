//! Level metering and silence detection on mono f32 PCM.

use std::ops::Range;

/// Floor for dBFS values (digital silence).
pub const MIN_DBFS: f32 = -100.0;
/// A sample at or above this magnitude counts as clipped.
pub const CLIP_THRESHOLD: f32 = 0.999;

/// Linear amplitude → dBFS (clamped at [`MIN_DBFS`]).
pub fn to_dbfs(amplitude: f32) -> f32 {
    if amplitude <= 0.0 { MIN_DBFS } else { (20.0 * amplitude.log10()).max(MIN_DBFS) }
}

/// dBFS → linear amplitude.
pub fn from_dbfs(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// RMS of a block (0 for an empty block).
pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    (sum / samples.len() as f64).sqrt() as f32
}

/// Fraction of adjacent sample pairs that change sign (0..=1).
pub fn zero_crossing_rate(samples: &[f32]) -> f32 {
    if samples.len() < 2 {
        return 0.0;
    }
    let crossings = samples.windows(2).filter(|w| (w[0] >= 0.0) != (w[1] >= 0.0)).count();
    crossings as f32 / (samples.len() - 1) as f32
}

/// One meter reading, for the live overlay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LevelReading {
    /// RMS of the last block in dBFS.
    pub rms_dbfs: f32,
    /// Absolute peak of the last block in dBFS.
    pub peak_dbfs: f32,
    /// Peak-hold value: follows peaks up instantly, falls back slowly.
    pub peak_hold_dbfs: f32,
    /// The last block contained clipped samples.
    pub clipped: bool,
}

/// Live level meter: RMS, peak with hold/decay and clipping detection.
#[derive(Debug, Clone)]
pub struct LevelMeter {
    sample_rate: u32,
    /// Fall rate of the peak-hold indicator.
    decay_db_per_sec: f32,
    peak_hold: f32,
    clipped_samples: u64,
    total_samples: u64,
    last: LevelReading,
}

impl LevelMeter {
    pub fn new(sample_rate: u32) -> Self {
        Self::with_decay(sample_rate, 20.0)
    }

    pub fn with_decay(sample_rate: u32, decay_db_per_sec: f32) -> Self {
        let silent = LevelReading {
            rms_dbfs: MIN_DBFS,
            peak_dbfs: MIN_DBFS,
            peak_hold_dbfs: MIN_DBFS,
            clipped: false,
        };
        Self {
            sample_rate: sample_rate.max(1),
            decay_db_per_sec,
            peak_hold: MIN_DBFS,
            clipped_samples: 0,
            total_samples: 0,
            last: silent,
        }
    }

    pub fn push(&mut self, block: &[f32]) -> LevelReading {
        let peak = block.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let clipped = block.iter().filter(|s| s.abs() >= CLIP_THRESHOLD).count() as u64;
        let peak_db = to_dbfs(peak);
        let elapsed = block.len() as f32 / self.sample_rate as f32;
        self.peak_hold = (self.peak_hold - self.decay_db_per_sec * elapsed).max(peak_db).max(MIN_DBFS);
        self.clipped_samples += clipped;
        self.total_samples += block.len() as u64;
        self.last = LevelReading {
            rms_dbfs: to_dbfs(rms(block)),
            peak_dbfs: peak_db,
            peak_hold_dbfs: self.peak_hold,
            clipped: clipped > 0,
        };
        self.last
    }

    pub fn last(&self) -> LevelReading {
        self.last
    }

    /// Clipped samples since creation/reset.
    pub fn clipped_samples(&self) -> u64 {
        self.clipped_samples
    }

    pub fn total_samples(&self) -> u64 {
        self.total_samples
    }

    pub fn reset(&mut self) {
        *self = Self::with_decay(self.sample_rate, self.decay_db_per_sec);
    }
}

/// Streaming silence detector: tracks how long the input has been below a
/// threshold (used for hands-free auto-stop and "nothing heard").
#[derive(Debug, Clone)]
pub struct SilenceDetector {
    sample_rate: u32,
    threshold_dbfs: f32,
    /// Analysis block (10 ms).
    block: usize,
    pending: Vec<f32>,
    silent_samples: u64,
    heard_sound: bool,
}

impl SilenceDetector {
    pub fn new(sample_rate: u32, threshold_dbfs: f32) -> Self {
        let block = (sample_rate as usize / 100).max(1);
        Self {
            sample_rate: sample_rate.max(1),
            threshold_dbfs,
            block,
            pending: Vec::with_capacity(block),
            silent_samples: 0,
            heard_sound: false,
        }
    }

    pub fn push(&mut self, samples: &[f32]) {
        for &s in samples {
            self.pending.push(s);
            if self.pending.len() == self.block {
                if to_dbfs(rms(&self.pending)) < self.threshold_dbfs {
                    self.silent_samples += self.block as u64;
                } else {
                    self.silent_samples = 0;
                    self.heard_sound = true;
                }
                self.pending.clear();
            }
        }
    }

    /// Length of the current silent run.
    pub fn silence_ms(&self) -> u64 {
        self.silent_samples * 1000 / u64::from(self.sample_rate)
    }

    /// True once at least `ms` of continuous silence has been seen.
    pub fn is_silent_for(&self, ms: u64) -> bool {
        self.silence_ms() >= ms
    }

    /// True if any block so far was above the threshold.
    pub fn heard_sound(&self) -> bool {
        self.heard_sound
    }

    pub fn reset(&mut self) {
        self.pending.clear();
        self.silent_samples = 0;
        self.heard_sound = false;
    }
}

/// Sample range without leading/trailing silence (10 ms blocks below
/// `threshold_dbfs`), padded by `pad_ms` on each side. `None` if all silent.
pub fn trim_silence(
    samples: &[f32],
    sample_rate: u32,
    threshold_dbfs: f32,
    pad_ms: u64,
) -> Option<Range<usize>> {
    let block = (sample_rate as usize / 100).max(1);
    let loud = |c: &[f32]| to_dbfs(rms(c)) >= threshold_dbfs;
    let first = samples.chunks(block).position(loud)?;
    let last = samples.chunks(block).rposition(loud)?;
    let pad = (pad_ms * u64::from(sample_rate) / 1000) as usize;
    let start = (first * block).saturating_sub(pad);
    let end = ((last + 1) * block + pad).min(samples.len());
    Some(start..end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal;

    #[test]
    fn db_conversions() {
        assert_eq!(to_dbfs(0.0), MIN_DBFS);
        assert!((to_dbfs(1.0)).abs() < 1e-6);
        assert!((to_dbfs(0.5) + 6.0206).abs() < 1e-3);
        assert!((from_dbfs(-6.0206) - 0.5).abs() < 1e-4);
        assert_eq!(rms(&[]), 0.0);
    }

    #[test]
    fn zcr_distinguishes_tone_and_noise() {
        let tone = signal::sine(200.0, 0.5, 16_000, 100);
        let noise = signal::white_noise(0.5, 16_000, 100, 1);
        let ztone = zero_crossing_rate(&tone.samples);
        assert!((ztone - 400.0 / 16_000.0).abs() < 0.005, "{ztone}");
        assert!(zero_crossing_rate(&noise.samples) > 0.4);
    }

    #[test]
    fn meter_sine_rms_peak() {
        let mut m = LevelMeter::new(16_000);
        let r = m.push(&signal::sine(1000.0, 0.5, 16_000, 100).samples);
        assert!((r.peak_dbfs + 6.02).abs() < 0.1, "{r:?}");
        assert!((r.rms_dbfs + 9.03).abs() < 0.1, "{r:?}");
        assert!(!r.clipped);
        // Peak hold decays at 20 dB/s: after 500 ms of silence, ~10 dB lower.
        let r = m.push(&signal::silence(16_000, 500).samples);
        assert_eq!(r.rms_dbfs, MIN_DBFS);
        assert!((r.peak_hold_dbfs - (-16.02)).abs() < 0.2, "{r:?}");
    }

    #[test]
    fn meter_detects_clipping() {
        let mut m = LevelMeter::new(16_000);
        let mut hot = signal::sine(100.0, 1.5, 16_000, 100).samples;
        hot.iter_mut().for_each(|s| *s = s.clamp(-1.0, 1.0));
        let r = m.push(&hot);
        assert!(r.clipped);
        assert!(m.clipped_samples() > 100);
        m.reset();
        assert_eq!(m.clipped_samples(), 0);
        assert_eq!(m.last().peak_dbfs, MIN_DBFS);
    }

    #[test]
    fn silence_detector_tracks_runs() {
        let mut d = SilenceDetector::new(16_000, -50.0);
        d.push(&signal::silence(16_000, 300).samples);
        assert_eq!(d.silence_ms(), 300);
        assert!(!d.heard_sound());
        d.push(&signal::sine(200.0, 0.3, 16_000, 200).samples);
        assert_eq!(d.silence_ms(), 0);
        assert!(d.heard_sound());
        // Feed in odd-sized chunks.
        for c in signal::silence(16_000, 2100).samples.chunks(77) {
            d.push(c);
        }
        assert!(d.is_silent_for(2000));
        d.reset();
        assert!(!d.heard_sound());
    }

    #[test]
    fn trim_leading_and_trailing_silence() {
        let a = signal::concat(&[
            signal::silence(16_000, 500),
            signal::sine(300.0, 0.4, 16_000, 1000),
            signal::silence(16_000, 700),
        ]);
        let r = trim_silence(&a.samples, 16_000, -45.0, 0).unwrap();
        assert_eq!(r, 8000..24_000);
        let padded = trim_silence(&a.samples, 16_000, -45.0, 100).unwrap();
        assert_eq!(padded, 6400..25_600);
        assert!(trim_silence(&signal::silence(16_000, 100).samples, 16_000, -45.0, 0).is_none());
    }
}
