//! Archive codecs behind one [`AudioCodec`] trait.
//!
//! - [`WavCodec`]: always available (lossless, crash-safe recording format).
//! - `OggOpusCodec` (feature **`opus`**): Ogg Opus (RFC 7845) via `opus`
//!   (libopus through `opusic-sys`, statically compiled from source) and the
//!   pure-Rust `ogg` crate. libopus needs **`cmake` at build time** (no system
//!   library at runtime); that is why the feature is off by default. Without
//!   it the archive stays WAV (`audio.archive_codec = "wav"`).
//!
//! Recording always goes to WAV first; [`transcode_verified`] converts after
//! the accurate pass and only deletes the WAV once the new file decodes and
//! its duration matches (06-voice, B10).

use std::path::Path;

use crate::error::{MediaError, Result};
use crate::wav::{self, AudioBuf, SampleFormat};

/// Encoder settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodeOptions {
    /// Target bitrate (lossy codecs). 06-voice: dictation 24 kbit/s, meetings 32 kbit/s.
    pub bitrate_bps: u32,
    /// Sample format for WAV output.
    pub wav_format: SampleFormat,
}

impl EncodeOptions {
    pub const DICTATION: Self = Self { bitrate_bps: 24_000, wav_format: SampleFormat::Int16 };
    pub const MEETING: Self = Self { bitrate_bps: 32_000, wav_format: SampleFormat::Int16 };
}

impl Default for EncodeOptions {
    fn default() -> Self {
        Self::MEETING
    }
}

/// An archive format for mono audio.
pub trait AudioCodec: Send + Sync {
    /// Stable id, matches the `audio.archive_codec` setting (`"wav"`, `"opus"`).
    fn id(&self) -> &'static str;
    /// File extension without dot.
    fn extension(&self) -> &'static str;
    fn encode(&self, audio: &AudioBuf, output: &Path, opts: &EncodeOptions) -> Result<()>;
    fn decode(&self, input: &Path) -> Result<AudioBuf>;
    /// Duration in ms (may read the whole file).
    fn duration_ms(&self, input: &Path) -> Result<u64> {
        Ok(self.decode(input)?.duration_ms())
    }
}

/// Uncompressed WAV.
#[derive(Debug, Clone, Copy, Default)]
pub struct WavCodec;

impl AudioCodec for WavCodec {
    fn id(&self) -> &'static str {
        "wav"
    }
    fn extension(&self) -> &'static str {
        "wav"
    }
    fn encode(&self, audio: &AudioBuf, output: &Path, opts: &EncodeOptions) -> Result<()> {
        wav::write_wav(output, audio, opts.wav_format)
    }
    fn decode(&self, input: &Path) -> Result<AudioBuf> {
        wav::read_wav(input)
    }
    fn duration_ms(&self, input: &Path) -> Result<u64> {
        Ok(wav::wav_info(input)?.duration_ms())
    }
}

/// Codecs compiled into this build, by id.
pub fn available_codecs() -> Vec<Box<dyn AudioCodec>> {
    #[allow(unused_mut)]
    let mut v: Vec<Box<dyn AudioCodec>> = vec![Box::new(WavCodec)];
    #[cfg(feature = "opus")]
    v.push(Box::new(OggOpusCodec));
    v
}

/// Look up a codec by id; `None` when not compiled in.
pub fn codec_by_id(id: &str) -> Option<Box<dyn AudioCodec>> {
    available_codecs().into_iter().find(|c| c.id() == id)
}

/// Result of [`transcode_verified`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscodeReport {
    pub source_ms: u64,
    pub output_ms: u64,
    pub source_bytes: u64,
    pub output_bytes: u64,
    pub source_deleted: bool,
}

