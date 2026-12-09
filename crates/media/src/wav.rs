//! WAV helpers shared by every module: read (downmixed to mono), write,
//! stream in chunks and repair truncated files.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::error::{MediaError, Result};

/// Mono PCM audio, f32 samples in `[-1, 1]`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AudioBuf {
    pub sample_rate: u32,
    pub samples: Vec<f32>,
}

impl AudioBuf {
    pub fn new(sample_rate: u32, samples: Vec<f32>) -> Self {
        Self { sample_rate, samples }
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn duration_ms(&self) -> u64 {
        samples_to_ms(self.samples.len() as u64, self.sample_rate)
    }
}

/// Sample encoding of a WAV file we write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SampleFormat {
    /// 16-bit signed PCM (half the size; what most tools expect).
    Int16,
    /// 32-bit IEEE float (lossless for our f32 pipeline; what capture writes).
    #[default]
    Float32,
}

impl SampleFormat {
    pub(crate) fn spec(self, sample_rate: u32, channels: u16) -> hound::WavSpec {
        match self {
            Self::Int16 => hound::WavSpec {
                channels,
                sample_rate,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
            Self::Float32 => hound::WavSpec {
                channels,
                sample_rate,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        }
    }
}

/// Basic facts about a WAV file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavInfo {
    pub sample_rate: u32,
    pub channels: u16,
    /// Samples per channel.
    pub frames: u64,
    pub bits_per_sample: u16,
    pub float: bool,
}

impl WavInfo {
    pub fn duration_ms(&self) -> u64 {
        samples_to_ms(self.frames, self.sample_rate)
    }

    fn from_spec(spec: hound::WavSpec, frames: u64) -> Self {
        Self {
            sample_rate: spec.sample_rate,
            channels: spec.channels,
            frames,
            bits_per_sample: spec.bits_per_sample,
            float: spec.sample_format == hound::SampleFormat::Float,
        }
    }
}

pub(crate) fn samples_to_ms(samples: u64, sample_rate: u32) -> u64 {
    if sample_rate == 0 { 0 } else { samples * 1000 / u64::from(sample_rate) }
}

pub(crate) fn ms_to_samples(ms: u64, sample_rate: u32) -> u64 {
    ms * u64::from(sample_rate) / 1000
}

/// Read header information only.
pub fn wav_info(path: &Path) -> Result<WavInfo> {
    let reader = hound::WavReader::open(path)?;
    Ok(WavInfo::from_spec(reader.spec(), u64::from(reader.duration())))
}

/// Read a whole WAV file and downmix it to mono.
pub fn read_wav(path: &Path) -> Result<AudioBuf> {
    let mut samples = Vec::new();
    let info = for_each_chunk(path, 4096, |chunk| samples.extend_from_slice(chunk))?;
    Ok(AudioBuf { sample_rate: info.sample_rate, samples })
}

/// Stream a WAV file as mono f32 chunks of at most `frames_per_chunk` frames.
/// Integer formats (8/16/24/32 bit) and 32-bit float are supported.
pub fn for_each_chunk(path: &Path, frames_per_chunk: usize, mut f: impl FnMut(&[f32])) -> Result<WavInfo> {
    let frames_per_chunk = frames_per_chunk.max(1);
    let mut reader = hound::WavReader::open(path)?;
    let spec = reader.spec();
    let channels = usize::from(spec.channels.max(1));
    let mut interleaved = Vec::with_capacity(frames_per_chunk * channels);
    let mut mono = Vec::with_capacity(frames_per_chunk);
    let mut frames = 0u64;

    let mut flush = |interleaved: &mut Vec<f32>, mono: &mut Vec<f32>, frames: &mut u64| {
        mono.clear();
        for frame in interleaved.chunks_exact(channels) {
            mono.push(frame.iter().sum::<f32>() / channels as f32);
        }
        *frames += mono.len() as u64;
        if !mono.is_empty() {
            f(mono);
        }
        interleaved.clear();
    };

    match spec.sample_format {
        hound::SampleFormat::Float => {
            for s in reader.samples::<f32>() {
                interleaved.push(s?);
                if interleaved.len() == frames_per_chunk * channels {
                    flush(&mut interleaved, &mut mono, &mut frames);
                }
            }
        }
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1u64 << (spec.bits_per_sample.clamp(1, 32) - 1)) as f32;
            for s in reader.samples::<i32>() {
                interleaved.push(s? as f32 * scale);
                if interleaved.len() == frames_per_chunk * channels {
                    flush(&mut interleaved, &mut mono, &mut frames);
                }
            }
        }
    }
    // A trailing incomplete frame (truncated file) is dropped.
    interleaved.truncate(interleaved.len() / channels * channels);
    flush(&mut interleaved, &mut mono, &mut frames);
    Ok(WavInfo::from_spec(spec, frames))
}

/// Write mono audio to a WAV file.
pub fn write_wav(path: &Path, audio: &AudioBuf, format: SampleFormat) -> Result<()> {
    let mut writer = hound::WavWriter::create(path, format.spec(audio.sample_rate, 1))?;
    write_samples(&mut writer, &audio.samples, format)?;
    writer.finalize()?;
    Ok(())
}

pub(crate) fn write_samples<W: Write + Seek>(
    writer: &mut hound::WavWriter<W>,
    samples: &[f32],
    format: SampleFormat,
) -> Result<()> {
    match format {
        SampleFormat::Float32 => {
            for &s in samples {
                writer.write_sample(s)?;
            }
        }
        SampleFormat::Int16 => {
            for &s in samples {
                writer.write_sample(f32_to_i16(s))?;
            }
        }
    }
    Ok(())
}

