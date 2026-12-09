//! Offline high-quality resampling with `rubato` (sinc interpolation).
//!
//! For import, export, playback and codec conversion. The live capture path
//! keeps its own low-latency resampler in `dint-capture::dsp`.

use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{
    Async, FixedAsync, Resampler as _, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};

use crate::error::{MediaError, Result};
use crate::wav::{AudioBuf, SampleFormat};

/// Speed/quality trade-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Quality {
    /// 64-tap sinc, linear interpolation. Fine for speech to STT.
    Fast,
    /// 256-tap sinc, cubic interpolation (rubato's recommended default).
    #[default]
    High,
}

impl Quality {
    fn params(self) -> SincInterpolationParameters {
        match self {
            Self::Fast => SincInterpolationParameters {
                sinc_len: 64,
                f_cutoff: None,
                oversampling_factor: 64,
                interpolation: SincInterpolationType::Linear,
                window: WindowFunction::BlackmanHarris2,
            },
            Self::High => SincInterpolationParameters {
                sinc_len: 256,
                f_cutoff: None,
                oversampling_factor: 128,
                interpolation: SincInterpolationType::Cubic,
                window: WindowFunction::BlackmanHarris2,
            },
        }
    }
}

const CHUNK: usize = 1024;

/// Resample mono audio. Output length is `round(len * to / from)` with the
/// filter delay trimmed, so timestamps stay aligned.
pub fn resample(input: &[f32], from: u32, to: u32, quality: Quality) -> Result<Vec<f32>> {
    if from == 0 || to == 0 {
        return Err(MediaError::Resample("sample rate must be > 0".into()));
    }
    if from == to || input.is_empty() {
        return Ok(input.to_vec());
    }
    let ratio = f64::from(to) / f64::from(from);
    let mut r = Async::<f32>::new_sinc(ratio, 1.0, &quality.params(), CHUNK, 1, FixedAsync::Input)
        .map_err(|e| MediaError::Resample(e.to_string()))?;
    let data = vec![input.to_vec()];
    let adapter =
        SequentialSliceOfVecs::new(&data, 1, input.len()).map_err(|e| MediaError::Resample(e.to_string()))?;
    let out = r.process_all(&adapter, input.len(), None).map_err(|e| MediaError::Resample(e.to_string()))?;
    let mut v = out.take_data();
    // Exact expected length (rubato rounds up).
    v.truncate(((input.len() as f64) * ratio).round() as usize);
    Ok(v)
}

/// Resample an [`AudioBuf`] to `to` Hz.
pub fn resample_buf(audio: &AudioBuf, to: u32, quality: Quality) -> Result<AudioBuf> {
    Ok(AudioBuf::new(to, resample(&audio.samples, audio.sample_rate, to, quality)?))
}

/// Read a WAV file, resample it and write the result as mono WAV.
pub fn resample_wav(
    input: &std::path::Path,
    output: &std::path::Path,
    to: u32,
    quality: Quality,
    format: SampleFormat,
) -> Result<()> {
    let audio = crate::wav::read_wav(input)?;
    crate::wav::write_wav(output, &resample_buf(&audio, to, quality)?, format)
}

/// Streaming resampler for long inputs (fixed input chunk, variable output).
/// Feeds through `push` and drains the tail with `finish`; the startup delay
/// is trimmed so output sample `n` corresponds to input time `n / to`.
pub struct StreamResampler {
    inner: Async<f32>,
    pending: Vec<f32>,
    to_trim: usize,
    in_total: u64,
    out_total: u64,
    ratio: f64,
    out_buf: Vec<Vec<f32>>,
}

impl StreamResampler {
    pub fn new(from: u32, to: u32, quality: Quality) -> Result<Self> {
        if from == 0 || to == 0 {
            return Err(MediaError::Resample("sample rate must be > 0".into()));
        }
        let ratio = f64::from(to) / f64::from(from);
        let inner = Async::<f32>::new_sinc(ratio, 1.0, &quality.params(), CHUNK, 1, FixedAsync::Input)
            .map_err(|e| MediaError::Resample(e.to_string()))?;
        let to_trim = inner.output_delay();
        let out_buf = vec![vec![0.0; inner.output_frames_max()]];
        Ok(Self { inner, pending: Vec::new(), to_trim, in_total: 0, out_total: 0, ratio, out_buf })
    }

    fn run(&mut self, input: &[f32], partial: Option<usize>, out: &mut Vec<f32>) -> Result<()> {
        let data = vec![input.to_vec()];
        let len = input.len();
        let adapter =
            SequentialSliceOfVecs::new(&data, 1, len).map_err(|e| MediaError::Resample(e.to_string()))?;
        let max = self.out_buf[0].len();
        let mut out_adapter =
            rubato::audioadapter_buffers::direct::SequentialSliceOfVecs::new_mut(&mut self.out_buf, 1, max)
                .map_err(|e| MediaError::Resample(e.to_string()))?;
        let indexing = rubato::Indexing { partial_len: partial, ..Default::default() };
        let (_, n) = self
            .inner
            .process_into_buffer(&adapter, &mut out_adapter, Some(&indexing))
            .map_err(|e| MediaError::Resample(e.to_string()))?;
        let produced = &self.out_buf[0][..n];
        let skip = self.to_trim.min(n);
        self.to_trim -= skip;
        out.extend_from_slice(&produced[skip..]);
        self.out_total += (n - skip) as u64;
        Ok(())
    }