/// Convert a WAV to `codec`, decode the result and compare durations
/// (tolerance `max(40 ms, 0.1 %)`). Writes to `<output>.part` and renames
/// on success, so a kill mid-way leaves the WAV and no half file. The WAV is
/// deleted only when `delete_source` and verification passed.
pub fn transcode_verified(
    wav_path: &Path,
    output: &Path,
    codec: &dyn AudioCodec,
    opts: &EncodeOptions,
    delete_source: bool,
) -> Result<TranscodeReport> {
    let audio = wav::read_wav(wav_path)?;
    let part = {
        let mut s = output.as_os_str().to_owned();
        s.push(".part");
        std::path::PathBuf::from(s)
    };
    codec.encode(&audio, &part, opts)?;
    let check = (|| {
        let decoded = codec.decode(&part)?;
        let (a, b) = (audio.duration_ms(), decoded.duration_ms());
        let tol = (a / 1000).max(40);
        if a.abs_diff(b) > tol {
            return Err(MediaError::Verification(format!("duration {b} ms, expected {a} ms")));
        }
        Ok(b)
    })();
    let output_ms = match check {
        Ok(ms) => ms,
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
    };
    std::fs::rename(&part, output)?;
    let source_bytes = std::fs::metadata(wav_path)?.len();
    let output_bytes = std::fs::metadata(output)?.len();
    if delete_source {
        std::fs::remove_file(wav_path)?;
    }
    Ok(TranscodeReport {
        source_ms: audio.duration_ms(),
        output_ms,
        source_bytes,
        output_bytes,
        source_deleted: delete_source,
    })
}

#[cfg(feature = "opus")]
pub use opus_impl::OggOpusCodec;

#[cfg(feature = "opus")]
mod opus_impl {
    use std::fs::File;
    use std::io::{BufReader, BufWriter, Write};
    use std::path::Path;

    use ogg::{PacketReader, PacketWriteEndInfo, PacketWriter};

    use super::{AudioCodec, EncodeOptions};
    use crate::error::{MediaError, Result};
    use crate::resample::{Quality, resample};
    use crate::wav::AudioBuf;

    /// Opus-native rates; anything else is resampled to 48 kHz first.
    const OPUS_RATES: [u32; 5] = [8000, 12_000, 16_000, 24_000, 48_000];
    const FRAME_MS: u32 = 20;
    const GRANULE_RATE: u64 = 48_000;
    const VENDOR: &str = "dint-media";

    /// Ogg Opus, mono, 20 ms frames, VOIP application.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct OggOpusCodec;

    fn err(e: impl std::fmt::Display) -> MediaError {
        MediaError::Codec(e.to_string())
    }

    fn opus_head(pre_skip: u16, input_rate: u32) -> Vec<u8> {
        let mut h = Vec::with_capacity(19);
        h.extend_from_slice(b"OpusHead");
        h.push(1); // version
        h.push(1); // channels
        h.extend_from_slice(&pre_skip.to_le_bytes());
        h.extend_from_slice(&input_rate.to_le_bytes());
        h.extend_from_slice(&0i16.to_le_bytes()); // output gain
        h.push(0); // mapping family
        h
    }

    fn opus_tags() -> Vec<u8> {
        let mut t = Vec::new();
        t.extend_from_slice(b"OpusTags");
        t.extend_from_slice(&(VENDOR.len() as u32).to_le_bytes());
        t.extend_from_slice(VENDOR.as_bytes());
        t.extend_from_slice(&0u32.to_le_bytes());
        t
    }

