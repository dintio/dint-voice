//! Crash-safe incremental WAV writing.
//!
//! The header is written first with sizes that are patched periodically
//! (every 2 s of audio by default) and `sync_data` runs every 10 s, so a
//! killed process leaves a playable file that is at most a few seconds short.
//! [`repair_wav`] fixes the header of a file whose last patch was lost.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use dint_core::TrackKind;
use serde::{Deserialize, Serialize};

use crate::error::{CaptureError, CaptureResult};

/// Sample encoding of a WAV file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WavFormat {
    /// 32-bit IEEE float (same as [`crate::write_wav`]).
    #[default]
    F32,
    /// 16-bit signed PCM (half the size).
    I16,
}

impl WavFormat {
    pub fn bytes_per_sample(self) -> u16 {
        match self {
            Self::F32 => 4,
            Self::I16 => 2,
        }
    }

    fn format_tag(self) -> u16 {
        match self {
            Self::F32 => 3,
            Self::I16 => 1,
        }
    }
}

/// Size of the header written by [`WavWriter`].
pub const WAV_HEADER_LEN: u64 = 44;

/// A file a track writer can write to. Implemented for [`File`]; tests use
/// [`crate::testing::FaultyFile`] to inject ENOSPC/EIO.
pub trait MediaFile: Write + Seek + Send {
    fn sync_data(&mut self) -> io::Result<()>;
    fn set_len(&mut self, len: u64) -> io::Result<()>;
}

impl MediaFile for File {
    fn sync_data(&mut self) -> io::Result<()> {
        File::sync_data(self)
    }
    fn set_len(&mut self, len: u64) -> io::Result<()> {
        File::set_len(self, len)
    }
}

impl MediaFile for Box<dyn MediaFile> {
    fn sync_data(&mut self) -> io::Result<()> {
        (**self).sync_data()
    }
    fn set_len(&mut self, len: u64) -> io::Result<()> {
        (**self).set_len(len)
    }
}

/// Opens the files track writers write to. Injectable for fault tests.
pub type FileFactory = Arc<dyn Fn(&Path) -> io::Result<Box<dyn MediaFile>> + Send + Sync>;

/// Default factory: create (truncate) a regular file.
pub fn real_files() -> FileFactory {
    Arc::new(|p: &Path| {
        let f = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(p)?;
        Ok(Box::new(f) as Box<dyn MediaFile>)
    })
}

/// When the header is patched and data is synced, in media time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlushPolicy {
    pub header_every: Duration,
    pub sync_every: Duration,
}

impl Default for FlushPolicy {
    fn default() -> Self {
        Self { header_every: Duration::from_secs(2), sync_every: Duration::from_secs(10) }
    }
}

fn header(format: WavFormat, sample_rate: u32, data_bytes: u64) -> [u8; WAV_HEADER_LEN as usize] {
    let data = u32::try_from(data_bytes).unwrap_or(u32::MAX - 36);
    let bps = format.bytes_per_sample();
    let mut h = [0u8; WAV_HEADER_LEN as usize];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36u32.saturating_add(data)).to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&format.format_tag().to_le_bytes());
    h[22..24].copy_from_slice(&1u16.to_le_bytes()); // mono
    h[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    h[28..32].copy_from_slice(&(sample_rate * u32::from(bps)).to_le_bytes());
    h[32..34].copy_from_slice(&bps.to_le_bytes());
    h[34..36].copy_from_slice(&(bps * 8).to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data.to_le_bytes());
    h
}

/// Incremental mono WAV writer with periodic header patches.
pub struct WavWriter<F: MediaFile> {
    file: F,
    format: WavFormat,
    sample_rate: u32,
    data_bytes: u64,
    header_bytes: u64,
    synced_bytes: u64,
    policy: FlushPolicy,
    buf: Vec<u8>,
    /// A write failed; further writes are refused but the header can still be fixed.
    broken: bool,
}

