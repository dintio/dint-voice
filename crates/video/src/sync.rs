//! A/V sync helpers: clock timestamps → track offsets, media time of audio
//! and video, and drift measurement over sync points.
//!
//! All tracks share one [`dint_core::RecordingClock`]. Audio media time is
//! `samples / rate`; video media time is `frames / fps` (the pacer makes video
//! constant frame rate). Drift is media time minus elapsed clock time.

use dint_core::TrackKind;
use serde::{Deserialize, Serialize};

use crate::frame::Fps;

/// Lip-sync tolerance (ITU-R BT.1359, our target over 2 hours).
pub const LIPSYNC_TOLERANCE_NS: u64 = 40_000_000;

/// Signed offset of `ts_ns` relative to `t0_ns`.
pub fn offset_ns(ts_ns: u64, t0_ns: u64) -> i64 {
    if ts_ns >= t0_ns {
        i64::try_from(ts_ns - t0_ns).unwrap_or(i64::MAX)
    } else {
        -i64::try_from(t0_ns - ts_ns).unwrap_or(i64::MAX)
    }
}

/// Start offset of each track relative to the earliest track start, e.g.
/// for ffmpeg's `-itsoffset` when muxing/exporting.
pub fn track_offsets(starts: &[(TrackKind, u64)]) -> Vec<(TrackKind, u64)> {
    let Some(t0) = starts.iter().map(|(_, t)| *t).min() else { return Vec::new() };
    starts.iter().map(|(k, t)| (*k, t - t0)).collect()
}

pub fn samples_to_ns(samples: u64, rate: u32) -> u64 {
    if rate == 0 {
        return 0;
    }
    (u128::from(samples) * 1_000_000_000 / u128::from(rate)) as u64
}

pub fn ns_to_samples(ns: u64, rate: u32) -> u64 {
    (u128::from(ns) * u128::from(rate) / 1_000_000_000) as u64
}

pub fn frames_to_ns(frames: u64, fps: Fps) -> u64 {
    fps.pts_ns(frames)
}

/// Video media time minus audio media time (positive: video ahead).
pub fn av_offset_ns(video_frames: u64, fps: Fps, audio_samples: u64, rate: u32) -> i64 {
    let v = frames_to_ns(video_frames, fps);
    let a = samples_to_ns(audio_samples, rate);
    offset_ns(v, a)
}

pub fn within_lipsync(offset_ns: i64) -> bool {
    offset_ns.unsigned_abs() <= LIPSYNC_TOLERANCE_NS
}

/// (media time, clock time) pair, logged every 10 s per track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPoint {
    pub media_ns: u64,
    /// Active clock time (pauses excluded) since t0.
    pub clock_ns: u64,
}

/// Measures how a track's media time drifts against the clock.
#[derive(Debug, Clone, Default)]
pub struct DriftMeter {
    points: Vec<SyncPoint>,
}

