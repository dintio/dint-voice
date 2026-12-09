//! Waveform peaks: min/max/RMS per bucket, multi-resolution, with a
//! versioned binary sidecar cache (`<id>-<track>.peaks`).
//!
//! The base level is 10 ms per bucket (100 buckets/s, see 06-voice). Each
//! further level merges [`LEVEL_FACTOR`] buckets of the level below, so the UI
//! can draw any zoom level by picking the closest level and merging further.
//! Values are stored quantized: `i8` min/max and `u8` RMS.
//!
//! Peaks can be built incrementally while recording ([`PeakBuilder`]) so no
//! second pass over the file is needed.
//!
//! # File format (version 1, little-endian)
//! ```text
//! magic        [u8; 4]  = "DPKS"
//! version      u16      = 1
//! reserved     u16      = 0
//! sample_rate  u32
//! total_frames u64
//! source_hash  [u8; 32] BLAKE3 of the audio file (all zero = unknown)
//! level_count  u32
//! per level:   samples_per_bucket u32, bucket_count u32,
//!              bucket_count × (min i8, max i8, rms u8)
//! ```

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use crate::error::{MediaError, Result};
use crate::wav;

pub const PEAKS_MAGIC: [u8; 4] = *b"DPKS";
pub const PEAKS_VERSION: u16 = 1;
/// Buckets of one level merge into one bucket of the next level.
pub const LEVEL_FACTOR: u32 = 4;
/// Base resolution in buckets per second.
pub const BASE_BUCKETS_PER_SEC: u32 = 100;
const MAX_LEVELS: usize = 12;

/// One bucket in full precision.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Peak {
    pub min: f32,
    pub max: f32,
    pub rms: f32,
}

/// One bucket quantized for storage: min/max as `i8` (×127), RMS as `u8` (×255).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PackedPeak {
    pub min: i8,
    pub max: i8,
    pub rms: u8,
}

impl PackedPeak {
    pub fn pack(p: Peak) -> Self {
        Self {
            min: (p.min.clamp(-1.0, 1.0) * 127.0).round() as i8,
            max: (p.max.clamp(-1.0, 1.0) * 127.0).round() as i8,
            rms: (p.rms.clamp(0.0, 1.0) * 255.0).round() as u8,
        }
    }

    pub fn unpack(self) -> Peak {
        Peak {
            min: f32::from(self.min) / 127.0,
            max: f32::from(self.max) / 127.0,
            rms: f32::from(self.rms) / 255.0,
        }
    }
}

/// Accumulator for one bucket.
#[derive(Debug, Clone, Copy)]
struct Acc {
    min: f32,
    max: f32,
    sum_sq: f64,
    n: u64,
}

impl Acc {
    const EMPTY: Self = Self { min: f32::INFINITY, max: f32::NEG_INFINITY, sum_sq: 0.0, n: 0 };

    fn push(&mut self, s: f32) {
        self.min = self.min.min(s);
        self.max = self.max.max(s);
        self.sum_sq += f64::from(s) * f64::from(s);
        self.n += 1;
    }

    fn merge(&mut self, o: &Self) {
        self.min = self.min.min(o.min);
        self.max = self.max.max(o.max);
        self.sum_sq += o.sum_sq;
        self.n += o.n;
    }

    fn peak(&self) -> Peak {
        if self.n == 0 {
            return Peak { min: 0.0, max: 0.0, rms: 0.0 };
        }
        Peak { min: self.min, max: self.max, rms: (self.sum_sq / self.n as f64).sqrt() as f32 }
    }
}

/// Min/max/RMS per bucket of `samples_per_bucket` samples (last bucket may be short).
pub fn compute_peaks(samples: &[f32], samples_per_bucket: usize) -> Vec<Peak> {
    let spb = samples_per_bucket.max(1);
    samples
        .chunks(spb)
        .map(|c| {
            let mut a = Acc::EMPTY;
            c.iter().for_each(|&s| a.push(s));
            a.peak()
        })
        .collect()
}

/// Incremental peak builder; feed it audio as it is recorded.
#[derive(Debug, Clone)]
pub struct PeakBuilder {
    sample_rate: u32,
    samples_per_bucket: u32,
    current: Acc,
    base: Vec<Acc>,
    total_frames: u64,
}

impl PeakBuilder {
    /// Builder at the standard base resolution (10 ms buckets).
    pub fn new(sample_rate: u32) -> Self {
        Self::with_bucket(sample_rate, (sample_rate / BASE_BUCKETS_PER_SEC).max(1))
    }

    pub fn with_bucket(sample_rate: u32, samples_per_bucket: u32) -> Self {
        Self {
            sample_rate,
            samples_per_bucket: samples_per_bucket.max(1),
            current: Acc::EMPTY,
            base: Vec::new(),
            total_frames: 0,
        }
    }