impl<F: MediaFile> WavWriter<F> {
    pub fn new(mut file: F, sample_rate: u32, format: WavFormat, policy: FlushPolicy) -> io::Result<Self> {
        if sample_rate == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "sample rate must be > 0"));
        }
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&header(format, sample_rate, 0))?;
        file.sync_data()?;
        Ok(Self {
            file,
            format,
            sample_rate,
            data_bytes: 0,
            header_bytes: 0,
            synced_bytes: 0,
            policy,
            buf: Vec::new(),
            broken: false,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn format(&self) -> WavFormat {
        self.format
    }

    pub fn samples(&self) -> u64 {
        self.data_bytes / u64::from(self.format.bytes_per_sample())
    }

    pub fn data_bytes(&self) -> u64 {
        self.data_bytes
    }

    pub fn duration(&self) -> Duration {
        Duration::from_nanos(self.samples() * 1_000_000_000 / u64::from(self.sample_rate))
    }

    fn bytes_for(&self, d: Duration) -> u64 {
        let bytes_per_sec = u64::from(self.sample_rate) * u64::from(self.format.bytes_per_sample());
        (bytes_per_sec as u128 * d.as_nanos() / 1_000_000_000) as u64
    }

    pub fn write_samples(&mut self, samples: &[f32]) -> io::Result<()> {
        if self.broken {
            return Err(io::Error::other("writer failed earlier"));
        }
        let mut buf = std::mem::take(&mut self.buf);
        buf.clear();
        match self.format {
            WavFormat::F32 => buf.extend(samples.iter().flat_map(|s| s.to_le_bytes())),
            WavFormat::I16 => buf.extend(
                samples.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32_767.0).round() as i16).to_le_bytes()),
            ),
        }
        let r = self.file.write_all(&buf);
        self.buf = buf;
        match r {
            Ok(()) => {
                self.data_bytes += (samples.len() * usize::from(self.format.bytes_per_sample())) as u64;
                self.maybe_flush()
            }
            Err(e) => {
                self.broken = true;
                // Keep what made it to disk, cut at the last whole sample.
                let _ = self.resync_len();
                Err(e)
            }
        }
    }

    pub fn write_silence(&mut self, samples: u64) -> io::Result<()> {
        let zeros = [0f32; 1024];
        let mut left = samples;
        while left > 0 {
            let n = left.min(zeros.len() as u64) as usize;
            self.write_samples(&zeros[..n])?;
            left -= n as u64;
        }
        Ok(())
    }

    fn resync_len(&mut self) -> io::Result<()> {
        let len = self.file.seek(SeekFrom::End(0))?;
        let block = u64::from(self.format.bytes_per_sample());
        let data = (len.saturating_sub(WAV_HEADER_LEN) / block) * block;
        self.data_bytes = data;
        self.file.set_len(WAV_HEADER_LEN + data)?;
        self.file.seek(SeekFrom::End(0))?;
        Ok(())
    }

    fn maybe_flush(&mut self) -> io::Result<()> {
        if self.data_bytes - self.header_bytes >= self.bytes_for(self.policy.header_every).max(1) {
            self.flush_header()?;
        }
        if self.data_bytes - self.synced_bytes >= self.bytes_for(self.policy.sync_every).max(1) {
            self.sync()?;
        }
        Ok(())
    }

    /// Patch RIFF and data sizes with the current length.
    pub fn flush_header(&mut self) -> io::Result<()> {
        self.file.flush()?;
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&header(self.format, self.sample_rate, self.data_bytes))?;
        self.file.seek(SeekFrom::Start(WAV_HEADER_LEN + self.data_bytes))?;
        self.header_bytes = self.data_bytes;
        Ok(())
    }

    /// Patch the header and `fsync` the data.
    pub fn sync(&mut self) -> io::Result<()> {
        self.flush_header()?;
        self.file.sync_data()?;
        self.synced_bytes = self.data_bytes;
        Ok(())
    }

    /// Final header patch + sync. Works after a failed write too (keeps what was written).
    pub fn finish(mut self) -> io::Result<(F, u64)> {
        if self.broken {
            self.resync_len()?;
        }
        self.sync()?;
        let samples = self.samples();
        Ok((self.file, samples))
    }
}

/// Result of a finalized track file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinishedTrack {
    pub kind: TrackKind,
    pub path: PathBuf,
    pub bytes: u64,
    pub duration_ms: u64,
}

