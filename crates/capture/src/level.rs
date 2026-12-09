//! Input level monitoring: preflight meter in Arming and per-track warnings
//! while recording (long silence, exact digital zero, clipping).
//!
//! Time is measured in samples (media time), so the monitor is deterministic
//! and needs no clock.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Convert a linear amplitude to dBFS (`-inf` for 0).
pub fn to_dbfs(linear: f32) -> f32 {
    if linear <= 0.0 { f32::NEG_INFINITY } else { 20.0 * linear.log10() }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LevelConfig {
    /// Below this RMS level a block counts as silent.
    pub silence_dbfs: f32,
    /// Warn after this much continuous silence.
    pub silence_after: Duration,
    /// Samples above this peak level count as clipped.
    pub clip_dbfs: f32,
    /// Warn when more than this fraction of a block clips.
    pub clip_fraction: f32,
    /// Analysis block length.
    pub block: Duration,
}

impl Default for LevelConfig {
    fn default() -> Self {
        Self {
            silence_dbfs: -60.0,
            silence_after: Duration::from_secs(5),
            clip_dbfs: -1.0,
            clip_fraction: 0.01,
            block: Duration::from_millis(100),
        }
    }
}

impl LevelConfig {
    /// Settings for system audio: silence is normal, warn only after 30 s.
    pub fn system_audio() -> Self {
        Self { silence_after: Duration::from_secs(30), ..Self::default() }
    }
}

/// A level problem, reported once per episode.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LevelWarning {
    /// Input below the silence threshold for `secs` seconds ("Muted?").
    Silence { secs: f32, rms_dbfs: f32 },
    /// Exact digital zero: muted, privacy switch or denied permission.
    DigitalSilence { secs: f32 },
    /// Too many samples near full scale.
    Clipping { fraction: f32 },
    /// Sound is back after a silence warning.
    SoundResumed,
}

/// Current meter values for the UI.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct LevelReading {
    pub rms_dbfs: f32,
    pub peak_dbfs: f32,
}

/// Streaming level monitor for one track.
#[derive(Debug, Clone)]
pub struct LevelMonitor {
    cfg: LevelConfig,
    block_len: usize,
    sample_rate: u32,
    // Current block.
    sum_sq: f64,
    peak: f32,
    clipped: usize,
    nonzero: bool,
    n: usize,
    // Episode state.
    silent_samples: u64,
    zero_samples: u64,
    max_silent_rms: f32,
    silence_warned: bool,
    zero_warned: bool,
    clipping_warned: bool,
    last: LevelReading,
}

impl LevelMonitor {
    pub fn new(sample_rate: u32, cfg: LevelConfig) -> Self {
        let block_len = ((u128::from(sample_rate) * cfg.block.as_nanos() / 1_000_000_000) as usize).max(1);
        Self {
            cfg,
            block_len,
            sample_rate: sample_rate.max(1),
            sum_sq: 0.0,
            peak: 0.0,
            clipped: 0,
            nonzero: false,
            n: 0,
            silent_samples: 0,
            zero_samples: 0,
            max_silent_rms: 0.0,
            silence_warned: false,
            zero_warned: false,
            clipping_warned: false,
            last: LevelReading { rms_dbfs: f32::NEG_INFINITY, peak_dbfs: f32::NEG_INFINITY },
        }
    }

    /// Meter values of the last complete block.
    pub fn reading(&self) -> LevelReading {
        self.last
    }

    /// Whether the input has been silent long enough to warn.
    pub fn is_silent(&self) -> bool {
        self.silence_warned || self.zero_warned
    }

    pub fn push(&mut self, samples: &[f32]) -> Vec<LevelWarning> {
        let clip = 10f32.powf(self.cfg.clip_dbfs / 20.0);
        let mut out = Vec::new();
        for &s in samples {
            let a = s.abs();
            self.sum_sq += f64::from(s) * f64::from(s);
            self.peak = self.peak.max(a);
            if a >= clip {
                self.clipped += 1;
            }
            self.nonzero |= s != 0.0;
            self.n += 1;
            if self.n == self.block_len {
                self.end_block(&mut out);
            }
        }
        out
    }