impl DriftMeter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, media_ns: u64, clock_ns: u64) {
        self.points.push(SyncPoint { media_ns, clock_ns });
    }

    pub fn points(&self) -> &[SyncPoint] {
        &self.points
    }

    /// Drift at the last point (media − clock), relative to the first point.
    pub fn drift_ns(&self) -> i64 {
        match (self.points.first(), self.points.last()) {
            (Some(a), Some(b)) => offset_ns(b.media_ns, a.media_ns) - offset_ns(b.clock_ns, a.clock_ns),
            _ => 0,
        }
    }

    /// Largest |media − clock| over all points, relative to the first.
    pub fn max_abs_drift_ns(&self) -> u64 {
        let Some(a) = self.points.first() else { return 0 };
        self.points
            .iter()
            .map(|p| (offset_ns(p.media_ns, a.media_ns) - offset_ns(p.clock_ns, a.clock_ns)).unsigned_abs())
            .max()
            .unwrap_or(0)
    }

    /// Clock-rate error in parts per million (least squares slope − 1).
    /// Positive: media runs fast. `None` with fewer than two distinct points.
    pub fn rate_ppm(&self) -> Option<f64> {
        let n = self.points.len();
        if n < 2 {
            return None;
        }
        let a = self.points[0];
        let xs: Vec<f64> = self.points.iter().map(|p| offset_ns(p.clock_ns, a.clock_ns) as f64).collect();
        let ys: Vec<f64> = self.points.iter().map(|p| offset_ns(p.media_ns, a.media_ns) as f64).collect();
        let mx = xs.iter().sum::<f64>() / n as f64;
        let my = ys.iter().sum::<f64>() / n as f64;
        let sxx: f64 = xs.iter().map(|x| (x - mx).powi(2)).sum();
        if sxx == 0.0 {
            return None;
        }
        let sxy: f64 = xs.iter().zip(&ys).map(|(x, y)| (x - mx) * (y - my)).sum();
        Some((sxy / sxx - 1.0) * 1e6)
    }

    /// Resampler correction for an audio track: output/input rate ratio that
    /// cancels the measured drift (1.0 when within `deadband_ns`).
    pub fn resample_correction(&self, deadband_ns: u64) -> f64 {
        if self.drift_ns().unsigned_abs() <= deadband_ns {
            return 1.0;
        }
        self.rate_ppm().map_or(1.0, |ppm| 1.0 / (1.0 + ppm / 1e6))
    }

    /// Projected drift after `duration_ns` of clock time at the measured rate.
    pub fn projected_drift_ns(&self, duration_ns: u64) -> Option<i64> {
        self.rate_ppm().map(|ppm| (duration_ns as f64 * ppm / 1e6).round() as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets() {
        assert_eq!(offset_ns(1500, 1000), 500);
        assert_eq!(offset_ns(1000, 1500), -500);
        let t = track_offsets(&[
            (TrackKind::Screen, 1_050),
            (TrackKind::Microphone, 1_000),
            (TrackKind::System, 1_020),
        ]);
        assert_eq!(t, vec![(TrackKind::Screen, 50), (TrackKind::Microphone, 0), (TrackKind::System, 20)]);
        assert!(track_offsets(&[]).is_empty());
    }

    #[test]
    fn media_time_conversions() {
        assert_eq!(samples_to_ns(16_000, 16_000), 1_000_000_000);
        assert_eq!(samples_to_ns(1, 48_000), 20_833);
        assert_eq!(samples_to_ns(5, 0), 0);
        assert_eq!(ns_to_samples(7_200_000_000_000, 48_000), 345_600_000);
        // 2 h: 216 000 frames at 30 fps vs 115 200 000 samples at 16 kHz → in sync.
        let off = av_offset_ns(216_000, Fps::new(30), 115_200_000, 16_000);
        assert_eq!(off, 0);
        // One frame ahead is within tolerance, two frames are not at 25 fps.
        assert!(within_lipsync(av_offset_ns(1, Fps::new(30), 0, 16_000)));
        assert!(!within_lipsync(av_offset_ns(2, Fps::new(25), 0, 16_000)));
        assert!(within_lipsync(-40_000_000) && !within_lipsync(-40_000_001));
    }

    #[test]
    fn drift_meter_measures_rate_error() {
        let mut m = DriftMeter::new();
        assert_eq!(m.drift_ns(), 0);
        assert_eq!(m.rate_ppm(), None);
        // An audio device running 100 ppm fast, sync point every 10 s.
        for i in 0..=12u64 {
            let clock = 5_000_000 + i * 10_000_000_000;
            let media = i * 10_000_000_000 + i * 1_000_000; // +1 ms per 10 s
            m.add(media, clock);
        }
        assert_eq!(m.drift_ns(), 12_000_000);
        assert_eq!(m.max_abs_drift_ns(), 12_000_000);
        let ppm = m.rate_ppm().unwrap();
        assert!((ppm - 100.0).abs() < 1e-6, "{ppm}");
        let two_h = m.projected_drift_ns(7_200_000_000_000).unwrap();
        assert_eq!(two_h, 720_000_000);
        let corr = m.resample_correction(20_000_000);
        assert_eq!(corr, 1.0, "inside dead band");
        let corr = m.resample_correction(5_000_000);
        assert!((corr - 1.0 / 1.0001).abs() < 1e-12);
    }

    #[test]
    fn drift_meter_handles_degenerate_input() {
        let mut m = DriftMeter::new();
        m.add(10, 10);
        m.add(20, 10);
        assert_eq!(m.rate_ppm(), None);
        assert_eq!(m.drift_ns(), 10);
    }
}
