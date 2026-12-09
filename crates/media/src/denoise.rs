//! Noise suppression (RNNoise via `nnnoiseless`) as an [`AudioFilter`].
//!
//! **Never applied to the archive track.** The raw audio goes to disk
//! unfiltered; only the copy for the speech engine is filtered. The API
//! enforces this by never mutating caller-owned archive buffers:
//! [`denoise`] takes `&[f32]` and returns a new buffer, and the streaming
//! [`AudioFilter`] is meant for the engine branch of the capture pipeline
//! (06-voice: `downmix → archive (raw) ; └► audio-filter → resample 16 kHz → VAD`).
//!
//! RNNoise works on 48 kHz frames of 480 samples in 16-bit range; other rates
//! are resampled around it with `rubato`.

use nnnoiseless::DenoiseState;

use crate::error::Result;
use crate::resample::{Quality, resample};

/// Streaming in-place audio filter on mono f32 PCM (the planned
/// `audio-filter` extension point; mirrors its trait so the host can wrap it).
pub trait AudioFilter: Send {
    /// Rate the filter expects.
    fn sample_rate(&self) -> u32;
    /// Filter `frame` in place. Any length; a filter may delay its output
    /// by [`AudioFilter::latency_samples`].
    fn process(&mut self, frame: &mut [f32]);
    /// Fixed output delay in samples.
    fn latency_samples(&self) -> usize {
        0
    }
    fn reset(&mut self);
}

/// RNNoise at 48 kHz.
pub struct RnnoiseFilter {
    state: Box<DenoiseState<'static>>,
    input: Vec<f32>,
    output: std::collections::VecDeque<f32>,
    scratch_in: [f32; FRAME],
    scratch_out: [f32; FRAME],
    first_frame: bool,
    last_vad: f32,
}

const FRAME: usize = DenoiseState::FRAME_SIZE;
const SCALE: f32 = 32768.0;

impl RnnoiseFilter {
    pub const SAMPLE_RATE: u32 = 48_000;
    pub const FRAME_LEN: usize = FRAME;

    pub fn new() -> Self {
        Self {
            state: DenoiseState::new(),
            input: Vec::with_capacity(FRAME),
            output: std::iter::repeat_n(0.0, FRAME).collect(),
            scratch_in: [0.0; FRAME],
            scratch_out: [0.0; FRAME],
            first_frame: true,
            last_vad: 0.0,
        }
    }

    /// RNNoise's own voice probability for the last processed frame.
    pub fn last_vad_probability(&self) -> f32 {
        self.last_vad
    }

    fn run_frame(&mut self) {
        for (d, s) in self.scratch_in.iter_mut().zip(&self.input) {
            *d = s * SCALE;
        }
        self.last_vad = self.state.process_frame(&mut self.scratch_out, &self.scratch_in);
        // The very first output has fade-in artifacts; emit silence instead.
        let first = std::mem::replace(&mut self.first_frame, false);
        for &s in &self.scratch_out {
            self.output.push_back(if first { 0.0 } else { (s / SCALE).clamp(-1.0, 1.0) });
        }
        self.input.clear();
    }
}

impl Default for RnnoiseFilter {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioFilter for RnnoiseFilter {
    fn sample_rate(&self) -> u32 {
        Self::SAMPLE_RATE
    }

    fn process(&mut self, frame: &mut [f32]) {
        for s in frame.iter_mut() {
            self.input.push(*s);
            if self.input.len() == FRAME {
                self.run_frame();
            }
            *s = self.output.pop_front().unwrap_or(0.0);
        }
    }

    fn latency_samples(&self) -> usize {
        FRAME
    }

    fn reset(&mut self) {
        *self = Self::new();
    }
}

/// Run a streaming filter over a whole buffer and compensate its latency, so
/// the output is time-aligned with the input and has the same length.
pub fn apply_filter(filter: &mut dyn AudioFilter, input: &[f32]) -> Vec<f32> {
    let lat = filter.latency_samples();
    let mut buf = Vec::with_capacity(input.len() + lat);
    buf.extend_from_slice(input);
    buf.resize(input.len() + lat, 0.0);
    filter.process(&mut buf);
    buf.drain(..lat);
    buf
}

/// Denoise a copy of `samples` at any rate (resampled to 48 kHz and back).
/// Output length and timing match the input.
pub fn denoise(samples: &[f32], sample_rate: u32) -> Result<Vec<f32>> {
    let mut filter = RnnoiseFilter::new();
    if sample_rate == RnnoiseFilter::SAMPLE_RATE {
        return Ok(apply_filter(&mut filter, samples));
    }
    let up = resample(samples, sample_rate, RnnoiseFilter::SAMPLE_RATE, Quality::Fast)?;
    let clean = apply_filter(&mut filter, &up);
    let mut down = resample(&clean, RnnoiseFilter::SAMPLE_RATE, sample_rate, Quality::Fast)?;
    down.resize(samples.len(), 0.0);
    Ok(down)
}

/// Pass-through filter (feature off) with the same interface.
#[derive(Debug, Clone, Copy)]
pub struct NoopFilter {
    pub sample_rate: u32,
}

impl AudioFilter for NoopFilter {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    fn process(&mut self, _frame: &mut [f32]) {}
    fn reset(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::rms;
    use crate::signal;

    #[test]
    fn reduces_white_noise() {
        // Background hiss at about -35 dBFS; RNNoise adapts within a few seconds.
        let noise = signal::white_noise(0.03, 48_000, 5000, 42);
        let out = denoise(&noise.samples, 48_000).unwrap();
        assert_eq!(out.len(), noise.len());
        let tail = 3 * 48_000..;
        let (before, after) = (rms(&noise.samples[tail.clone()]), rms(&out[tail]));
        assert!(after < before * 0.4, "before {before}, after {after}");
    }

    #[test]
    fn keeps_speech_like_signal() {
        let sr = 48_000;
        let voice = signal::speech_like(0.3, sr, 2000);
        let out = denoise(&voice.samples, sr).unwrap();
        // Speech should mostly survive (RNNoise attenuates some, but not most).
        assert!(rms(&out[sr as usize..]) > rms(&voice.samples[sr as usize..]) * 0.3);
    }

    #[test]
    fn works_at_16k_and_preserves_length() {
        let noise = signal::white_noise(0.03, 16_000, 4000, 5);
        let out = denoise(&noise.samples, 16_000).unwrap();
        assert_eq!(out.len(), noise.len());
        assert!(rms(&out[40_000..]) < rms(&noise.samples[40_000..]) * 0.6);
    }

    #[test]
    fn streaming_has_fixed_latency_any_chunking() {
        let x = signal::white_noise(0.1, 48_000, 300, 1).samples;
        let one = apply_filter(&mut RnnoiseFilter::new(), &x);
        let mut f = RnnoiseFilter::new();
        let mut streamed = x.clone();
        streamed.resize(x.len() + f.latency_samples(), 0.0);
        for c in streamed.chunks_mut(137) {
            f.process(c);
        }
        assert_eq!(&streamed[480..], &one[..]);
        assert!(f.last_vad_probability() >= 0.0);
        f.reset();
    }

    #[test]
    fn archive_input_is_untouched() {
        let archive = signal::white_noise(0.2, 48_000, 100, 3).samples;
        let copy = archive.clone();
        let _engine = denoise(&archive, 48_000).unwrap();
        assert_eq!(archive, copy);
        let mut noop = NoopFilter { sample_rate: 16_000 };
        let mut x = copy.clone();
        noop.process(&mut x);
        assert_eq!(x, copy);
    }
}