/// A track file being written during a recording (audio here, video in `dint-video`).
pub trait TrackWriter: Send {
    fn kind(&self) -> TrackKind;
    /// File currently being written (usually `*.part`).
    fn path(&self) -> &Path;
    fn bytes_written(&self) -> u64;
    /// Media time written so far.
    fn media_ns(&self) -> u64;
    /// Make everything written so far durable and playable.
    fn sync(&mut self) -> io::Result<()>;
    /// Close the file and move it to its final name.
    fn finalize(self: Box<Self>) -> io::Result<FinishedTrack>;
    /// The session reached `Recording`: its timeline starts at `t0_ns`
    /// (recording clock). Video writers start their pacer and pump here.
    fn begin(&mut self, _t0_ns: u64) {}
    /// The session paused: stop advancing media time (video pacers). Audio
    /// writers need nothing here because the session stops feeding them.
    fn pause(&mut self) {}
    /// The session resumed after [`TrackWriter::pause`].
    fn resume(&mut self) {}
}

/// Audio track writer.
pub trait AudioTrackWriter: TrackWriter {
    fn sample_rate(&self) -> u32;
    fn write_samples(&mut self, samples: &[f32]) -> io::Result<()>;
    fn write_silence(&mut self, samples: u64) -> io::Result<()>;
    fn samples(&self) -> u64;
}

/// `<final>.part` path used while writing.
pub fn part_path(final_path: &Path) -> PathBuf {
    let mut s = final_path.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

/// WAV file for one audio track: writes `<path>.part`, renames on finalize.
pub struct WavTrackWriter {
    kind: TrackKind,
    part: PathBuf,
    final_path: PathBuf,
    wav: WavWriter<Box<dyn MediaFile>>,
}

impl WavTrackWriter {
    pub fn create(
        kind: TrackKind,
        final_path: impl Into<PathBuf>,
        sample_rate: u32,
        format: WavFormat,
        policy: FlushPolicy,
        files: &FileFactory,
    ) -> io::Result<Self> {
        let final_path = final_path.into();
        let part = part_path(&final_path);
        let file = files(&part)?;
        let wav = WavWriter::new(file, sample_rate, format, policy)?;
        Ok(Self { kind, part, final_path, wav })
    }

    pub fn final_path(&self) -> &Path {
        &self.final_path
    }
}

impl TrackWriter for WavTrackWriter {
    fn kind(&self) -> TrackKind {
        self.kind
    }
    fn path(&self) -> &Path {
        &self.part
    }
    fn bytes_written(&self) -> u64 {
        WAV_HEADER_LEN + self.wav.data_bytes()
    }
    fn media_ns(&self) -> u64 {
        self.wav.duration().as_nanos() as u64
    }
    fn sync(&mut self) -> io::Result<()> {
        self.wav.sync()
    }
    fn finalize(self: Box<Self>) -> io::Result<FinishedTrack> {
        let duration_ms = self.wav.duration().as_millis() as u64;
        let bytes = self.bytes_written();
        let (file, _) = self.wav.finish()?;
        drop(file);
        std::fs::rename(&self.part, &self.final_path)?;
        Ok(FinishedTrack { kind: self.kind, path: self.final_path, bytes, duration_ms })
    }
}

impl AudioTrackWriter for WavTrackWriter {
    fn sample_rate(&self) -> u32 {
        self.wav.sample_rate()
    }
    fn write_samples(&mut self, samples: &[f32]) -> io::Result<()> {
        self.wav.write_samples(samples)
    }
    fn write_silence(&mut self, samples: u64) -> io::Result<()> {
        self.wav.write_silence(samples)
    }
    fn samples(&self) -> u64 {
        self.wav.samples()
    }
}

/// What [`repair_wav`] found and fixed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepairedWav {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub data_bytes: u64,
    pub duration_ms: u64,
    /// The header was out of date and has been rewritten.
    pub header_fixed: bool,
    /// Bytes of a partial trailing sample frame that were cut off.
    pub truncated_bytes: u64,
}