pub(crate) fn f32_to_i16(s: f32) -> i16 {
    (s.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

/// Fix the RIFF and `data` chunk sizes of a WAV file whose writer never
/// finalized (crash, kill, power loss). The data length becomes whatever is
/// on disk, rounded down to whole frames; a dangling partial frame is cut.
///
/// Returns the header info of the repaired file. Fails when the header itself
/// (RIFF/WAVE + `fmt `) is incomplete: such a file holds no usable audio.
pub fn repair_wav(path: &Path) -> Result<WavInfo> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let file_len = file.metadata()?.len();
    let mut header = [0u8; 12];
    read_exact_or(&mut file, &mut header, "file shorter than a RIFF header")?;
    if &header[0..4] != b"RIFF" || &header[8..12] != b"WAVE" {
        return Err(MediaError::InvalidData("not a RIFF/WAVE file".into()));
    }

    let mut pos = 12u64;
    let mut block_align: Option<u64> = None;
    loop {
        if pos + 8 > file_len {
            return Err(MediaError::InvalidData("no data chunk".into()));
        }
        file.seek(SeekFrom::Start(pos))?;
        let mut chunk = [0u8; 8];
        read_exact_or(&mut file, &mut chunk, "truncated chunk header")?;
        let id = &chunk[0..4];
        let size = u64::from(u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]));
        if id == b"fmt " {
            let mut fmt = [0u8; 16];
            read_exact_or(&mut file, &mut fmt, "truncated fmt chunk")?;
            block_align = Some(u64::from(u16::from_le_bytes([fmt[12], fmt[13]])).max(1));
        } else if id == b"data" {
            let align = block_align.ok_or_else(|| MediaError::InvalidData("data chunk before fmt".into()))?;
            let data_start = pos + 8;
            let data_len = (file_len.saturating_sub(data_start)) / align * align;
            let new_len = data_start + data_len;
            file.set_len(new_len)?;
            let data_size = u32::try_from(data_len)
                .map_err(|_| MediaError::Unsupported("WAV data larger than 4 GiB".into()))?;
            let riff_size = u32::try_from(new_len - 8)
                .map_err(|_| MediaError::Unsupported("WAV file larger than 4 GiB".into()))?;
            file.seek(SeekFrom::Start(pos + 4))?;
            file.write_all(&data_size.to_le_bytes())?;
            file.seek(SeekFrom::Start(4))?;
            file.write_all(&riff_size.to_le_bytes())?;
            file.sync_all()?;
            drop(file);
            return wav_info(path);
        }
        // Chunks are word-aligned.
        pos += 8 + size + (size & 1);
    }
}

fn read_exact_or(file: &mut File, buf: &mut [u8], what: &str) -> Result<()> {
    file.read_exact(buf).map_err(|e| match e.kind() {
        std::io::ErrorKind::UnexpectedEof => MediaError::InvalidData(what.into()),
        _ => MediaError::Io(e),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal;

    #[test]
    fn roundtrip_float_and_int16() {
        let dir = tempfile::tempdir().unwrap();
        let audio = signal::sine(440.0, 0.5, 16_000, 250);
        for format in [SampleFormat::Float32, SampleFormat::Int16] {
            let path = dir.path().join(format!("{format:?}.wav"));
            write_wav(&path, &audio, format).unwrap();
            let back = read_wav(&path).unwrap();
            assert_eq!(back.sample_rate, 16_000);
            assert_eq!(back.len(), audio.len());
            let max_err =
                audio.samples.iter().zip(&back.samples).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(max_err < 1e-3, "{format:?}: {max_err}");
            assert_eq!(wav_info(&path).unwrap().duration_ms(), 250);
        }
    }

    #[test]
    fn stereo_is_downmixed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stereo.wav");
        let spec = SampleFormat::Float32.spec(8000, 2);
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        for _ in 0..100 {
            w.write_sample(1.0f32).unwrap();
            w.write_sample(0.0f32).unwrap();
        }
        w.finalize().unwrap();
        let mono = read_wav(&path).unwrap();
        assert_eq!(mono.len(), 100);
        assert!(mono.samples.iter().all(|&s| (s - 0.5).abs() < 1e-6));
    }

    #[test]
    fn repair_truncated_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cut.wav");
        let audio = signal::sine(220.0, 0.3, 16_000, 1000);
        write_wav(&path, &audio, SampleFormat::Int16).unwrap();
        // Simulate a crash: header sizes say 0 and the tail is cut mid-sample.
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.truncate(44 + 2 * 8000 + 1);
        bytes[4..8].copy_from_slice(&0u32.to_le_bytes());
        bytes[40..44].copy_from_slice(&0u32.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();

        let info = repair_wav(&path).unwrap();
        assert_eq!(info.frames, 8000);
        assert_eq!(info.duration_ms(), 500);
        let back = read_wav(&path).unwrap();
        assert_eq!(back.samples.len(), 8000);
        assert!((back.samples[100] - audio.samples[100]).abs() < 1e-3);
    }

    #[test]
    fn repair_rejects_garbage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.wav");
        std::fs::write(&path, b"RIFF").unwrap();
        assert!(matches!(repair_wav(&path), Err(MediaError::InvalidData(_))));
        std::fs::write(&path, b"RIFF\0\0\0\0WAVEjunk").unwrap();
        assert!(matches!(repair_wav(&path), Err(MediaError::InvalidData(_))));
    }
}