    /// Push input, append available output to `out`.
    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) -> Result<()> {
        self.in_total += input.len() as u64;
        self.pending.extend_from_slice(input);
        while self.pending.len() >= self.inner.input_frames_next() {
            let n = self.inner.input_frames_next();
            let chunk: Vec<f32> = self.pending.drain(..n).collect();
            self.run(&chunk, None, out)?;
        }
        Ok(())
    }

    /// Flush the remaining input and filter tail; output then has exactly
    /// `round(total_in * ratio)` samples.
    pub fn finish(mut self, out: &mut Vec<f32>) -> Result<()> {
        let expected = ((self.in_total as f64) * self.ratio).round() as u64;
        let need = self.inner.input_frames_next();
        if !self.pending.is_empty() {
            let mut chunk = std::mem::take(&mut self.pending);
            let len = chunk.len();
            chunk.resize(need, 0.0);
            self.run(&chunk, Some(len), out)?;
        }
        let zeros = vec![0.0; need];
        let mut guard = 0;
        while self.out_total < expected && guard < 64 {
            self.run(&zeros, Some(0), out)?;
            guard += 1;
        }
        let extra = (self.out_total.saturating_sub(expected)) as usize;
        out.truncate(out.len().saturating_sub(extra));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::rms;
    use crate::signal;

    /// Goertzel power of `freq` relative to total power.
    fn tone_fraction(x: &[f32], sr: u32, freq: f32) -> f32 {
        let w = std::f32::consts::TAU * freq / sr as f32;
        let (mut s1, mut s2) = (0.0f32, 0.0f32);
        for &v in x {
            let s = v + 2.0 * w.cos() * s1 - s2;
            s2 = s1;
            s1 = s;
        }
        let p = s1 * s1 + s2 * s2 - 2.0 * w.cos() * s1 * s2;
        let total: f32 = x.iter().map(|v| v * v).sum();
        2.0 * p / (x.len() as f32 * total)
    }

    #[test]
    fn length_and_tone_preserved() {
        for (from, to) in [(48_000, 16_000), (16_000, 48_000), (44_100, 16_000), (16_000, 44_100)] {
            let a = signal::sine(440.0, 0.5, from, 500);
            let out = resample(&a.samples, from, to, Quality::High).unwrap();
            assert_eq!(out.len(), (a.len() as f64 * to as f64 / from as f64).round() as usize);
            let mid = &out[out.len() / 4..out.len() * 3 / 4];
            assert!((rms(mid) - 0.5 / 2f32.sqrt()).abs() < 0.01, "{from}->{to}: {}", rms(mid));
            assert!(tone_fraction(mid, to, 440.0) > 0.95, "{from}->{to}");
        }
    }

    #[test]
    fn alignment_no_delay() {
        // A click at 100 ms stays at 100 ms after resampling.
        let mut x = vec![0.0f32; 48_000];
        x[4800] = 1.0;
        let y = resample(&x, 48_000, 16_000, Quality::High).unwrap();
        let peak = y.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
        assert!(peak.abs_diff(1600) <= 1, "{peak}");
    }

    #[test]
    fn removes_content_above_nyquist() {
        // 12 kHz cannot exist at 16 kHz; it must be filtered, not aliased to 4 kHz.
        let a = signal::sine(12_000.0, 0.5, 48_000, 300);
        let out = resample(&a.samples, 48_000, 16_000, Quality::High).unwrap();
        assert!(rms(&out[1000..out.len() - 1000]) < 0.01);
    }

    #[test]
    fn identity_and_errors() {
        assert_eq!(resample(&[0.1, 0.2], 16_000, 16_000, Quality::Fast).unwrap(), vec![0.1, 0.2]);
        assert!(resample(&[0.1], 0, 16_000, Quality::Fast).is_err());
        assert!(resample(&[], 8000, 16_000, Quality::Fast).unwrap().is_empty());
    }

    #[test]
    fn streaming_matches_one_shot() {
        let a = signal::speech_like(0.4, 48_000, 1234);
        let one = resample(&a.samples, 48_000, 16_000, Quality::Fast).unwrap();
        let mut s = StreamResampler::new(48_000, 16_000, Quality::Fast).unwrap();
        let mut out = Vec::new();
        for c in a.samples.chunks(777) {
            s.push(c, &mut out).unwrap();
        }
        s.finish(&mut out).unwrap();
        assert_eq!(out.len(), one.len());
        let max_err = one.iter().zip(&out).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(max_err < 1e-3, "{max_err}");
    }

    #[test]
    fn wav_to_wav() {
        let dir = tempfile::tempdir().unwrap();
        let (i, o) = (dir.path().join("in.wav"), dir.path().join("out.wav"));
        crate::wav::write_wav(&i, &signal::sine(300.0, 0.5, 44_100, 400), SampleFormat::Float32).unwrap();
        resample_wav(&i, &o, 16_000, Quality::Fast, SampleFormat::Int16).unwrap();
        let info = crate::wav::wav_info(&o).unwrap();
        assert_eq!((info.sample_rate, info.frames), (16_000, 6400));
    }
}