/// Fix the header of a WAV file whose sizes were not updated (crash, kill,
/// power loss): data size = everything after the `data` chunk header, cut to
/// whole sample frames.
pub fn repair_wav(path: &Path) -> CaptureResult<RepairedWav> {
    let mut f = OpenOptions::new().read(true).write(true).open(path)?;
    let len = f.metadata()?.len();
    let mut head = [0u8; 12];
    f.read_exact(&mut head).map_err(|_| CaptureError::InvalidWav("file too short".into()))?;
    if &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
        return Err(CaptureError::InvalidWav("missing RIFF/WAVE".into()));
    }
    let mut pos = 12u64;
    let mut fmt: Option<(u16, u32, u16, u16)> = None;
    let data_pos = loop {
        let mut ch = [0u8; 8];
        f.seek(SeekFrom::Start(pos))?;
        if f.read_exact(&mut ch).is_err() {
            return Err(CaptureError::InvalidWav("no data chunk".into()));
        }
        let size = u64::from(u32::from_le_bytes(ch[4..8].try_into().unwrap()));
        if &ch[0..4] == b"data" {
            break pos;
        }
        if &ch[0..4] == b"fmt " {
            let mut b = [0u8; 16];
            f.read_exact(&mut b).map_err(|_| CaptureError::InvalidWav("short fmt chunk".into()))?;
            let channels = u16::from_le_bytes([b[2], b[3]]);
            let rate = u32::from_le_bytes(b[4..8].try_into().unwrap());
            let align = u16::from_le_bytes([b[12], b[13]]);
            let bits = u16::from_le_bytes([b[14], b[15]]);
            fmt = Some((channels, rate, align, bits));
        }
        pos += 8 + size + (size & 1);
    };
    let (channels, rate, align, bits) = fmt.ok_or_else(|| CaptureError::InvalidWav("no fmt chunk".into()))?;
    if rate == 0 || align == 0 {
        return Err(CaptureError::InvalidWav("invalid fmt chunk".into()));
    }
    let data_start = data_pos + 8;
    let raw = len.saturating_sub(data_start);
    let data = raw / u64::from(align) * u64::from(align);
    let data32 = u32::try_from(data).unwrap_or(u32::MAX - 1) & !1;
    let riff = u32::try_from(data_start - 8 + u64::from(data32)).unwrap_or(u32::MAX);

    let mut cur = [0u8; 4];
    f.seek(SeekFrom::Start(4))?;
    f.read_exact(&mut cur)?;
    let old_riff = u32::from_le_bytes(cur);
    f.seek(SeekFrom::Start(data_pos + 4))?;
    f.read_exact(&mut cur)?;
    let old_data = u32::from_le_bytes(cur);
    let header_fixed = old_riff != riff || old_data != data32;
    if header_fixed {
        f.seek(SeekFrom::Start(4))?;
        f.write_all(&riff.to_le_bytes())?;
        f.seek(SeekFrom::Start(data_pos + 4))?;
        f.write_all(&data32.to_le_bytes())?;
    }
    if raw != data {
        f.set_len(data_start + data)?;
    }
    f.sync_all()?;
    let frames = data / u64::from(align);
    Ok(RepairedWav {
        sample_rate: rate,
        channels,
        bits_per_sample: bits,
        data_bytes: data,
        duration_ms: frames * 1000 / u64::from(rate),
        header_fixed,
        truncated_bytes: raw - data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FaultyFile;

    fn read_all(path: &Path) -> (hound::WavSpec, Vec<f32>) {
        let mut r = hound::WavReader::open(path).unwrap();
        let spec = r.spec();
        let s = match spec.sample_format {
            hound::SampleFormat::Float => r.samples::<f32>().map(|s| s.unwrap()).collect(),
            hound::SampleFormat::Int => {
                r.samples::<i16>().map(|s| f32::from(s.unwrap()) / 32_767.0).collect()
            }
        };
        (spec, s)
    }

    #[test]
    fn writes_float_and_int16_that_hound_reads() {
        let dir = tempfile::tempdir().unwrap();
        for format in [WavFormat::F32, WavFormat::I16] {
            let path = dir.path().join(format!("{format:?}.wav"));
            let mut w =
                WavWriter::new(File::create(&path).unwrap(), 16_000, format, FlushPolicy::default()).unwrap();
            w.write_samples(&[0.0, 0.5, -0.5, 1.0]).unwrap();
            w.write_silence(2).unwrap();
            assert_eq!(w.samples(), 6);
            w.finish().unwrap();
            let (spec, s) = read_all(&path);
            assert_eq!((spec.channels, spec.sample_rate), (1, 16_000));
            assert_eq!(spec.bits_per_sample, format.bytes_per_sample() * 8);
            assert_eq!(s.len(), 6);
            assert!((s[1] - 0.5).abs() < 1e-3 && (s[2] + 0.5).abs() < 1e-3);
            assert_eq!(&s[4..], &[0.0, 0.0]);
        }
    }

    #[test]
    fn header_is_patched_periodically_so_kill_leaves_playable_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.wav");
        let policy =
            FlushPolicy { header_every: Duration::from_millis(100), sync_every: Duration::from_secs(1) };
        let mut w = WavWriter::new(File::create(&path).unwrap(), 1000, WavFormat::F32, policy).unwrap();
        w.write_samples(&[0.1; 250]).unwrap(); // header patched at 250 (>=100)
        w.write_samples(&[0.1; 50]).unwrap(); // 300 total; not patched (50 < 100)
        // "Kill": drop without finish.
        drop(w);
        let (_, s) = read_all(&path);
        assert_eq!(s.len(), 250, "readable up to the last header patch");
        let fixed = repair_wav(&path).unwrap();
        assert!(fixed.header_fixed);
        assert_eq!(fixed.data_bytes, 300 * 4);
        assert_eq!(fixed.duration_ms, 300);
        assert_eq!(read_all(&path).1.len(), 300);
        // Second repair is a no-op.
        assert!(!repair_wav(&path).unwrap().header_fixed);
    }

    #[test]
    fn repair_cuts_partial_sample() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.wav");
        let w = WavWriter::new(File::create(&path).unwrap(), 8000, WavFormat::I16, FlushPolicy::default())
            .unwrap();
        drop(w);
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(&[1, 0, 2, 0, 3]).unwrap();
        drop(f);
        let r = repair_wav(&path).unwrap();
        assert_eq!((r.data_bytes, r.truncated_bytes), (4, 1));
        assert_eq!(std::fs::metadata(&path).unwrap().len(), WAV_HEADER_LEN + 4);
        assert_eq!(read_all(&path).1.len(), 2);
    }

    #[test]
    fn repair_handles_hound_written_files_and_rejects_garbage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.wav");
        crate::write_wav(&path, &dint_plugin::AudioChunk { sample_rate: 16_000, samples: vec![0.25; 160] })
            .unwrap();
        let r = repair_wav(&path).unwrap();
        assert_eq!((r.duration_ms, r.header_fixed), (10, false));
        let junk = dir.path().join("junk.wav");
        std::fs::write(&junk, b"not a wav file at all").unwrap();
        assert!(matches!(repair_wav(&junk), Err(CaptureError::InvalidWav(_))));
        std::fs::write(&junk, b"RIFF").unwrap();
        assert!(matches!(repair_wav(&junk), Err(CaptureError::InvalidWav(_))));
    }

    #[test]
    fn disk_full_mid_write_keeps_valid_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("full.wav");
        // 44 header + 1000 bytes allowed; 1000 is not a multiple of 4... well it is, use 1002.
        let file = FaultyFile::create(&path, Some(WAV_HEADER_LEN + 1002)).unwrap();
        let mut w = WavWriter::new(file, 16_000, WavFormat::F32, FlushPolicy::default()).unwrap();
        w.write_samples(&[0.5; 200]).unwrap();
        let err = w.write_samples(&[0.5; 200]).unwrap_err();
        assert!(crate::error::is_disk_full(&err), "{err:?}");
        assert!(w.write_samples(&[0.5]).is_err(), "refuses after failure");
        let (_, n) = w.finish().unwrap();
        assert_eq!(n, 250);
        let (_, s) = read_all(&path);
        assert_eq!(s.len(), 250);
        assert!(s.iter().all(|&x| x == 0.5));
    }

    #[test]
    fn track_writer_renames_part_on_finalize() {
        let dir = tempfile::tempdir().unwrap();
        let final_path = dir.path().join("x-microphone.wav");
        let mut w = WavTrackWriter::create(
            TrackKind::Microphone,
            &final_path,
            16_000,
            WavFormat::F32,
            FlushPolicy::default(),
            &real_files(),
        )
        .unwrap();
        assert!(w.path().ends_with("x-microphone.wav.part"));
        w.write_samples(&[0.0; 1600]).unwrap();
        assert_eq!(w.media_ns(), 100_000_000);
        let done = Box::new(w).finalize().unwrap();
        assert_eq!(done.duration_ms, 100);
        assert_eq!(done.bytes, WAV_HEADER_LEN + 6400);
        assert!(final_path.exists() && !part_path(&final_path).exists());
    }

    #[test]
    fn zero_rate_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let f = File::create(dir.path().join("z.wav")).unwrap();
        assert!(WavWriter::new(f, 0, WavFormat::F32, FlushPolicy::default()).is_err());
    }
}
