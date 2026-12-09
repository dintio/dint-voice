//! Voice activity detection behind one [`Vad`] trait.
//!
//! - [`EarshotVad`]: the `earshot` crate (pure Rust, 16 kHz, 256-sample frames).
//!   The light fallback when no Silero model (via `transcribe-cpp` in
//!   `dint-engine`) is available.
//! - [`EnergyVad`]: WebRTC-style energy + zero-crossing detector with an
//!   adaptive noise floor. No model, any sample rate; last-resort fallback.
//!
//! [`VadSegmenter`] turns per-frame decisions from any `Vad` into speech
//! segments with hangover and minimum durations; [`speech_segments`] does
//! this for a whole buffer.

use std::ops::Range;

use crate::level::{rms, to_dbfs, zero_crossing_rate};

/// Frame-based voice activity detector.
pub trait Vad: Send {
    /// Sample rate the detector expects.
    fn sample_rate(&self) -> u32;
    /// Exact number of samples per [`Vad::process`] call.
    fn frame_len(&self) -> usize;
    /// Speech probability of one frame, in `0..=1`.
    fn process(&mut self, frame: &[f32]) -> f32;
    /// Probability at or above which a frame counts as speech.
    fn threshold(&self) -> f32 {
        0.5
    }
    fn reset(&mut self);
    fn name(&self) -> &'static str;
}

/// `earshot` detector. Input must be 16 kHz mono; frames of 256 samples (16 ms).
pub struct EarshotVad {
    detector: Box<earshot::Detector>,
    threshold: f32,
}

impl EarshotVad {
    pub const SAMPLE_RATE: u32 = earshot::SAMPLE_RATE as u32;
    pub const FRAME_LEN: usize = earshot::FRAME_SIZE;

    pub fn new() -> Self {
        Self { detector: earshot::Detector::default_boxed(), threshold: 0.5 }
    }

    pub fn with_threshold(threshold: f32) -> Self {
        Self { threshold, ..Self::new() }
    }
}

impl Default for EarshotVad {
    fn default() -> Self {
        Self::new()
    }
}

impl Vad for EarshotVad {
    fn sample_rate(&self) -> u32 {
        Self::SAMPLE_RATE
    }
    fn frame_len(&self) -> usize {
        Self::FRAME_LEN
    }
    fn process(&mut self, frame: &[f32]) -> f32 {
        debug_assert_eq!(frame.len(), Self::FRAME_LEN);
        if frame.len() != Self::FRAME_LEN {
            return 0.0;
        }
        self.detector.predict(frame).as_f32()
    }
    fn threshold(&self) -> f32 {
        self.threshold
    }
    fn reset(&mut self) {
        self.detector.reset();
    }
    fn name(&self) -> &'static str {
        "earshot"
    }
}

/// Settings for [`EnergyVad`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EnergyVadConfig {
    /// Frame length in ms (10, 20 or 30 like WebRTC).
    pub frame_ms: u32,
    /// Frames quieter than this are never speech.
    pub min_dbfs: f32,
    /// Required distance above the tracked noise floor.
    pub margin_db: f32,
    /// Above `margin_db * 2` the frame is speech regardless of ZCR; between
    /// `margin_db` and that, ZCR must be at most this (voiced speech is low,
    /// broadband noise ≈ 0.5).
    pub max_zcr: f32,
    /// How fast the noise floor rises towards louder non-speech (per frame, 0..1).
    pub floor_rise: f32,
}

impl Default for EnergyVadConfig {
    fn default() -> Self {
        Self { frame_ms: 20, min_dbfs: -55.0, margin_db: 9.0, max_zcr: 0.3, floor_rise: 0.02 }
    }
}

/// WebRTC-style energy + zero-crossing VAD with an adaptive noise floor.
#[derive(Debug, Clone)]
pub struct EnergyVad {
    sample_rate: u32,
    cfg: EnergyVadConfig,
    noise_floor_db: f32,
    frames_seen: u32,
}

impl EnergyVad {
    pub fn new(sample_rate: u32) -> Self {
        Self::with_config(sample_rate, EnergyVadConfig::default())
    }

    pub fn with_config(sample_rate: u32, cfg: EnergyVadConfig) -> Self {
        Self { sample_rate: sample_rate.max(1), cfg, noise_floor_db: cfg.min_dbfs, frames_seen: 0 }
    }

    pub fn noise_floor_dbfs(&self) -> f32 {
        self.noise_floor_db
    }
}

