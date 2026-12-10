//! Accurate transcription of a finished recording: ~30 s chunks split on
//! silence (VAD), 16 kHz mono, one engine call per chunk.

use std::ffi::OsString;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use dint_media::resample::{Quality, resample};
use dint_media::vad::{SegmenterConfig, speech_segments};
use dint_media::{EnergyVad, wav};
use dint_plugin::{AudioChunk, SpeechEngine, TranscribeOptions, TranscribedSegment};

pub const SAMPLE_RATE: u32 = 16_000;
/// Target chunk length.
pub const TARGET_MS: u64 = 30_000;
/// Hard maximum (cut mid-speech beyond this).
pub const MAX_MS: u64 = 40_000;

/// Plan chunk boundaries (ms) over `[0, total_ms)` from speech ranges.
/// Chunks end in a silence gap close to `target_ms`, never exceed `max_ms`,
/// and skip long silent stretches entirely.
pub fn plan_chunks(speech: &[Range<u64>], total_ms: u64, target_ms: u64, max_ms: u64) -> Vec<Range<u64>> {
    let mut out: Vec<Range<u64>> = Vec::new();
    let mut cur: Option<Range<u64>> = None;
    for r in speech {
        let r = r.start.min(total_ms)..r.end.min(total_ms);
        if r.is_empty() {
            continue;
        }
        // Split over-long speech runs.
        let mut start = r.start;
        while start < r.end {
            let end = (start + max_ms).min(r.end);
            let piece = start..end;
            start = end;
            match cur.as_mut() {
                Some(c)
                    if piece.end - c.start <= target_ms
                        || (piece.end - c.start <= max_ms && c.end - c.start < target_ms / 2) =>
                {
                    c.end = piece.end;
                }
                Some(c) => {
                    out.push(c.clone());
                    cur = Some(piece);
                }
                None => cur = Some(piece),
            }
        }
    }
    if let Some(c) = cur {
        out.push(c);
    }
    out
}

/// Chunks for a whole buffer at [`SAMPLE_RATE`].
pub fn chunks_for(samples: &[f32]) -> Vec<Range<u64>> {
    let total_ms = samples.len() as u64 * 1000 / u64::from(SAMPLE_RATE);
    let cfg = SegmenterConfig { min_speech_ms: 150, min_silence_ms: 500, pad_ms: 200 };
    let speech = speech_segments(EnergyVad::new(SAMPLE_RATE), samples, cfg);
    plan_chunks(&speech, total_ms, TARGET_MS, MAX_MS)
}

/// Read a WAV file as 16 kHz mono.
pub fn load_16k(path: &Path) -> Result<Vec<f32>, String> {
    let buf = wav::read_wav(path).map_err(|e| format!("reading audio: {e}"))?;
    resample(&buf.samples, buf.sample_rate, SAMPLE_RATE, Quality::Fast)
        .map_err(|e| format!("resampling: {e}"))
}

/// Transcribe 16 kHz mono samples chunk by chunk. `progress(done, total)`.
pub fn transcribe_samples(
    engine: &Arc<dyn SpeechEngine>,
    model: &str,
    opts: &TranscribeOptions,
    samples: &[f32],
    mut progress: impl FnMut(usize, usize),
) -> Result<Vec<TranscribedSegment>, String> {
    let chunks = chunks_for(samples);
    let mut out = Vec::new();
    let mut failures = 0;
    for (i, c) in chunks.iter().enumerate() {
        progress(i, chunks.len());
        let a = (c.start * u64::from(SAMPLE_RATE) / 1000) as usize;
        let b = ((c.end * u64::from(SAMPLE_RATE) / 1000) as usize).min(samples.len());
        if a >= b {
            continue;
        }
        let chunk = AudioChunk { sample_rate: SAMPLE_RATE, samples: samples[a..b].to_vec() };
        match engine.transcribe(model, &chunk, opts) {
            Ok(segs) => {
                for s in segs {
                    let text = s.text.trim().to_owned();
                    if text.is_empty() {
                        continue;
                    }
                    out.push(TranscribedSegment {
                        start_ms: c.start + s.start_ms,
                        end_ms: (c.start + s.end_ms.max(s.start_ms)).min(c.end.max(c.start + s.end_ms)),
                        text,
                        speaker: s.speaker,
                    });
                }
            }
            Err(e) => {
                failures += 1;
                tracing::warn!(chunk = i, "transcription chunk failed: {e}");
                if failures == chunks.len() {
                    return Err(format!("transcription failed: {e}"));
                }
            }
        }
    }
    progress(chunks.len(), chunks.len());
    Ok(out)
}

