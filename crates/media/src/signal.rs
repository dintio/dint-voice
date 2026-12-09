//! Deterministic test signals (sine, silence, noise, speech-like bursts).
//! Public so other crates can use them in their own tests.

use crate::wav::{AudioBuf, ms_to_samples};

/// Sine wave of `freq` Hz at linear amplitude `amp`.
pub fn sine(freq: f32, amp: f32, sample_rate: u32, ms: u64) -> AudioBuf {
    let n = ms_to_samples(ms, sample_rate) as usize;
    let w = std::f32::consts::TAU * freq / sample_rate as f32;
    AudioBuf::new(sample_rate, (0..n).map(|i| amp * (w * i as f32).sin()).collect())
}

/// Digital silence.
pub fn silence(sample_rate: u32, ms: u64) -> AudioBuf {
    AudioBuf::new(sample_rate, vec![0.0; ms_to_samples(ms, sample_rate) as usize])
}

/// Uniform white noise at peak amplitude `amp`, from a fixed seed.
pub fn white_noise(amp: f32, sample_rate: u32, ms: u64, seed: u64) -> AudioBuf {
    let n = ms_to_samples(ms, sample_rate) as usize;
    let mut state = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407) | 1;
    let samples = (0..n)
        .map(|_| {
            // xorshift64*
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            let v = (state.wrapping_mul(0x2545F4914F6CDD1D) >> 40) as f32 / (1u64 << 24) as f32;
            amp * (2.0 * v - 1.0)
        })
        .collect();
    AudioBuf::new(sample_rate, samples)
}

/// Voiced, speech-like signal: a 120 Hz harmonic series with syllable-rate
/// (4 Hz) amplitude modulation. Good enough to excite energy/ZCR detectors.
pub fn speech_like(amp: f32, sample_rate: u32, ms: u64) -> AudioBuf {
    let n = ms_to_samples(ms, sample_rate) as usize;
    let sr = sample_rate as f32;
    let samples = (0..n)
        .map(|i| {
            let t = i as f32 / sr;
            let f0 = 120.0 + 15.0 * (std::f32::consts::TAU * 0.7 * t).sin();
            let mut v = 0.0;
            for h in 1..=12 {
                let f = f0 * h as f32;
                if f < sr / 2.0 {
                    // Formant-ish emphasis around 500 Hz and 1500 Hz.
                    let g = 1.0 / h as f32
                        * (1.0
                            + 2.0 * (-((f - 500.0) / 300.0).powi(2)).exp()
                            + (-((f - 1500.0) / 400.0).powi(2)).exp());
                    v += g * (std::f32::consts::TAU * f * t).sin();
                }
            }
            let env = 0.55 + 0.45 * (std::f32::consts::TAU * 4.0 * t).sin();
            amp * env * v / 3.0
        })
        .collect();
    AudioBuf::new(sample_rate, samples)
}

/// Concatenate buffers of the same sample rate.
pub fn concat(parts: &[AudioBuf]) -> AudioBuf {
    let sample_rate = parts.first().map_or(16_000, |p| p.sample_rate);
    debug_assert!(parts.iter().all(|p| p.sample_rate == sample_rate));
    AudioBuf::new(sample_rate, parts.iter().flat_map(|p| p.samples.iter().copied()).collect())
}

/// Add two signals sample-by-sample (length of the shorter).
pub fn mix(a: &AudioBuf, b: &AudioBuf) -> AudioBuf {
    AudioBuf::new(a.sample_rate, a.samples.iter().zip(&b.samples).map(|(x, y)| x + y).collect())
}