impl Vad for EnergyVad {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    fn frame_len(&self) -> usize {
        (self.sample_rate as usize * self.cfg.frame_ms as usize / 1000).max(1)
    }
    fn process(&mut self, frame: &[f32]) -> f32 {
        let db = to_dbfs(rms(frame));
        let zcr = zero_crossing_rate(frame);
        // First frames seed the floor (assume the user is not talking yet).
        if self.frames_seen < 5 {
            self.noise_floor_db = if self.frames_seen == 0 { db } else { self.noise_floor_db.min(db) };
            self.noise_floor_db = self.noise_floor_db.max(-100.0);
        }
        self.frames_seen = self.frames_seen.saturating_add(1);

        let above = db - self.noise_floor_db.max(self.cfg.min_dbfs - self.cfg.margin_db);
        let speech = db >= self.cfg.min_dbfs
            && (above >= 2.0 * self.cfg.margin_db
                || (above >= self.cfg.margin_db && zcr <= self.cfg.max_zcr));

        // Track the floor: drop instantly to quieter frames, creep up on non-speech.
        if db < self.noise_floor_db {
            self.noise_floor_db = db;
        } else if !speech {
            self.noise_floor_db += (db - self.noise_floor_db) * self.cfg.floor_rise.max(0.0);
        } else {
            // Very slow rise during speech so a constant loud source is
            // eventually treated as background (≈ 10 s to adapt 20 dB).
            self.noise_floor_db += (db - self.noise_floor_db) * self.cfg.floor_rise * 0.1;
        }
        if speech { 1.0 } else { 0.0 }
    }
    fn reset(&mut self) {
        self.noise_floor_db = self.cfg.min_dbfs;
        self.frames_seen = 0;
    }
    fn name(&self) -> &'static str {
        "energy"
    }
}

/// Settings for turning frame decisions into segments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmenterConfig {
    /// Speech must last this long to open a segment.
    pub min_speech_ms: u64,
    /// Silence must last this long to close a segment (hangover).
    pub min_silence_ms: u64,
    /// Padding added before and after each segment.
    pub pad_ms: u64,
}

impl Default for SegmenterConfig {
    fn default() -> Self {
        Self { min_speech_ms: 100, min_silence_ms: 300, pad_ms: 50 }
    }
}

/// Streaming segmenter: feed arbitrary-size blocks, get closed speech
/// segments (sample ranges in the VAD's sample rate) back.
pub struct VadSegmenter<V: Vad> {
    vad: V,
    cfg: SegmenterConfig,
    pending: Vec<f32>,
    /// Samples consumed into frames so far.
    pos: u64,
    in_speech: bool,
    speech_start: u64,
    run_start: u64,
    run_len: u64,
    last_speech_end: u64,
}

impl<V: Vad> VadSegmenter<V> {
    pub fn new(vad: V, cfg: SegmenterConfig) -> Self {
        Self {
            vad,
            cfg,
            pending: Vec::new(),
            pos: 0,
            in_speech: false,
            speech_start: 0,
            run_start: 0,
            run_len: 0,
            last_speech_end: 0,
        }
    }

    fn ms(&self, ms: u64) -> u64 {
        ms * u64::from(self.vad.sample_rate()) / 1000
    }

    /// True while inside a speech segment.
    pub fn in_speech(&self) -> bool {
        self.in_speech
    }

    /// Samples since the last speech frame (0 while speaking).
    pub fn silence_samples(&self) -> u64 {
        if self.in_speech && self.run_len == 0 { 0 } else { self.pos - self.last_speech_end }
    }

    pub fn push(&mut self, samples: &[f32]) -> Vec<Range<u64>> {
        let n = self.vad.frame_len();
        let mut out = Vec::new();
        self.pending.extend_from_slice(samples);
        let mut offset = 0;
        while self.pending.len() - offset >= n {
            let frame: Vec<f32> = self.pending[offset..offset + n].to_vec();
            offset += n;
            let speech = self.vad.process(&frame) >= self.vad.threshold();
            let frame_start = self.pos;
            self.pos += n as u64;
            if let Some(seg) = self.step(speech, frame_start) {
                out.push(seg);
            }
        }
        self.pending.drain(..offset);
        out
    }

    fn step(&mut self, speech: bool, frame_start: u64) -> Option<Range<u64>> {
        // `run_*` tracks the current run of frames that disagree with the state.
        if speech {
            self.last_speech_end = self.pos;
        }
        if speech != self.in_speech {
            if self.run_len == 0 {
                self.run_start = frame_start;
            }
            self.run_len += self.pos - frame_start;
        } else {
            self.run_len = 0;
        }
        if !self.in_speech && self.run_len >= self.ms(self.cfg.min_speech_ms).max(1) {
            self.in_speech = true;
            self.speech_start = self.run_start;
            self.run_len = 0;
        } else if self.in_speech && self.run_len >= self.ms(self.cfg.min_silence_ms).max(1) {
            self.in_speech = false;
            self.run_len = 0;
            return Some(self.padded(self.speech_start, self.run_start));
        }
        None
    }

    fn padded(&self, start: u64, end: u64) -> Range<u64> {
        let pad = self.ms(self.cfg.pad_ms);
        start.saturating_sub(pad)..(end + pad).min(self.pos)
    }

