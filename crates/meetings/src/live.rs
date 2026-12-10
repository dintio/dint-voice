//! Live (draft) transcription while a meeting records.
//!
//! A background thread taps the WAV files the capture session writes
//! incrementally: every [`LiveConfig::interval_ms`] it reads the samples
//! appended since the last round (computed from the file length, so a stale
//! header does not matter), resamples them to 16 kHz, runs the VAD and sends
//! *complete* speech chunks to the speech engine. Speech still running at the
//! end of the window is carried over to the next round.
//!
//! Results go to a [`LiveSink`] (the desktop app stores them as non-final
//! segments and emits them to the UI); the accurate post-stop pass replaces
//! them.
//!
//! The worker never touches the recording session itself and never blocks
//! it: it runs on its own thread, processes at most
//! [`LiveConfig::max_window_ms`] of audio per track and round, and skips
//! ahead when it falls more than [`LiveConfig::max_lag_ms`] behind (the final
//! pass covers the skipped audio).

use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dint_capture::{WAV_HEADER_LEN, WavFormat};
use dint_core::{Id, Meeting, Segment, SegmentState, Track};
use dint_media::EnergyVad;
use dint_media::resample::{Quality, resample};
use dint_media::vad::{SegmenterConfig, speech_segments};
use dint_plugin::{AudioChunk, SpeechEngine, TranscribeOptions};
use serde::Serialize;

use crate::transcribe::{self, SAMPLE_RATE};

/// Where the live worker delivers new draft segments (state `Committed`).
pub trait LiveSink: Send + 'static {
    fn publish(&self, meeting: Id<Meeting>, segments: Vec<Segment>);
}

impl<F: Fn(Id<Meeting>, Vec<Segment>) + Send + 'static> LiveSink for F {
    fn publish(&self, meeting: Id<Meeting>, segments: Vec<Segment>) {
        self(meeting, segments)
    }
}

/// Scheduling knobs of the live worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveConfig {
    /// Minimum new audio before a round runs.
    pub interval_ms: u64,
    /// Maximum audio processed per track and round.
    pub max_window_ms: u64,
    /// When more audio than this is pending, skip ahead.
    pub max_lag_ms: u64,
}

impl Default for LiveConfig {
    fn default() -> Self {
        Self { interval_ms: 10_000, max_window_ms: 30_000, max_lag_ms: 60_000 }
    }
}

/// What to do with one track in one round (all values in ms of track time).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Not enough new audio yet.
    Wait,
    /// Process `window`. `skipped` is audio jumped over because the worker
    /// fell behind (left to the final pass).
    Process { window: Range<u64>, skipped: u64 },
}

/// Decide the next window for a track (pure; backpressure lives here).
pub fn plan_round(processed_ms: u64, available_ms: u64, cfg: &LiveConfig) -> Plan {
    let pending = available_ms.saturating_sub(processed_ms);
    if pending < cfg.interval_ms.max(1) {
        return Plan::Wait;
    }
    let (from, skipped) = if pending > cfg.max_lag_ms {
        // Behind: keep only the most recent interval live.
        let from = available_ms - cfg.interval_ms;
        (from, from - processed_ms)
    } else {
        (processed_ms, 0)
    };
    let to = (from + cfg.max_window_ms).min(available_ms);
    Plan::Process { window: from..to, skipped }
}

/// Split VAD speech ranges of a window (ms relative to the window start)
/// into complete ranges to transcribe now and the amount of the window that
/// is consumed. Speech touching the window end is still running and is
/// carried over, unless `force` (window at its maximum) or nothing could be
/// consumed otherwise in a full window.
pub fn complete_speech(
    speech: &[Range<u64>],
    window_ms: u64,
    tail_ms: u64,
    force: bool,
) -> (Vec<Range<u64>>, u64) {
    let mut done: Vec<Range<u64>> = speech
        .iter()
        .map(|r| r.start.min(window_ms)..r.end.min(window_ms))
        .filter(|r| !r.is_empty())
        .collect();
    if force {
        return (done, window_ms);
    }
    match done.last() {
        Some(last) if last.end + tail_ms >= window_ms => {
            let consumed = last.start;
            done.pop();
            (done, consumed)
        }
        _ => (done, window_ms),
    }
}

/// Complete samples in an incrementally written mono WAV of `file_len`
/// bytes: everything after the 44-byte header, whole samples only. The
/// header's own length fields are ignored (they lag behind while recording).
pub fn available_samples(file_len: u64, format: WavFormat) -> u64 {
    file_len.saturating_sub(WAV_HEADER_LEN) / u64::from(format.bytes_per_sample())
}

