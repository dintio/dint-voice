//! Speaker diarization ("who spoke when") with transcribe-cpp.
//!
//! A diarization model produces speaker turns (start, end, speaker number in
//! order of first appearance), no text. The host matches turns to transcript
//! segments by time ([`assign_speakers`]). Speaker numbers are only stable
//! within one recording; recognising people across meetings needs speaker
//! embeddings and is not done here.

use std::path::Path;

use dint_plugin::{PluginError, Result};
use transcribe_cpp as tc;

use crate::models::{self, CatalogModel};

const DEFAULT_DIARIZE_MODEL: &str = "nemotron-3-diarization-q8";

/// Downloadable diarization models, best default first.
pub fn diarize_catalog() -> Vec<CatalogModel> {
    vec![CatalogModel {
        id: DEFAULT_DIARIZE_MODEL,
        name: "Nemotron 3 Diarization (up to 8 speakers)",
        file: "Nemotron-3-Diarization-Q8_0.gguf",
        url: "https://huggingface.co/handy-computer/Nemotron-3-Diarization-gguf/resolve/main/Nemotron-3-Diarization-Q8_0.gguf",
        size_bytes: 108_664_384,
        sha256: Some("8bb6dbb3de10c94f2b413e83e0219f6a7c4a86e3a9be3074e2b46e17b9770028"),
        // Speaker turns are language independent.
        languages: &[],
        streaming: true,
    }]
}

/// The diarization model the app uses.
pub fn default_diarize_model_id() -> &'static str {
    DEFAULT_DIARIZE_MODEL
}

/// Looks up a diarization catalog entry by id.
pub fn find(id: &str) -> Option<CatalogModel> {
    diarize_catalog().into_iter().find(|m| m.id == id)
}

/// One speaker turn in milliseconds; `speaker` starts at 1 (order of first appearance).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpeakerTurn {
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker: u32,
}

fn failed(msg: impl Into<String>) -> PluginError {
    PluginError::Failed(msg.into())
}

/// Audio fed to the model per call. The stream API keeps memory bounded (a
/// whole-file `run` builds the features of the entire recording at once,
/// roughly 0.6 GB per hour); after `flush` the result equals a `run`.
const FEED_SAMPLES: usize = 30 * crate::SAMPLE_RATE as usize;

/// Diarize a whole recording of 16 kHz mono f32 audio with the installed
/// model `id`. Loads the model for this call only (about 100 MB, well under a
/// second); blocking, run it on a background thread. Setting `cancel` aborts
/// with an error. Turns are sorted by start.
pub fn diarize(
    models_dir: &Path,
    id: &str,
    samples: &[f32],
    cancel: Option<&tc::CancelToken>,
) -> Result<Vec<SpeakerTurn>> {
    let entry = find(id).ok_or_else(|| failed(format!("unknown diarization model '{id}'")))?;
    if !models::is_installed(models_dir, entry.id) {
        return Err(failed(format!("diarization model '{}' is not downloaded", entry.id)));
    }
    if samples.is_empty() {
        return Ok(Vec::new());
    }
    let path = models::model_path(models_dir, &entry);
    let model = tc::Model::load(&path)
        .map_err(|e| failed(format!("cannot load diarization model '{}': {e}", entry.id)))?;
    if !model.roles().contains(tc::Role::Diarize) {
        return Err(failed(format!("'{}' is not a diarization model", entry.id)));
    }
    let started = std::time::Instant::now();
    let mut session =
        model.diarize_session().map_err(|e| failed(format!("cannot start diarization: {e}")))?;
    if let Some(c) = cancel {
        session.set_cancel_token(c);
    }
    let err = |e: tc::Error| failed(format!("diarization with '{}' failed: {e}", entry.id));
    let raw = if model.diarize_info().is_ok_and(|i| i.supports_streaming) {
        let mut stream = session.stream(&tc::DiarizeOptions::default()).map_err(err)?;
        for chunk in samples.chunks(FEED_SAMPLES) {
            stream.feed(chunk).map_err(err)?;
        }
        stream.flush().map_err(err)?.segments
    } else {
        session.run(samples, &tc::DiarizeOptions::default()).map_err(err)?
    };
    let turns = to_turns(&raw);
    tracing::info!(
        model = entry.id,
        turns = turns.len(),
        speakers = speaker_count(&turns),
        ms = started.elapsed().as_millis() as u64,
        "diarization done"
    );
    Ok(turns)
}

