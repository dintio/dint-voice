//! Small DSP helpers: downmix, streaming resampler, level meter.

use std::f64::consts::PI;

/// Average interleaved frames of `channels` channels into mono, appending to `out`.
/// A trailing partial frame is ignored.
pub fn downmix_into(interleaved: &[f32], channels: usize, out: &mut Vec<f32>) {
    match channels {
        0 => {}
        1 => out.extend_from_slice(interleaved),
        n => {
            let scale = 1.0 / n as f32;
            out.extend(interleaved.chunks_exact(n).map(|frame| frame.iter().sum::<f32>() * scale));
        }
    }
}

/// Interleaved multi-channel to mono.
pub fn downmix(interleaved: &[f32], channels: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(interleaved.len() / channels.max(1));
    downmix_into(interleaved, channels, &mut out);
    out
}

/// Root-mean-square level of `samples` (0.0 for silence or an empty slice).
pub fn rms_level(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    (sum / samples.len() as f64).sqrt() as f32
}

/// Number of taps of the anti-aliasing filter used when downsampling.
const FIR_TAPS: usize = 63;

/// Streaming mono resampler: windowed-sinc low-pass (only when downsampling)
/// followed by linear interpolation. State carries over between chunks, so
/// feeding a signal in pieces gives the same output as feeding it at once.
#[derive(Debug, Clone)]
pub struct Resampler {
    from: u32,
    to: u32,
    /// Input samples per output sample.
    step: f64,
    /// Position of the next output sample, relative to the first sample of the
    /// next chunk. -1.0 refers to `prev`.
    pos: f64,
    prev: Option<f32>,
    fir: Vec<f32>,
    /// Last `FIR_TAPS - 1` input samples (zero-initialized).
    history: Vec<f32>,
    scratch: Vec<f32>,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        let from = from.max(1);
        let to = to.max(1);
        let fir = if to < from {
            lowpass(FIR_TAPS, 0.5 * 0.9 * f64::from(to) / f64::from(from))
        } else {
            Vec::new()
        };
        let history = vec![0.0; fir.len().saturating_sub(1)];
        Self {
            from,
            to,
            step: f64::from(from) / f64::from(to),
            pos: 0.0,
            prev: None,
            fir,
            history,
            scratch: Vec::new(),
        }
    }

    pub fn input_rate(&self) -> u32 {
        self.from
    }

    pub fn output_rate(&self) -> u32 {
        self.to
    }

    /// Resample `input`, appending the result to `out`.
    pub fn process_into(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if self.from == self.to {
            out.extend_from_slice(input);
            return;
        }
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.clear();
        let x: &[f32] = if self.fir.is_empty() {
            input
        } else {
            self.filter(input, &mut scratch);
            &scratch
        };

        let n = x.len();
        let last = (n - 1) as f64;
        let prev = self.prev.unwrap_or(x[0]);
        let at = |i: isize| if i < 0 { prev } else { x[i as usize] };
        out.reserve((n as f64 / self.step) as usize + 2);
        while self.pos <= last {
            let i = self.pos.floor();
            let frac = (self.pos - i) as f32;
            let i = i as isize;
            let a = at(i);
            let b = if (i + 1) as usize >= n { a } else { at(i + 1) };
            out.push(a + (b - a) * frac);
            self.pos += self.step;
        }
        self.pos -= n as f64;
        self.prev = Some(x[n - 1]);
        self.scratch = scratch;
    }

    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        let mut out = Vec::new();
        self.process_into(input, &mut out);
        out
    }

    fn filter(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let taps = self.fir.len();
        let hist = taps - 1;
        // Work buffer = history followed by input.
        let mut buf = std::mem::take(&mut self.history);
        buf.extend_from_slice(input);
        out.reserve(input.len());
        for k in 0..input.len() {
            let window = &buf[k..k + taps];
            let acc: f32 = window.iter().zip(&self.fir).map(|(s, c)| s * c).sum();
            out.push(acc);
        }
        // Keep the last `hist` samples as the new history.
        let keep_from = buf.len() - hist;
        buf.drain(..keep_from);
        self.history = buf;
    }
}

/// Windowed-sinc (Blackman) low-pass, `cutoff` as a fraction of the sample rate.
/// The filter is linear-phase and normalized to unity DC gain.
fn lowpass(taps: usize, cutoff: f64) -> Vec<f32> {
    let m = (taps - 1) as f64;
    let mut h: Vec<f64> = (0..taps)
        .map(|i| {
            let n = i as f64 - m / 2.0;
            let sinc = if n == 0.0 { 2.0 * cutoff } else { (2.0 * PI * cutoff * n).sin() / (PI * n) };
            let w = 0.42 - 0.5 * (2.0 * PI * i as f64 / m).cos() + 0.08 * (4.0 * PI * i as f64 / m).cos();
            sinc * w
        })
        .collect();
    let sum: f64 = h.iter().sum();
    for c in &mut h {
        *c /= sum;
    }
    h.into_iter().map(|c| c as f32).collect()
}