/// Convert any media file to a 16 kHz mono WAV via ffmpeg (dint_exec).
pub fn ffmpeg_to_wav(input: &Path, out: &Path) -> Result<(), String> {
    let reg = dint_exec::ToolRegistry::new();
    let tool = dint_exec::approve_from_path("ffmpeg", "ffmpeg", None).map_err(|_| {
        "ffmpeg is not installed. Install it (e.g. `brew install ffmpeg`) to import this file type."
            .to_owned()
    })?;
    let id = tool.id.clone();
    reg.register(tool).map_err(|e| e.to_string())?;
    let args: Vec<OsString> = vec![
        "-hide_banner".into(),
        "-nostdin".into(),
        "-y".into(),
        "-i".into(),
        dint_exec::path_arg(input),
        "-vn".into(),
        "-ac".into(),
        "1".into(),
        "-ar".into(),
        SAMPLE_RATE.to_string().into(),
        "-c:a".into(),
        "pcm_s16le".into(),
        dint_exec::path_arg(out),
    ];
    run_ffmpeg(&reg, &id, &args, Duration::from_secs(1800))
}

pub fn run_ffmpeg(
    reg: &dint_exec::ToolRegistry,
    id: &dint_exec::ToolId,
    args: &[OsString],
    timeout: Duration,
) -> Result<(), String> {
    let child = reg
        .spawn(id, args, dint_exec::SpawnOptions::default().timeout(timeout))
        .map_err(|e| format!("starting ffmpeg: {e}"))?;
    let out = child.wait_with_output().map_err(|e| format!("ffmpeg: {e}"))?;
    if !out.status.success() {
        let tail = out.stderr_tail.last().cloned().unwrap_or_default();
        return Err(format!("ffmpeg failed: {tail}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input_has_no_chunks() {
        assert!(plan_chunks(&[], 60_000, TARGET_MS, MAX_MS).is_empty());
    }

    #[test]
    fn merges_short_utterances_up_to_target() {
        let speech: Vec<_> = (0..10).map(|i| i * 10_000..i * 10_000 + 8_000).collect();
        let chunks = plan_chunks(&speech, 100_000, TARGET_MS, MAX_MS);
        assert_eq!(chunks, vec![0..28_000, 30_000..58_000, 60_000..88_000, 90_000..98_000]);
        assert!(chunks.iter().all(|c| c.end - c.start <= MAX_MS));
    }

    #[test]
    fn splits_long_speech_at_max() {
        let speech: Vec<Range<u64>> = std::iter::once(0..95_000).collect();
        let chunks = plan_chunks(&speech, 95_000, TARGET_MS, MAX_MS);
        assert_eq!(chunks, vec![0..40_000, 40_000..80_000, 80_000..95_000]);
    }

    #[test]
    fn clamps_to_total_and_skips_silence() {
        let chunks =
            plan_chunks(&[1_000..3_000, 200_000..205_000, 299_000..400_000], 300_000, TARGET_MS, MAX_MS);
        assert_eq!(chunks, vec![1_000..3_000, 200_000..205_000, 299_000..300_000]);
    }

    #[test]
    fn real_vad_chunks_tone_bursts() {
        // 3 × (8 s tone + 4 s silence) at 16 kHz.
        let mut s = Vec::new();
        for _ in 0..3 {
            s.extend((0..8 * SAMPLE_RATE).map(|i| 0.3 * (i as f32 * 0.07).sin()));
            s.extend(std::iter::repeat_n(0.0, 4 * SAMPLE_RATE as usize));
        }
        let chunks = chunks_for(&s);
        assert!(!chunks.is_empty());
        assert!(chunks.iter().all(|c| c.end - c.start <= MAX_MS));
        assert!(chunks.last().unwrap().end <= 36_000);
    }
}