/// Byte offset of sample `index` in such a file.
pub fn sample_offset(index: u64, format: WavFormat) -> u64 {
    WAV_HEADER_LEN + index * u64::from(format.bytes_per_sample())
}

/// Samples ↔ milliseconds at `rate`.
pub fn samples_to_ms(samples: u64, rate: u32) -> u64 {
    samples * 1000 / u64::from(rate.max(1))
}

/// Milliseconds → samples at `rate`.
pub fn ms_to_samples(ms: u64, rate: u32) -> u64 {
    ms * u64::from(rate) / 1000
}

/// Decode little-endian PCM bytes to f32 (`I16` or `F32`).
pub fn decode_pcm(bytes: &[u8], format: WavFormat) -> Vec<f32> {
    match format {
        WavFormat::I16 => {
            bytes.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32_768.0).collect()
        }
        WavFormat::F32 => bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect(),
    }
}

/// Read samples `range` from a WAV file that may still be written.
pub fn read_samples(path: &Path, range: Range<u64>, format: WavFormat) -> std::io::Result<Vec<f32>> {
    let mut f = File::open(path)?;
    let avail = available_samples(f.metadata()?.len(), format);
    let end = range.end.min(avail);
    if range.start >= end {
        return Ok(Vec::new());
    }
    f.seek(SeekFrom::Start(sample_offset(range.start, format)))?;
    let mut buf = vec![0u8; ((end - range.start) * u64::from(format.bytes_per_sample())) as usize];
    f.read_exact(&mut buf)?;
    Ok(decode_pcm(&buf, format))
}

/// One audio track being tapped.
#[derive(Debug, Clone)]
pub struct LiveTrack {
    pub track: Track,
    /// Final path; while recording the session writes `<path>.part`.
    pub path: PathBuf,
    pub sample_rate: u32,
    pub format: WavFormat,
}

impl LiveTrack {
    /// The file currently holding the audio (`.part` while recording).
    fn current_file(&self) -> PathBuf {
        let part = dint_capture::part_path(&self.path);
        if part.exists() { part } else { self.path.clone() }
    }

    fn available_ms(&self) -> u64 {
        let len = std::fs::metadata(self.current_file()).map(|m| m.len()).unwrap_or(0);
        samples_to_ms(available_samples(len, self.format), self.sample_rate)
    }
}

/// Draft segment as sent to the UI.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(rename = "LiveSegment"))]
pub struct LiveSegmentDto {
    pub id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub track: &'static str,
    pub speaker: Option<String>,
    pub text: String,
    #[serde(rename = "final")]
    pub is_final: bool,
}

/// Payload of the desktop's `meeting-transcript` event.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct LiveTranscriptEvent {
    pub meeting_id: String,
    pub segments: Vec<LiveSegmentDto>,
}

/// Engine used for live drafts.
pub struct LiveEngine {
    pub engine: Arc<dyn SpeechEngine>,
    pub model: String,
    pub opts: TranscribeOptions,
}

/// Running live worker; stop and join it before the final pass.
pub struct LiveWorker {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl LiveWorker {
    /// Start tapping `tracks` of `meeting`.
    pub fn spawn(
        sink: impl LiveSink,
        meeting: Id<Meeting>,
        tracks: Vec<LiveTrack>,
        engine: LiveEngine,
        cfg: LiveConfig,
    ) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::Builder::new()
            .name("dint-meeting-live".into())
            .spawn(move || run(&sink, meeting, &tracks, &engine, cfg, &flag))?;
        Ok(Self { stop, thread: Some(thread) })
    }