    fn end_block(&mut self, out: &mut Vec<LevelWarning>) {
        let rms = (self.sum_sq / self.n as f64).sqrt() as f32;
        self.last = LevelReading { rms_dbfs: to_dbfs(rms), peak_dbfs: to_dbfs(self.peak) };
        let n = self.n as u64;
        let secs = |samples: u64| samples as f32 / self.sample_rate as f32;
        let silence_after = self.cfg.silence_after.as_secs_f32();

        if !self.nonzero {
            self.zero_samples += n;
            self.silent_samples += n;
            if !self.zero_warned && secs(self.zero_samples) >= silence_after {
                self.zero_warned = true;
                out.push(LevelWarning::DigitalSilence { secs: secs(self.zero_samples) });
            }
        } else if self.last.rms_dbfs < self.cfg.silence_dbfs {
            self.zero_samples = 0;
            self.silent_samples += n;
            self.max_silent_rms = self.max_silent_rms.max(rms);
            if !self.silence_warned && !self.zero_warned && secs(self.silent_samples) >= silence_after {
                self.silence_warned = true;
                out.push(LevelWarning::Silence {
                    secs: secs(self.silent_samples),
                    rms_dbfs: to_dbfs(self.max_silent_rms),
                });
            }
        } else {
            if self.silence_warned || self.zero_warned {
                out.push(LevelWarning::SoundResumed);
            }
            self.silent_samples = 0;
            self.zero_samples = 0;
            self.max_silent_rms = 0.0;
            self.silence_warned = false;
            self.zero_warned = false;
        }

        let fraction = self.clipped as f32 / self.n as f32;
        if fraction > self.cfg.clip_fraction {
            if !self.clipping_warned {
                self.clipping_warned = true;
                out.push(LevelWarning::Clipping { fraction });
            }
        } else {
            self.clipping_warned = false;
        }

        self.sum_sq = 0.0;
        self.peak = 0.0;
        self.clipped = 0;
        self.nonzero = false;
        self.n = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 1000;

    fn tone(amp: f32, secs: f32) -> Vec<f32> {
        (0..(RATE as f32 * secs) as usize).map(|i| if i % 2 == 0 { amp } else { -amp }).collect()
    }

    #[test]
    fn dbfs_conversion() {
        assert_eq!(to_dbfs(1.0), 0.0);
        assert!((to_dbfs(0.1) + 20.0).abs() < 1e-4);
        assert_eq!(to_dbfs(0.0), f32::NEG_INFINITY);
    }

    #[test]
    fn warns_after_five_seconds_of_quiet_input_once() {
        let mut m = LevelMonitor::new(RATE, LevelConfig::default());
        assert!(m.push(&tone(0.0001, 4.9)).is_empty()); // -80 dBFS
        let w = m.push(&tone(0.0001, 0.2));
        assert!(
            matches!(w[..], [LevelWarning::Silence { secs, rms_dbfs }] if secs >= 5.0 && rms_dbfs < -60.0)
        );
        assert!(m.is_silent());
        assert!(m.push(&tone(0.0001, 10.0)).is_empty(), "only once per episode");
        assert_eq!(m.push(&tone(0.3, 0.1)), vec![LevelWarning::SoundResumed]);
        assert!(!m.is_silent());
    }

    #[test]
    fn digital_zero_is_its_own_case() {
        let mut m = LevelMonitor::new(RATE, LevelConfig::default());
        let w = m.push(&vec![0.0; 5 * RATE as usize]);
        assert_eq!(w, vec![LevelWarning::DigitalSilence { secs: 5.0 }]);
        assert_eq!(m.reading().rms_dbfs, f32::NEG_INFINITY);
    }

    #[test]
    fn speech_with_short_pauses_never_warns() {
        let mut m = LevelMonitor::new(RATE, LevelConfig::default());
        for _ in 0..20 {
            assert!(m.push(&tone(0.2, 1.0)).is_empty());
            assert!(m.push(&tone(0.00001, 4.5)).is_empty());
        }
        assert!((m.reading().rms_dbfs - to_dbfs(0.00001)).abs() < 0.1);
    }

    #[test]
    fn clipping_warning() {
        let mut m = LevelMonitor::new(RATE, LevelConfig::default());
        assert!(m.push(&tone(0.5, 1.0)).is_empty());
        let w = m.push(&tone(1.0, 0.1));
        assert!(matches!(w[..], [LevelWarning::Clipping { fraction }] if fraction > 0.9));
        assert!(m.push(&tone(1.0, 0.5)).is_empty(), "no repeat while still clipping");
        assert!(m.push(&tone(0.5, 0.1)).is_empty());
        assert_eq!(m.push(&tone(1.0, 0.1)).len(), 1, "new episode");
    }

    #[test]
    fn system_audio_tolerates_longer_silence() {
        let mut m = LevelMonitor::new(RATE, LevelConfig::system_audio());
        assert!(m.push(&tone(0.0001, 29.0)).is_empty());
        assert_eq!(m.push(&tone(0.0001, 1.1)).len(), 1);
    }
}