    pub fn push(&mut self, samples: &[f32]) {
        for &s in samples {
            self.current.push(s);
            if self.current.n == u64::from(self.samples_per_bucket) {
                self.base.push(self.current);
                self.current = Acc::EMPTY;
            }
        }
        self.total_frames += samples.len() as u64;
    }

    pub fn total_frames(&self) -> u64 {
        self.total_frames
    }

    /// Peaks of the completed base buckets so far (for a live waveform).
    pub fn live_peaks(&self) -> Vec<Peak> {
        self.base.iter().map(Acc::peak).collect()
    }

    pub fn finish(mut self) -> Peaks {
        if self.current.n > 0 {
            self.base.push(self.current);
        }
        let mut levels = Vec::new();
        let mut accs = self.base;
        let mut spb = self.samples_per_bucket;
        loop {
            levels.push(PeakLevel {
                samples_per_bucket: spb,
                peaks: accs.iter().map(|a| PackedPeak::pack(a.peak())).collect(),
            });
            if accs.len() <= 1 || levels.len() >= MAX_LEVELS {
                break;
            }
            accs = accs
                .chunks(LEVEL_FACTOR as usize)
                .map(|c| {
                    let mut a = Acc::EMPTY;
                    c.iter().for_each(|x| a.merge(x));
                    a
                })
                .collect();
            spb = spb.saturating_mul(LEVEL_FACTOR);
        }
        Peaks { sample_rate: self.sample_rate, total_frames: self.total_frames, source_hash: [0; 32], levels }
    }
}

/// One resolution level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeakLevel {
    pub samples_per_bucket: u32,
    pub peaks: Vec<PackedPeak>,
}

/// Multi-resolution peaks of one audio file. `levels[0]` is the finest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peaks {
    pub sample_rate: u32,
    pub total_frames: u64,
    /// BLAKE3 of the source audio file, or all zeros when unknown.
    pub source_hash: [u8; 32],
    pub levels: Vec<PeakLevel>,
}

impl Peaks {
    pub fn from_samples(samples: &[f32], sample_rate: u32) -> Self {
        let mut b = PeakBuilder::new(sample_rate);
        b.push(samples);
        b.finish()
    }

    /// Stream a WAV file (any channel count; downmixed) into peaks.
    /// Records the BLAKE3 hash of the file.
    pub fn from_wav(path: &Path) -> Result<Self> {
        let info = wav::wav_info(path)?;
        let mut b = PeakBuilder::new(info.sample_rate);
        wav::for_each_chunk(path, 8192, |c| b.push(c))?;
        let mut peaks = b.finish();
        peaks.source_hash = hash_file(path)?;
        Ok(peaks)
    }

    pub fn duration_ms(&self) -> u64 {
        wav::samples_to_ms(self.total_frames, self.sample_rate)
    }

    /// Coarsest level whose buckets are not wider than `samples_per_pixel`.
    pub fn level_for(&self, samples_per_pixel: u32) -> &PeakLevel {
        self.levels
            .iter()
            .rev()
            .find(|l| l.samples_per_bucket <= samples_per_pixel.max(1))
            .unwrap_or(&self.levels[0])
    }

    /// `width` buckets covering `[start_ms, end_ms)`, merged from the best
    /// level. Used by the UI to draw a waveform of any zoom.
    pub fn render(&self, start_ms: u64, end_ms: u64, width: usize) -> Vec<Peak> {
        if width == 0 || end_ms <= start_ms || self.levels.is_empty() {
            return Vec::new();
        }
        let start = wav::ms_to_samples(start_ms, self.sample_rate);
        let end = wav::ms_to_samples(end_ms, self.sample_rate).min(self.total_frames);
        let span = end.saturating_sub(start);
        let spp = (span / width as u64).max(1);
        let level = self.level_for(u32::try_from(spp).unwrap_or(u32::MAX));
        let spb = u64::from(level.samples_per_bucket);
        (0..width as u64)
            .map(|px| {
                let s0 = start + span * px / width as u64;
                let s1 = (start + span * (px + 1) / width as u64).max(s0 + 1);
                let b0 = (s0 / spb) as usize;
                let b1 = (s1.div_ceil(spb) as usize).max(b0 + 1);
                let slice = &level.peaks[b0.min(level.peaks.len())..b1.min(level.peaks.len())];
                if slice.is_empty() {
                    return Peak { min: 0.0, max: 0.0, rms: 0.0 };
                }
                let mut min = f32::INFINITY;
                let mut max = f32::NEG_INFINITY;
                let mut sq = 0.0f32;
                for p in slice.iter().map(|p| p.unpack()) {
                    min = min.min(p.min);
                    max = max.max(p.max);
                    sq += p.rms * p.rms;
                }
                Peak { min, max, rms: (sq / slice.len() as f32).sqrt() }
            })
            .collect()
    }