    /// Ask the worker to stop (returns immediately).
    pub fn signal_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Stop and wait for the worker (finishes at most the current chunk).
    pub fn stop_and_join(mut self) {
        self.signal_stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for LiveWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn run(
    sink: &dyn LiveSink,
    meeting: Id<Meeting>,
    tracks: &[LiveTrack],
    engine: &LiveEngine,
    cfg: LiveConfig,
    stop: &AtomicBool,
) {
    let mut processed = vec![0u64; tracks.len()];
    let mut next_round = Instant::now() + Duration::from_millis(cfg.interval_ms);
    while !stop.load(Ordering::SeqCst) {
        if Instant::now() < next_round {
            std::thread::sleep(Duration::from_millis(250));
            continue;
        }
        next_round = Instant::now() + Duration::from_millis(cfg.interval_ms);
        for (i, t) in tracks.iter().enumerate() {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            let Plan::Process { window, skipped } = plan_round(processed[i], t.available_ms(), &cfg) else {
                continue;
            };
            if skipped > 0 {
                tracing::info!(
                    track = t.track.as_str(),
                    skipped_ms = skipped,
                    "live transcript fell behind; skipping"
                );
            }
            let force = window.end - window.start >= cfg.max_window_ms;
            match round(t, window.clone(), force, engine, stop) {
                Ok((consumed, segs)) => {
                    processed[i] = window.start + consumed;
                    if !segs.is_empty() {
                        sink.publish(meeting, drafts(meeting, t.track, segs));
                    }
                }
                Err(e) => {
                    tracing::debug!(track = t.track.as_str(), "live transcript round failed: {e}");
                    processed[i] = window.end;
                }
            }
        }
    }
}

/// Draft text `(start_ms, end_ms, text)` in track time.
type Draft = (u64, u64, String);

/// One window of one track → (consumed ms, transcribed segments in track ms).
fn round(
    t: &LiveTrack,
    window: Range<u64>,
    force: bool,
    engine: &LiveEngine,
    stop: &AtomicBool,
) -> Result<(u64, Vec<Draft>), String> {
    let range = ms_to_samples(window.start, t.sample_rate)..ms_to_samples(window.end, t.sample_rate);
    let raw = read_samples(&t.current_file(), range, t.format).map_err(|e| e.to_string())?;
    let samples = resample(&raw, t.sample_rate, SAMPLE_RATE, Quality::Fast).map_err(|e| e.to_string())?;
    let window_ms = samples_to_ms(samples.len() as u64, SAMPLE_RATE);
    let cfg = SegmenterConfig { min_speech_ms: 150, min_silence_ms: 500, pad_ms: 200 };
    let speech = speech_segments(EnergyVad::new(SAMPLE_RATE), &samples, cfg);
    let (complete, consumed) = complete_speech(&speech, window_ms, 300, force);
    let chunks = transcribe::plan_chunks(&complete, window_ms, transcribe::TARGET_MS, transcribe::MAX_MS);
    let mut out = Vec::new();
    for c in chunks {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let a = ms_to_samples(c.start, SAMPLE_RATE) as usize;
        let b = (ms_to_samples(c.end, SAMPLE_RATE) as usize).min(samples.len());
        if a >= b {
            continue;
        }
        let chunk = AudioChunk { sample_rate: SAMPLE_RATE, samples: samples[a..b].to_vec() };
        for s in engine.engine.transcribe(&engine.model, &chunk, &engine.opts).map_err(|e| e.to_string())? {
            let text = s.text.trim().to_owned();
            if text.is_empty() {
                continue;
            }
            let start = window.start + c.start + s.start_ms;
            let end = (window.start + c.start + s.end_ms.max(s.start_ms)).max(start);
            out.push((start, end, text));
        }
    }
    // Resampling can shift the length by a sample; a fully consumed window
    // must advance to its exact end.
    let consumed = if consumed >= window_ms { window.end - window.start } else { consumed };
    Ok((consumed, out))
}

/// Drafts of one track as `Committed` segments.
fn drafts(meeting: Id<Meeting>, track: Track, segs: Vec<Draft>) -> Vec<Segment> {
    segs.into_iter()
        .map(|(start_ms, end_ms, text)| Segment {
            id: Id::new(),
            meeting,
            track,
            speaker: None,
            start_ms,
            end_ms,
            text,
            state: SegmentState::Committed,
        })
        .collect()
}

/// Build the [`LiveTranscriptEvent`] payload.
pub fn event_payload(meeting: Id<Meeting>, segments: &[Segment]) -> LiveTranscriptEvent {
    LiveTranscriptEvent {
        meeting_id: meeting.to_string(),
        segments: segments
            .iter()
            .map(|s| LiveSegmentDto {
                id: s.id.to_string(),
                start_ms: s.start_ms,
                end_ms: s.end_ms,
                track: s.track.as_str(),
                speaker: crate::transcript::track_label(s.track),
                text: s.text.clone(),
                is_final: s.state == SegmentState::Final,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    #[test]
    fn samples_from_file_length() {
        assert_eq!(available_samples(0, WavFormat::I16), 0);
        assert_eq!(available_samples(20, WavFormat::I16), 0, "partial header");
        assert_eq!(available_samples(44, WavFormat::I16), 0);
        assert_eq!(available_samples(45, WavFormat::I16), 0, "half a sample");
        assert_eq!(available_samples(44 + 96_000, WavFormat::I16), 48_000);
        assert_eq!(available_samples(44 + 7, WavFormat::F32), 1);
        assert_eq!(sample_offset(0, WavFormat::I16), 44);
        assert_eq!(sample_offset(10, WavFormat::F32), 84);
        assert_eq!(samples_to_ms(48_000, 48_000), 1000);
        assert_eq!(ms_to_samples(1500, 16_000), 24_000);
    }

    #[test]
    fn reads_growing_file_ignoring_stale_header() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.wav.part");
        let mut f = File::create(&p).unwrap();
        f.write_all(&[0u8; 44]).unwrap(); // header with data length 0
        for v in [0i16, 16_384, -16_384, 32_767] {
            f.write_all(&v.to_le_bytes()).unwrap();
        }
        f.write_all(&[1u8]).unwrap(); // torn sample
        f.flush().unwrap();
        let all = read_samples(&p, 0..100, WavFormat::I16).unwrap();
        assert_eq!(all.len(), 4);
        assert_eq!(all[1], 0.5);
        assert_eq!(all[2], -0.5);
        assert_eq!(read_samples(&p, 2..3, WavFormat::I16).unwrap(), vec![-0.5]);
        assert!(read_samples(&p, 4..10, WavFormat::I16).unwrap().is_empty());
    }

    #[test]
    fn decodes_float() {
        let mut b = Vec::new();
        b.extend(0.25f32.to_le_bytes());
        b.extend((-1.0f32).to_le_bytes());
        assert_eq!(decode_pcm(&b, WavFormat::F32), vec![0.25, -1.0]);
    }

    #[test]
    fn schedule_waits_then_processes() {
        let cfg = LiveConfig::default();
        assert_eq!(plan_round(0, 9_999, &cfg), Plan::Wait);
        assert_eq!(plan_round(0, 10_000, &cfg), Plan::Process { window: 0..10_000, skipped: 0 });
        assert_eq!(plan_round(8_000, 45_000, &cfg), Plan::Process { window: 8_000..38_000, skipped: 0 });
        assert_eq!(plan_round(50_000, 55_000, &cfg), Plan::Wait);
    }

    #[test]
    fn schedule_skips_when_far_behind() {
        let cfg = LiveConfig::default();
        assert_eq!(plan_round(0, 60_000, &cfg), Plan::Process { window: 0..30_000, skipped: 0 });
        assert_eq!(plan_round(0, 90_000, &cfg), Plan::Process { window: 80_000..90_000, skipped: 80_000 });
        assert_eq!(
            plan_round(5_000, 200_000, &cfg),
            Plan::Process { window: 190_000..200_000, skipped: 185_000 }
        );
    }

    #[test]
    #[allow(clippy::single_range_in_vec_init)]
    fn running_speech_is_carried_over() {
        let speech = [1_000..3_000, 6_000..10_000];
        assert_eq!(complete_speech(&speech, 10_000, 300, false), (vec![1_000..3_000], 6_000));
        assert_eq!(complete_speech(&speech, 10_000, 300, true), (speech.to_vec(), 10_000));
        assert_eq!(complete_speech(&[1_000..3_000], 10_000, 300, false), (vec![1_000..3_000], 10_000));
        assert_eq!(complete_speech(&[], 10_000, 300, false), (vec![], 10_000));
        assert_eq!(
            complete_speech(&[0..10_000], 10_000, 300, false),
            (vec![], 0),
            "wait for a longer window"
        );
        assert_eq!(complete_speech(&[2_000..9_800], 10_000, 300, false), (vec![], 2_000));
    }

    #[test]
    fn payload_serialization() {
        let meeting: Id<Meeting> = Id::new();
        let seg = Segment {
            id: Id::new(),
            meeting,
            track: Track::System,
            speaker: None,
            start_ms: 1_000,
            end_ms: 2_500,
            text: "Hello".into(),
            state: SegmentState::Committed,
        };
        let v = serde_json::to_value(event_payload(meeting, &[seg])).unwrap();
        assert_eq!(v["meetingId"], meeting.to_string());
        let s = &v["segments"][0];
        assert_eq!(s["startMs"], 1_000);
        assert_eq!(s["endMs"], 2_500);
        assert_eq!(s["speaker"], "Others");
        assert_eq!(s["track"], "system");
        assert_eq!(s["final"], false);
        assert_eq!(s["text"], "Hello");
    }
}