/// Valid, time-sorted turns from raw model output (drops turns without timing).
fn to_turns(raw: &[tc::SpeakerSegment]) -> Vec<SpeakerTurn> {
    let mut turns: Vec<SpeakerTurn> = raw
        .iter()
        .filter(|s| s.speaker_id > 0 && s.t1_ms > s.t0_ms && s.t0_ms >= 0)
        .map(|s| SpeakerTurn {
            start_ms: s.t0_ms as u64,
            end_ms: s.t1_ms as u64,
            speaker: s.speaker_id as u32,
        })
        .collect();
    turns.sort_by_key(|t| (t.start_ms, t.end_ms, t.speaker));
    turns
}

/// Number of distinct speakers in `turns`.
pub fn speaker_count(turns: &[SpeakerTurn]) -> usize {
    let mut ids: Vec<u32> = turns.iter().map(|t| t.speaker).collect();
    ids.sort_unstable();
    ids.dedup();
    ids.len()
}

/// A span no turn overlaps takes the nearest turn's speaker when that turn is
/// at most this far away (speech just outside a detected turn).
const NEAREST_MAX_GAP_MS: u64 = 2_000;

/// For each `(start_ms, end_ms)` span, the speaker whose turns overlap it the
/// most; without overlap, the nearest turn within [`NEAREST_MAX_GAP_MS`];
/// else `None`. Speakers are renumbered 1.. in order of first appearance among
/// the assigned spans, so labels read naturally.
pub fn assign_speakers(spans: &[(u64, u64)], turns: &[SpeakerTurn]) -> Vec<Option<u32>> {
    let raw: Vec<Option<u32>> = spans
        .iter()
        .map(|&(start, end)| {
            let end = end.max(start + 1);
            let mut best: Option<(u64, u32)> = None;
            let mut overlap: Vec<(u32, u64)> = Vec::new();
            for t in turns.iter().filter(|t| t.start_ms < end && t.end_ms > start) {
                let o = t.end_ms.min(end) - t.start_ms.max(start);
                match overlap.iter_mut().find(|(s, _)| *s == t.speaker) {
                    Some((_, sum)) => *sum += o,
                    None => overlap.push((t.speaker, o)),
                }
            }
            for (speaker, o) in overlap {
                // Ties go to the lower (earlier appearing) speaker id.
                if best.is_none_or(|(bo, bs)| o > bo || (o == bo && speaker < bs)) {
                    best = Some((o, speaker));
                }
            }
            best.map(|(_, s)| s).or_else(|| {
                turns
                    .iter()
                    .map(|t| (if t.end_ms <= start { start - t.end_ms } else { t.start_ms - end }, t.speaker))
                    .filter(|(gap, _)| *gap <= NEAREST_MAX_GAP_MS)
                    .min()
                    .map(|(_, s)| s)
            })
        })
        .collect();
    let mut order: Vec<u32> = Vec::new();
    raw.into_iter()
        .map(|s| {
            s.map(|s| match order.iter().position(|&o| o == s) {
                Some(i) => i as u32 + 1,
                None => {
                    order.push(s);
                    order.len() as u32
                }
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(start_ms: u64, end_ms: u64, speaker: u32) -> SpeakerTurn {
        SpeakerTurn { start_ms, end_ms, speaker }
    }

    #[test]
    fn catalog_is_pinned_and_separate_from_speech_models() {
        let m = find(default_diarize_model_id()).expect("default in catalog");
        assert!(m.url.ends_with(m.file));
        assert_eq!(m.sha256.map(str::len), Some(64));
        assert!(crate::models::find(m.id).is_none(), "not offered as a speech model");
        assert!(crate::models::catalog().iter().all(|s| s.file != m.file));
    }

    #[test]
    fn is_installed_knows_diarization_models() {
        let dir = tempfile::tempdir().unwrap();
        let m = find(default_diarize_model_id()).unwrap();
        assert!(!models::is_installed(dir.path(), m.id));
        std::fs::File::create(models::model_path(dir.path(), &m)).unwrap().set_len(m.size_bytes).unwrap();
        assert!(models::is_installed(dir.path(), m.id));
    }

    #[test]
    fn errors_are_clear() {
        let dir = tempfile::tempdir().unwrap();
        let e = diarize(dir.path(), "nope", &[0.0; 10], None).unwrap_err().to_string();
        assert!(e.contains("unknown diarization model"), "{e}");
        let e = diarize(dir.path(), default_diarize_model_id(), &[0.0; 10], None).unwrap_err().to_string();
        assert!(e.contains("not downloaded"), "{e}");
    }

    #[test]
    fn raw_segments_become_sorted_turns() {
        let seg = |t0, t1, speaker_id| tc::SpeakerSegment { t0_ms: t0, t1_ms: t1, speaker_id, p: f32::NAN };
        // Grouped by speaker (as the model returns them), one without timing.
        let turns = to_turns(&[seg(0, 1000, 1), seg(3000, 4000, 1), seg(1000, 3000, 2), seg(0, 0, 2)]);
        assert_eq!(turns, vec![turn(0, 1000, 1), turn(1000, 3000, 2), turn(3000, 4000, 1)]);
        assert_eq!(speaker_count(&turns), 2);
    }

    #[test]
    fn spans_get_the_most_overlapping_speaker() {
        let turns = [turn(0, 4000, 1), turn(4000, 9000, 2), turn(9000, 12_000, 1)];
        let spans = [(500, 3500), (3000, 8000), (8500, 11_000), (20_000, 21_000)];
        assert_eq!(assign_speakers(&spans, &turns), vec![Some(1), Some(2), Some(1), None]);
    }

    #[test]
    fn spans_without_overlap_take_the_nearest_close_turn() {
        let turns = [turn(0, 1000, 1), turn(5000, 6000, 2)];
        // 1.5 s after speaker 1; 0.5 s before speaker 2; 2.5 s after speaker 2.
        let spans = [(2500, 2600), (4000, 4500), (8500, 8600)];
        assert_eq!(assign_speakers(&spans, &turns), vec![Some(1), Some(2), None]);
    }

    #[test]
    fn speakers_are_renumbered_by_first_appearance() {
        // The model's speaker 3 talks first in the transcript.
        let turns = [turn(0, 1000, 3), turn(1000, 2000, 1)];
        assert_eq!(
            assign_speakers(&[(0, 900), (1100, 1900), (0, 800)], &turns),
            vec![Some(1), Some(2), Some(1)]
        );
    }

    #[test]
    fn overlapping_turns_of_one_speaker_add_up() {
        // Over 0..3000 speaker 1 has 1000 + 400 ms, speaker 2 has 700 + 800 ms:
        // no single turn of speaker 2 beats speaker 1's longest, but the sum does.
        let turns = [turn(0, 1000, 1), turn(1000, 1700, 2), turn(1800, 2600, 2), turn(2600, 3000, 1)];
        assert_eq!(assign_speakers(&[(0, 500), (0, 3000)], &turns), vec![Some(1), Some(2)]);
    }

    #[test]
    fn zero_length_span_still_matches() {
        assert_eq!(assign_speakers(&[(500, 500)], &[turn(0, 1000, 2)]), vec![Some(1)]);
    }
}