    pub fn write_to(&self, mut w: impl Write) -> Result<()> {
        w.write_all(&PEAKS_MAGIC)?;
        w.write_all(&PEAKS_VERSION.to_le_bytes())?;
        w.write_all(&0u16.to_le_bytes())?;
        w.write_all(&self.sample_rate.to_le_bytes())?;
        w.write_all(&self.total_frames.to_le_bytes())?;
        w.write_all(&self.source_hash)?;
        w.write_all(&(self.levels.len() as u32).to_le_bytes())?;
        for level in &self.levels {
            w.write_all(&level.samples_per_bucket.to_le_bytes())?;
            w.write_all(&(level.peaks.len() as u32).to_le_bytes())?;
            let mut buf = Vec::with_capacity(level.peaks.len() * 3);
            for p in &level.peaks {
                buf.extend_from_slice(&[p.min as u8, p.max as u8, p.rms]);
            }
            w.write_all(&buf)?;
        }
        Ok(())
    }

    pub fn read_from(mut r: impl Read) -> Result<Self> {
        let bad = |m: &str| MediaError::InvalidData(format!("peaks file: {m}"));
        let mut magic = [0u8; 4];
        read_exact(&mut r, &mut magic)?;
        if magic != PEAKS_MAGIC {
            return Err(bad("bad magic"));
        }
        let version = u16::from_le_bytes(read_arr(&mut r)?);
        if version != PEAKS_VERSION {
            return Err(MediaError::Unsupported(format!("peaks version {version}")));
        }
        let _reserved: [u8; 2] = read_arr(&mut r)?;
        let sample_rate = u32::from_le_bytes(read_arr(&mut r)?);
        let total_frames = u64::from_le_bytes(read_arr(&mut r)?);
        let source_hash: [u8; 32] = read_arr(&mut r)?;
        let level_count = u32::from_le_bytes(read_arr(&mut r)?) as usize;
        if level_count == 0 || level_count > MAX_LEVELS {
            return Err(bad("level count"));
        }
        let mut levels = Vec::with_capacity(level_count);
        for _ in 0..level_count {
            let samples_per_bucket = u32::from_le_bytes(read_arr(&mut r)?);
            let count = u32::from_le_bytes(read_arr(&mut r)?) as usize;
            // Sanity bound: a level cannot have more buckets than frames.
            if samples_per_bucket == 0 || count as u64 > total_frames.max(1) {
                return Err(bad("level header"));
            }
            let mut buf = vec![0u8; count * 3];
            read_exact(&mut r, &mut buf)?;
            let peaks = buf
                .as_chunks::<3>()
                .0
                .iter()
                .map(|&[min, max, rms]| PackedPeak { min: min as i8, max: max as i8, rms })
                .collect();
            levels.push(PeakLevel { samples_per_bucket, peaks });
        }
        Ok(Self { sample_rate, total_frames, source_hash, levels })
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension("peaks.tmp");
        {
            let mut w = BufWriter::new(File::create(&tmp)?);
            self.write_to(&mut w)?;
            w.flush()?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self> {
        Self::read_from(BufReader::new(File::open(path)?))
    }
}

fn read_exact(r: &mut impl Read, buf: &mut [u8]) -> Result<()> {
    r.read_exact(buf).map_err(|e| match e.kind() {
        std::io::ErrorKind::UnexpectedEof => MediaError::InvalidData("peaks file truncated".into()),
        _ => MediaError::Io(e),
    })
}

fn read_arr<const N: usize>(r: &mut impl Read) -> Result<[u8; N]> {
    let mut a = [0u8; N];
    read_exact(r, &mut a)?;
    Ok(a)
}

/// BLAKE3 of a file's contents.
pub fn hash_file(path: &Path) -> Result<[u8; 32]> {
    let mut hasher = blake3::Hasher::new();
    let mut f = BufReader::new(File::open(path)?);
    std::io::copy(&mut f, &mut hasher)?;
    Ok(*hasher.finalize().as_bytes())
}

/// `<dir>/<id>-<track>.wav` → `<dir>/<id>-<track>.peaks`.
pub fn sidecar_path(audio: &Path) -> PathBuf {
    audio.with_extension("peaks")
}

/// Peaks of a WAV file, from the sidecar cache when it is current, else
/// computed and written next to the audio. A stale, corrupt or old-version
/// cache is silently rebuilt. Failure to write the cache is not an error.
pub fn load_or_build(audio: &Path) -> Result<Peaks> {
    let cache = sidecar_path(audio);
    if let Ok(cached) = Peaks::load(&cache) {
        if cached.source_hash == hash_file(audio)? {
            return Ok(cached);
        }
        tracing::debug!(path = %cache.display(), "peaks cache stale; rebuilding");
    }
    let peaks = Peaks::from_wav(audio)?;
    if let Err(e) = peaks.save(&cache) {
        tracing::warn!(path = %cache.display(), error = %e, "could not write peaks cache");
    }
    Ok(peaks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal;
    use crate::wav::{SampleFormat, write_wav};

    #[test]
    fn compute_sine_peaks() {
        let a = signal::sine(100.0, 0.5, 16_000, 1000);
        let p = compute_peaks(&a.samples, 1600);
        assert_eq!(p.len(), 10);
        for b in &p {
            assert!((b.max - 0.5).abs() < 0.01 && (b.min + 0.5).abs() < 0.01, "{b:?}");
            assert!((b.rms - 0.5 / 2f32.sqrt()).abs() < 0.01);
        }
        assert!(compute_peaks(&[], 10).is_empty());
        // Short last bucket.
        assert_eq!(compute_peaks(&[0.1; 25], 10).len(), 3);
    }

    #[test]
    fn levels_and_quantization() {
        let a = signal::concat(&[signal::sine(200.0, 0.8, 16_000, 2000), signal::silence(16_000, 2000)]);
        let peaks = Peaks::from_samples(&a.samples, 16_000);
        assert_eq!(peaks.levels[0].samples_per_bucket, 160);
        assert_eq!(peaks.levels[0].peaks.len(), 400);
        assert_eq!(peaks.levels[1].peaks.len(), 100);
        assert_eq!(peaks.levels.last().unwrap().peaks.len(), 1);
        let first = peaks.levels[0].peaks[10].unpack();
        assert!((first.max - 0.8).abs() < 0.02);
        assert_eq!(peaks.levels[0].peaks[300], PackedPeak::default());
        assert_eq!(peaks.duration_ms(), 4000);
    }

    #[test]
    fn incremental_equals_one_shot() {
        let a = signal::white_noise(0.7, 16_000, 1234, 7);
        let mut b = PeakBuilder::new(16_000);
        for c in a.samples.chunks(333) {
            b.push(c);
        }
        assert_eq!(b.live_peaks().len(), 123);
        assert_eq!(b.finish(), Peaks::from_samples(&a.samples, 16_000));
    }

    #[test]
    fn render_any_zoom() {
        let a = signal::concat(&[signal::sine(200.0, 0.5, 16_000, 1000), signal::silence(16_000, 1000)]);
        let peaks = Peaks::from_samples(&a.samples, 16_000);
        let px = peaks.render(0, 2000, 10);
        assert_eq!(px.len(), 10);
        assert!(px[0].max > 0.45 && px[9].max.abs() < 0.01);
        let zoomed = peaks.render(900, 1100, 400);
        assert_eq!(zoomed.len(), 400);
        assert!(zoomed[0].max > 0.3 && zoomed[399].max.abs() < 0.01);
        assert!(peaks.render(10, 10, 5).is_empty());
        assert!(peaks.level_for(10_000).samples_per_bucket <= 10_000);
    }

    #[test]
    fn file_roundtrip_and_cache() {
        let dir = tempfile::tempdir().unwrap();
        let audio = dir.path().join("0190-microphone.wav");
        write_wav(&audio, &signal::sine(300.0, 0.6, 16_000, 1500), SampleFormat::Int16).unwrap();

        let built = load_or_build(&audio).unwrap();
        let cache = sidecar_path(&audio);
        assert_eq!(cache.file_name().unwrap(), "0190-microphone.peaks");
        assert!(cache.exists());
        assert_eq!(Peaks::load(&cache).unwrap(), built);
        assert_ne!(built.source_hash, [0; 32]);

        // Audio changes → cache is stale and rebuilt.
        write_wav(&audio, &signal::silence(16_000, 500), SampleFormat::Int16).unwrap();
        let rebuilt = load_or_build(&audio).unwrap();
        assert_eq!(rebuilt.duration_ms(), 500);
        assert_ne!(rebuilt.source_hash, built.source_hash);

        // Corrupt cache → rebuilt.
        std::fs::write(&cache, b"garbage").unwrap();
        assert_eq!(load_or_build(&audio).unwrap(), rebuilt);
    }

    #[test]
    fn rejects_bad_files() {
        assert!(matches!(Peaks::read_from(&b"NOPE"[..]), Err(MediaError::InvalidData(_))));
        let mut bytes = Vec::new();
        Peaks::from_samples(&[0.5; 1000], 16_000).write_to(&mut bytes).unwrap();
        let mut v2 = bytes.clone();
        v2[4] = 2;
        assert!(matches!(Peaks::read_from(&v2[..]), Err(MediaError::Unsupported(_))));
        bytes.truncate(bytes.len() - 1);
        assert!(matches!(Peaks::read_from(&bytes[..]), Err(MediaError::InvalidData(_))));
    }
}