/// One-shot resample of a whole buffer.
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    Resampler::new(from, to).process(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, rate: u32, secs: f32) -> Vec<f32> {
        let n = (rate as f32 * secs) as usize;
        (0..n).map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin() * 0.5).collect()
    }

    #[test]
    fn downmix_averages_channels() {
        let stereo = [1.0, 0.0, 0.5, 0.5, -1.0, 1.0, 0.2];
        assert_eq!(downmix(&stereo, 2), vec![0.5, 0.5, 0.0]);
        assert_eq!(downmix(&[0.1, 0.2], 1), vec![0.1, 0.2]);
        assert!(downmix(&[0.1], 0).is_empty());
        let three = downmix(&[0.3, 0.3, 0.3, 0.6, 0.0, 0.0], 3);
        assert_eq!(three.len(), 2);
        assert!((three[0] - 0.3).abs() < 1e-6 && (three[1] - 0.2).abs() < 1e-6);
    }

    #[test]
    fn rms_of_known_signals() {
        assert_eq!(rms_level(&[]), 0.0);
        assert_eq!(rms_level(&[0.0; 10]), 0.0);
        assert!((rms_level(&[0.5, -0.5, 0.5]) - 0.5).abs() < 1e-6);
        let s = sine(440.0, 16_000, 1.0);
        assert!((rms_level(&s) - 0.5 / 2f32.sqrt()).abs() < 1e-3);
    }

    #[test]
    fn same_rate_is_passthrough() {
        let s = sine(440.0, 16_000, 0.1);
        assert_eq!(resample(&s, 16_000, 16_000), s);
    }

    #[test]
    fn output_length_matches_ratio() {
        for (from, to) in [(48_000, 16_000), (44_100, 16_000), (8_000, 16_000), (16_000, 48_000)] {
            let s = sine(300.0, from, 1.0);
            let out = resample(&s, from, to);
            // Up to one output step per input sample may be held back for the next chunk.
            let slack = i64::from(to.div_ceil(from)) + 1;
            assert!((out.len() as i64 - i64::from(to)).abs() <= slack, "{from}->{to}: {} samples", out.len());
        }
    }

    #[test]
    fn chunked_equals_one_shot() {
        for (from, to) in [(48_000, 16_000), (44_100, 16_000), (8_000, 16_000)] {
            let s = sine(440.0, from, 0.5);
            let whole = resample(&s, from, to);
            let mut r = Resampler::new(from, to);
            let mut pieces = Vec::new();
            for chunk in s.chunks(337) {
                r.process_into(chunk, &mut pieces);
            }
            assert_eq!(whole.len(), pieces.len());
            for (a, b) in whole.iter().zip(&pieces) {
                assert!((a - b).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn preserves_in_band_tone() {
        // A 440 Hz tone resampled 48k -> 16k should still be a 440 Hz tone.
        let out = resample(&sine(440.0, 48_000, 1.0), 48_000, 16_000);
        // The causal FIR delays the signal by (taps - 1) / 2 input samples.
        let delay = (FIR_TAPS - 1) as f32 / 2.0 / 3.0; // in output samples
        let expected =
            |i: usize| (2.0 * std::f32::consts::PI * 440.0 * (i as f32 - delay) / 16_000.0).sin() * 0.5;
        let mut max_err = 0f32;
        for (i, &v) in out.iter().enumerate().take(out.len() - 200).skip(200) {
            max_err = max_err.max((v - expected(i)).abs());
        }
        assert!(max_err < 0.02, "max error {max_err}");
        assert!((rms_level(&out[200..15_800]) - 0.5 / 2f32.sqrt()).abs() < 0.01);
    }

    #[test]
    fn attenuates_aliasing_tone() {
        // 12 kHz cannot be represented at 16 kHz (Nyquist 8 kHz); it must be filtered out
        // instead of folding down to 4 kHz.
        let out = resample(&sine(12_000.0, 48_000, 1.0), 48_000, 16_000);
        assert!(rms_level(&out[200..15_800]) < 0.01, "rms {}", rms_level(&out[200..15_800]));
    }

    #[test]
    fn upsampling_interpolates_linearly() {
        let out = resample(&[0.0, 1.0, 0.0], 1, 2);
        assert_eq!(out, vec![0.0, 0.5, 1.0, 0.5, 0.0]);
    }
}