    /// Close an open segment at end of input.
    pub fn finish(&mut self) -> Option<Range<u64>> {
        if self.in_speech {
            self.in_speech = false;
            let end = self.last_speech_end.max(self.speech_start);
            return Some(self.padded(self.speech_start, end));
        }
        None
    }

    pub fn into_inner(self) -> V {
        self.vad
    }
}

/// Speech segments of a whole buffer, as millisecond ranges. `samples` must
/// already be at `vad.sample_rate()`.
pub fn speech_segments<V: Vad>(vad: V, samples: &[f32], cfg: SegmenterConfig) -> Vec<Range<u64>> {
    let sr = u64::from(vad.sample_rate());
    let mut seg = VadSegmenter::new(vad, cfg);
    let mut out = seg.push(samples);
    out.extend(seg.finish());
    out.into_iter().map(|r| r.start * 1000 / sr..r.end * 1000 / sr).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal;

    fn speech_in_silence(sr: u32) -> Vec<f32> {
        signal::concat(&[
            signal::silence(sr, 1000),
            signal::speech_like(0.3, sr, 1500),
            signal::silence(sr, 1000),
            signal::speech_like(0.3, sr, 800),
            signal::silence(sr, 700),
        ])
        .samples
    }

    #[test]
    fn energy_vad_finds_two_segments() {
        let segs =
            speech_segments(EnergyVad::new(16_000), &speech_in_silence(16_000), SegmenterConfig::default());
        assert_eq!(segs.len(), 2, "{segs:?}");
        let near = |a: u64, b: u64| a.abs_diff(b) <= 120;
        assert!(near(segs[0].start, 1000) && near(segs[0].end, 2500), "{segs:?}");
        assert!(near(segs[1].start, 3500) && near(segs[1].end, 4300), "{segs:?}");
    }

    #[test]
    fn energy_vad_ignores_steady_noise_and_silence() {
        let cfg = SegmenterConfig::default();
        assert!(
            speech_segments(EnergyVad::new(16_000), &signal::silence(16_000, 2000).samples, cfg).is_empty()
        );
        let noise = signal::white_noise(0.05, 16_000, 3000, 3);
        assert!(speech_segments(EnergyVad::new(16_000), &noise.samples, cfg).is_empty());
    }

    #[test]
    fn energy_vad_speech_over_noise() {
        let sr = 16_000;
        let noise = signal::white_noise(0.01, sr, 4000, 9);
        let voice = signal::concat(&[
            signal::silence(sr, 1500),
            signal::speech_like(0.3, sr, 1000),
            signal::silence(sr, 1500),
        ]);
        let mixed = signal::mix(&noise, &voice);
        let segs = speech_segments(EnergyVad::new(sr), &mixed.samples, SegmenterConfig::default());
        assert_eq!(segs.len(), 1, "{segs:?}");
        assert!(segs[0].start.abs_diff(1500) < 150 && segs[0].end.abs_diff(2500) < 150, "{segs:?}");
    }

    #[test]
    fn energy_vad_any_rate() {
        let v = EnergyVad::new(48_000);
        assert_eq!(v.frame_len(), 960);
        let segs = speech_segments(v, &speech_in_silence(48_000), SegmenterConfig::default());
        assert_eq!(segs.len(), 2);
    }

    #[test]
    fn earshot_silence_is_not_speech() {
        let mut v = EarshotVad::new();
        assert_eq!((v.sample_rate(), v.frame_len()), (16_000, 256));
        let silence = signal::silence(16_000, 1000);
        for f in silence.samples.as_chunks::<256>().0 {
            assert!(v.process(f) < v.threshold());
        }
        v.reset();
        assert!(speech_segments(EarshotVad::new(), &silence.samples, SegmenterConfig::default()).is_empty());
    }

    #[test]
    fn segmenter_streaming_matches_offline() {
        let samples = speech_in_silence(16_000);
        let offline = speech_segments(EnergyVad::new(16_000), &samples, SegmenterConfig::default());
        let mut seg = VadSegmenter::new(EnergyVad::new(16_000), SegmenterConfig::default());
        let mut streamed = Vec::new();
        for c in samples.chunks(123) {
            streamed.extend(seg.push(c));
        }
        streamed.extend(seg.finish());
        let streamed: Vec<_> = streamed.into_iter().map(|r| r.start / 16..r.end / 16).collect();
        assert_eq!(streamed, offline);
        assert!(seg.silence_samples() > 0);
        assert!(!seg.in_speech());
    }

    #[test]
    fn dyn_vad_trait_object() {
        let vads: Vec<Box<dyn Vad>> = vec![Box::new(EnergyVad::new(16_000)), Box::new(EarshotVad::new())];
        let names: Vec<_> = vads.iter().map(|v| v.name()).collect();
        assert_eq!(names, ["energy", "earshot"]);
    }
}