    impl AudioCodec for OggOpusCodec {
        fn id(&self) -> &'static str {
            "opus"
        }
        fn extension(&self) -> &'static str {
            "opus"
        }

        fn encode(&self, audio: &AudioBuf, output: &Path, opts: &EncodeOptions) -> Result<()> {
            let (rate, samples) = if OPUS_RATES.contains(&audio.sample_rate) {
                (audio.sample_rate, std::borrow::Cow::Borrowed(&audio.samples[..]))
            } else {
                (
                    48_000,
                    std::borrow::Cow::Owned(resample(
                        &audio.samples,
                        audio.sample_rate,
                        48_000,
                        Quality::High,
                    )?),
                )
            };
            let mut enc =
                opus::Encoder::new(rate, opus::Channels::Mono, opus::Application::Voip).map_err(err)?;
            enc.set_bitrate(opus::Bitrate::Bits(opts.bitrate_bps as i32)).map_err(err)?;
            let scale = GRANULE_RATE / u64::from(rate);
            let lookahead = enc.get_lookahead().map_err(err)? as u64;
            let pre_skip = u16::try_from(lookahead * scale).map_err(err)?;
            let frame = (rate * FRAME_MS / 1000) as usize;
            let serial = 0x6469_6e74; // "dint"

            let mut w = PacketWriter::new(BufWriter::new(File::create(output)?));
            w.write_packet(opus_head(pre_skip, audio.sample_rate), serial, PacketWriteEndInfo::EndPage, 0)?;
            w.write_packet(opus_tags(), serial, PacketWriteEndInfo::EndPage, 0)?;

            // Pad with the encoder lookahead so the tail is fully decoded.
            let total = samples.len();
            let padded_len = (total + lookahead as usize).div_ceil(frame).max(1) * frame;
            let end_granule = u64::from(pre_skip) + total as u64 * scale;
            let mut buf = vec![0.0f32; frame];
            let mut out = vec![0u8; 4000];
            let mut granule = 0u64;
            let frames = padded_len / frame;
            for i in 0..frames {
                let start = i * frame;
                buf.fill(0.0);
                if start < total {
                    let end = (start + frame).min(total);
                    buf[..end - start].copy_from_slice(&samples[start..end]);
                }
                let n = enc.encode_float(&buf, &mut out).map_err(err)?;
                granule += frame as u64 * scale;
                let last = i + 1 == frames;
                let (info, gp) = if last {
                    (PacketWriteEndInfo::EndStream, end_granule)
                } else if (i + 1) % 50 == 0 {
                    // ~1 s pages keep seeking granular.
                    (PacketWriteEndInfo::EndPage, granule)
                } else {
                    (PacketWriteEndInfo::NormalPacket, granule)
                };
                w.write_packet(out[..n].to_vec(), serial, info, gp)?;
            }
            let mut inner = w.into_inner();
            inner.flush()?;
            inner.get_ref().sync_all()?;
            Ok(())
        }

        fn decode(&self, input: &Path) -> Result<AudioBuf> {
            let mut r = PacketReader::new(BufReader::new(File::open(input)?));
            let head = r.read_packet().map_err(err)?.ok_or_else(|| err("empty ogg stream"))?;
            let d = &head.data;
            if d.len() < 19 || &d[..8] != b"OpusHead" {
                return Err(MediaError::InvalidData("not an Ogg Opus file".into()));
            }
            if d[9] != 1 {
                return Err(MediaError::Unsupported(format!("{} channels", d[9])));
            }
            let pre_skip = u64::from(u16::from_le_bytes([d[10], d[11]]));
            let input_rate = u32::from_le_bytes([d[12], d[13], d[14], d[15]]);
            let rate = if OPUS_RATES.contains(&input_rate) { input_rate } else { 48_000 };
            let scale = GRANULE_RATE / u64::from(rate);
            let _tags = r.read_packet().map_err(err)?.ok_or_else(|| err("missing OpusTags"))?;

            let mut dec = opus::Decoder::new(rate, opus::Channels::Mono).map_err(err)?;
            let mut pcm = Vec::new();
            let mut buf = vec![0.0f32; (rate as usize) * 120 / 1000];
            let mut last_granule = None;
            while let Some(p) = r.read_packet().map_err(err)? {
                let n = dec.decode_float(&p.data, &mut buf, false).map_err(err)?;
                pcm.extend_from_slice(&buf[..n]);
                if p.last_in_stream() {
                    last_granule = Some(p.absgp_page());
                    break;
                }
                last_granule = Some(p.absgp_page());
            }
            let skip = (pre_skip / scale) as usize;
            let mut samples: Vec<f32> = pcm.into_iter().skip(skip).collect();
            if let Some(gp) = last_granule {
                let len = (gp.saturating_sub(pre_skip) / scale) as usize;
                samples.truncate(len);
            }
            if rate != input_rate && input_rate != 0 {
                samples = resample(&samples, rate, input_rate, Quality::High)?;
                return Ok(AudioBuf::new(input_rate, samples));
            }
            Ok(AudioBuf::new(rate, samples))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::codec::transcode_verified;
        use crate::level::rms;
        use crate::signal;
        use crate::wav::{SampleFormat, write_wav};

        #[test]
        fn roundtrip_16k_and_48k() {
            let dir = tempfile::tempdir().unwrap();
            for sr in [16_000, 48_000, 44_100] {
                let a = signal::speech_like(0.4, sr, 1500);
                let p = dir.path().join(format!("{sr}.opus"));
                OggOpusCodec.encode(&a, &p, &EncodeOptions::DICTATION).unwrap();
                let back = OggOpusCodec.decode(&p).unwrap();
                assert_eq!(back.sample_rate, sr);
                assert_eq!(back.len(), a.len(), "{sr}");
                let mid = sr as usize / 2..sr as usize;
                let (x, y) = (rms(&a.samples[mid.clone()]), rms(&back.samples[mid]));
                assert!((x - y).abs() / x < 0.2, "{sr}: {x} vs {y}");
                // ~24 kbit/s for 1.5 s ≈ 4.5 kB (+ headers).
                assert!(std::fs::metadata(&p).unwrap().len() < 8000);
            }
        }

        #[test]
        fn opus_preserves_timing() {
            // Click at 500 ms must decode near 500 ms (pre-skip handled).
            let mut a = signal::silence(16_000, 1000);
            for i in 0..160 {
                a.samples[8000 + i] = 0.8 * (i as f32 * 0.5).sin();
            }
            let dir = tempfile::tempdir().unwrap();
            let p = dir.path().join("c.opus");
            OggOpusCodec.encode(&a, &p, &EncodeOptions::MEETING).unwrap();
            let back = OggOpusCodec.decode(&p).unwrap();
            let onset = back.samples.iter().position(|s| s.abs() > 0.2).unwrap();
            assert!(onset.abs_diff(8000) < 160, "{onset}");
        }

        #[test]
        fn transcode_wav_to_opus_deletes_after_verification() {
            let dir = tempfile::tempdir().unwrap();
            let wav = dir.path().join("a.wav");
            let out = dir.path().join("a.opus");
            write_wav(&wav, &signal::speech_like(0.3, 16_000, 3000), SampleFormat::Float32).unwrap();
            let r = transcode_verified(&wav, &out, &OggOpusCodec, &EncodeOptions::MEETING, true).unwrap();
            assert!(r.source_deleted && !wav.exists() && out.exists());
            assert!(r.output_bytes * 10 < r.source_bytes, "{r:?}");
            assert_eq!(r.source_ms, r.output_ms);
            assert_eq!(crate::codec::codec_by_id("opus").unwrap().extension(), "opus");
        }

        #[test]
        fn rejects_non_opus() {
            let dir = tempfile::tempdir().unwrap();
            let p = dir.path().join("x.opus");
            std::fs::write(&p, b"not ogg at all").unwrap();
            assert!(OggOpusCodec.decode(&p).is_err());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal;

    #[test]
    fn wav_codec_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.wav");
        let a = signal::sine(440.0, 0.5, 16_000, 300);
        WavCodec.encode(&a, &p, &EncodeOptions::default()).unwrap();
        assert_eq!(WavCodec.duration_ms(&p).unwrap(), 300);
        assert_eq!(WavCodec.decode(&p).unwrap().len(), a.len());
        assert!(codec_by_id("wav").is_some());
        assert!(codec_by_id("mp3").is_none());
    }

    #[test]
    fn transcode_keeps_source_unless_asked() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.wav");
        let out = dir.path().join("out.wav");
        wav::write_wav(&src, &signal::sine(300.0, 0.5, 16_000, 500), SampleFormat::Float32).unwrap();
        let r = transcode_verified(&src, &out, &WavCodec, &EncodeOptions::DICTATION, false).unwrap();
        assert!(src.exists() && out.exists() && !r.source_deleted);
        assert_eq!((r.source_ms, r.output_ms), (500, 500));
        assert!(r.output_bytes < r.source_bytes); // f32 → i16
        assert!(!dir.path().join("out.wav.part").exists());
    }

    /// A codec whose output is too short must fail verification and leave the source.
    #[test]
    fn transcode_failed_verification_keeps_source() {
        struct Truncating;
        impl AudioCodec for Truncating {
            fn id(&self) -> &'static str {
                "trunc"
            }
            fn extension(&self) -> &'static str {
                "wav"
            }
            fn encode(&self, a: &AudioBuf, o: &Path, opts: &EncodeOptions) -> Result<()> {
                let half = AudioBuf::new(a.sample_rate, a.samples[..a.len() / 2].to_vec());
                wav::write_wav(o, &half, opts.wav_format)
            }
            fn decode(&self, i: &Path) -> Result<AudioBuf> {
                wav::read_wav(i)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.wav");
        let out = dir.path().join("out.wav");
        wav::write_wav(&src, &signal::sine(300.0, 0.5, 16_000, 1000), SampleFormat::Float32).unwrap();
        let e = transcode_verified(&src, &out, &Truncating, &EncodeOptions::default(), true).unwrap_err();
        assert!(matches!(e, MediaError::Verification(_)));
        assert!(src.exists() && !out.exists());
        assert!(!dir.path().join("out.wav.part").exists());
    }
}
