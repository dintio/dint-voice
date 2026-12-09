//! Non-destructive edit list: trim, cut ranges and gain on top of an
//! original recording that is never modified.
//!
//! Playback, waveform, transcript and export all follow the list. Timestamps
//! map both ways: [`EditList::to_edited`] (original → edited, `None` inside a
//! cut) and [`EditList::to_original`] (edited → original).

use std::ops::Range;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{MediaError, Result};
use crate::level::from_dbfs;
use crate::wav::{self, AudioBuf, SampleFormat, ms_to_samples};

/// Half-open millisecond range `[start_ms, end_ms)` in original time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeRange {
    pub start_ms: u64,
    pub end_ms: u64,
}

impl TimeRange {
    pub fn new(start_ms: u64, end_ms: u64) -> Self {
        Self { start_ms, end_ms }
    }
    pub fn len_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }
    pub fn is_empty(&self) -> bool {
        self.end_ms <= self.start_ms
    }
}

/// Gain applied to part of the original.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RangeGain {
    pub range: TimeRange,
    pub gain_db: f32,
}

/// The edit list. Serializable for the `audio_edits` table.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EditList {
    /// Keep only this range of the original (`None` = everything).
    #[serde(default)]
    pub trim: Option<TimeRange>,
    /// Removed ranges (may overlap; normalized on use).
    #[serde(default)]
    pub cuts: Vec<TimeRange>,
    /// Gain over the whole output.
    #[serde(default)]
    pub gain_db: f32,
    /// Extra gain on ranges of the original.
    #[serde(default)]
    pub range_gains: Vec<RangeGain>,
    /// Fade length at every join and at the edges of trims, against clicks.
    #[serde(default = "default_fade")]
    pub fade_ms: u64,
}

fn default_fade() -> u64 {
    5
}

/// One kept span: where it sits in the original and in the edited timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub original: TimeRange,
    pub edited_start_ms: u64,
}

impl EditList {
    pub fn new() -> Self {
        Self { fade_ms: default_fade(), ..Default::default() }
    }

    pub fn is_identity(&self) -> bool {
        self.trim.is_none()
            && self.cuts.iter().all(TimeRange::is_empty)
            && self.gain_db == 0.0
            && self.range_gains.is_empty()
    }

    pub fn trim(mut self, start_ms: u64, end_ms: u64) -> Self {
        self.trim = Some(TimeRange::new(start_ms, end_ms));
        self
    }

    pub fn cut(mut self, start_ms: u64, end_ms: u64) -> Self {
        self.cuts.push(TimeRange::new(start_ms, end_ms));
        self
    }

    pub fn gain(mut self, db: f32) -> Self {
        self.gain_db = db;
        self
    }

    pub fn range_gain(mut self, start_ms: u64, end_ms: u64, db: f32) -> Self {
        self.range_gains.push(RangeGain { range: TimeRange::new(start_ms, end_ms), gain_db: db });
        self
    }

    /// Kept spans of an original of `duration_ms`, sorted, non-overlapping.
    pub fn spans(&self, duration_ms: u64) -> Vec<Span> {
        let base = self.trim.unwrap_or(TimeRange::new(0, duration_ms));
        let base = TimeRange::new(base.start_ms.min(duration_ms), base.end_ms.min(duration_ms));
        let mut cuts: Vec<TimeRange> = self.cuts.iter().copied().filter(|c| !c.is_empty()).collect();
        cuts.sort_by_key(|c| c.start_ms);
        let mut spans = Vec::new();
        let mut cursor = base.start_ms;
        let mut edited = 0;
        let mut push = |s: u64, e: u64, edited: &mut u64| {
            if e > s {
                spans.push(Span { original: TimeRange::new(s, e), edited_start_ms: *edited });
                *edited += e - s;
            }
        };
        for c in cuts {
            if c.end_ms <= cursor {
                continue;
            }
            if c.start_ms >= base.end_ms {
                break;
            }
            push(cursor, c.start_ms.max(cursor), &mut edited);
            cursor = cursor.max(c.end_ms);
        }
        push(cursor, base.end_ms, &mut edited);
        spans
    }

    pub fn edited_duration_ms(&self, duration_ms: u64) -> u64 {
        self.spans(duration_ms).iter().map(|s| s.original.len_ms()).sum()
    }

    /// Original → edited time. `None` when `original_ms` was cut or trimmed.
    pub fn to_edited(&self, duration_ms: u64, original_ms: u64) -> Option<u64> {
        self.spans(duration_ms)
            .iter()
            .find(|s| original_ms >= s.original.start_ms && original_ms < s.original.end_ms)
            .map(|s| s.edited_start_ms + (original_ms - s.original.start_ms))
            .or_else(|| {
                // The very end of the last span maps to the end of the edit.
                let spans = self.spans(duration_ms);
                let last = spans.last()?;
                (original_ms == last.original.end_ms).then(|| last.edited_start_ms + last.original.len_ms())
            })
    }

    /// Edited → original time (clamped to the edit's end).
    pub fn to_original(&self, duration_ms: u64, edited_ms: u64) -> u64 {
        let spans = self.spans(duration_ms);
        for s in &spans {
            if edited_ms < s.edited_start_ms + s.original.len_ms() {
                return s.original.start_ms + edited_ms.saturating_sub(s.edited_start_ms);
            }
        }
        spans.last().map_or(0, |s| s.original.end_ms)
    }

    /// Map an original-time range (e.g. a transcript segment) into edited
    /// time. Parts inside cuts are dropped; a range that spans a cut
    /// collapses across it. `None` if nothing of it remains.
    pub fn map_range(&self, duration_ms: u64, start_ms: u64, end_ms: u64) -> Option<Range<u64>> {
        let mut out: Option<Range<u64>> = None;
        for s in self.spans(duration_ms) {
            let a = start_ms.max(s.original.start_ms);
            let b = end_ms.min(s.original.end_ms);
            if b > a {
                let ea = s.edited_start_ms + (a - s.original.start_ms);
                let eb = s.edited_start_ms + (b - s.original.start_ms);
                out = Some(match out {
                    None => ea..eb,
                    Some(r) => r.start..eb,
                });
            }
        }
        out
    }

    fn gain_at(&self, original_ms: u64) -> f32 {
        let db: f32 = self.gain_db
            + self
                .range_gains
                .iter()
                .filter(|g| original_ms >= g.range.start_ms && original_ms < g.range.end_ms)
                .map(|g| g.gain_db)
                .sum::<f32>();
        from_dbfs(db)
    }

    /// Apply the list to audio in memory.
    pub fn apply(&self, audio: &AudioBuf) -> AudioBuf {
        let mut out = Vec::new();
        let mut r = Renderer::new(self, audio.sample_rate, audio.len() as u64);
        r.process(0, &audio.samples, &mut out);
        AudioBuf::new(audio.sample_rate, out)
    }

    /// Render `input` (WAV, any channel count, downmixed) through the list to
    /// a mono WAV at `output`. Streams; never loads the whole file. The input
    /// is never modified; `output` must be a different path.
    pub fn render(&self, input: &Path, output: &Path, format: SampleFormat) -> Result<u64> {
        if input == output {
            return Err(MediaError::InvalidData("render output must differ from input".into()));
        }
        let info = wav::wav_info(input)?;
        let mut writer = hound::WavWriter::create(output, format.spec(info.sample_rate, 1))?;
        let mut renderer = Renderer::new(self, info.sample_rate, info.frames);
        let mut pos = 0u64;
        let mut out = Vec::with_capacity(8192);
        let mut err = None;
        wav::for_each_chunk(input, 8192, |chunk| {
            if err.is_some() {
                return;
            }
            out.clear();
            renderer.process(pos, chunk, &mut out);
            pos += chunk.len() as u64;
            if let Err(e) = wav::write_samples(&mut writer, &out, format) {
                err = Some(e);
            }
        })?;
        if let Some(e) = err {
            return Err(e);
        }
        let frames = u64::from(writer.len());
        writer.finalize()?;
        Ok(wav::samples_to_ms(frames, info.sample_rate))
    }
}

/// Sample-accurate streaming application of an edit list.
struct Renderer<'a> {
    list: &'a EditList,
    sample_rate: u32,
    /// Kept spans in samples.
    spans: Vec<Range<u64>>,
    total_frames: u64,
    fade: u64,
}

impl<'a> Renderer<'a> {
    fn new(list: &'a EditList, sample_rate: u32, total_frames: u64) -> Self {
        let duration_ms = wav::samples_to_ms(total_frames, sample_rate)
            + u64::from(!total_frames.is_multiple_of(u64::from(sample_rate.max(1))));
        let spans = list
            .spans(duration_ms)
            .iter()
            .map(|s| {
                ms_to_samples(s.original.start_ms, sample_rate).min(total_frames)
                    ..ms_to_samples(s.original.end_ms, sample_rate).min(total_frames)
            })
            .filter(|r| r.end > r.start)
            .collect();
        Self { list, sample_rate, spans, total_frames, fade: ms_to_samples(list.fade_ms, sample_rate) }
    }

    fn process(&mut self, offset: u64, chunk: &[f32], out: &mut Vec<f32>) {
        let end = offset + chunk.len() as u64;
        for span in &self.spans {
            let a = span.start.max(offset);
            let b = span.end.min(end);
            if b <= a {
                continue;
            }
            // Fade at every edit edge, not at the natural start/end of the original.
            let fade_in = span.start > 0;
            let fade_out = span.end < self.total_frames;
            for p in a..b {
                let mut s = chunk[(p - offset) as usize];
                let ms = p * 1000 / u64::from(self.sample_rate.max(1));
                s *= self.list.gain_at(ms);
                if self.fade > 0 {
                    if fade_in && p - span.start < self.fade {
                        s *= (p - span.start) as f32 / self.fade as f32;
                    }
                    if fade_out && span.end - p <= self.fade {
                        s *= (span.end - p - 1) as f32 / self.fade as f32;
                    }
                }
                out.push(s.clamp(-1.0, 1.0));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::rms;
    use crate::signal;

    #[test]
    fn spans_trim_and_cuts() {
        let e = EditList::new().trim(1000, 9000).cut(2000, 3000).cut(2500, 4000).cut(8500, 12_000);
        let s = e.spans(10_000);
        let ranges: Vec<_> =
            s.iter().map(|s| (s.original.start_ms, s.original.end_ms, s.edited_start_ms)).collect();
        assert_eq!(ranges, vec![(1000, 2000, 0), (4000, 8500, 1000)]);
        assert_eq!(e.edited_duration_ms(10_000), 5500);
        assert_eq!(EditList::new().edited_duration_ms(10_000), 10_000);
        assert!(EditList::new().is_identity());
    }

    #[test]
    fn time_mapping_both_ways() {
        let e = EditList::new().cut(2000, 3000);
        assert_eq!(e.to_edited(5000, 1500), Some(1500));
        assert_eq!(e.to_edited(5000, 2500), None);
        assert_eq!(e.to_edited(5000, 3000), Some(2000));
        assert_eq!(e.to_edited(5000, 5000), Some(4000));
        assert_eq!(e.to_original(5000, 1999), 1999);
        assert_eq!(e.to_original(5000, 2000), 3000);
        assert_eq!(e.to_original(5000, 99_999), 5000);
        for t in [0, 100, 1999, 3000, 4999] {
            assert_eq!(e.to_original(5000, e.to_edited(5000, t).unwrap()), t);
        }
    }

    #[test]
    fn map_transcript_ranges() {
        let e = EditList::new().trim(500, 10_000).cut(2000, 3000);
        assert_eq!(e.map_range(10_000, 1000, 1500), Some(500..1000));
        assert_eq!(e.map_range(10_000, 1500, 3500), Some(1000..2000));
        assert_eq!(e.map_range(10_000, 2100, 2900), None);
        assert_eq!(e.map_range(10_000, 0, 400), None);
        assert_eq!(e.map_range(10_000, 0, 600), Some(0..100));
    }

    #[test]
    fn apply_in_memory_cut_and_gain() {
        let a = signal::concat(&[
            signal::sine(300.0, 0.5, 16_000, 1000),
            signal::silence(16_000, 1000),
            signal::sine(300.0, 0.5, 16_000, 1000),
        ]);
        let out = EditList::new().cut(1000, 2000).gain(-6.0206).apply(&a);
        assert_eq!(out.len(), 32_000);
        // Both halves have the tone at half amplitude; no silent gap.
        assert!((rms(&out.samples[2000..14_000]) - 0.25 / 2f32.sqrt()).abs() < 0.01);
        assert!((rms(&out.samples[18_000..30_000]) - 0.25 / 2f32.sqrt()).abs() < 0.01);
        // Fade at the join: samples right at the join are attenuated.
        assert!(out.samples[15_999].abs() < 0.01 && out.samples[16_000].abs() < 0.01);
    }

    #[test]
    fn range_gain_only_affects_range() {
        let a = signal::sine(300.0, 0.2, 16_000, 2000);
        let out = EditList::new().range_gain(1000, 2000, 6.0206).apply(&a);
        assert!((rms(&out.samples[1000..15_000]) - 0.2 / 2f32.sqrt()).abs() < 0.01);
        assert!((rms(&out.samples[17_000..31_000]) - 0.4 / 2f32.sqrt()).abs() < 0.01);
    }

    #[test]
    fn render_wav_streaming_matches_apply() {
        let dir = tempfile::tempdir().unwrap();
        let (i, o) = (dir.path().join("orig.wav"), dir.path().join("edit.wav"));
        let a = signal::speech_like(0.3, 16_000, 5000);
        wav::write_wav(&i, &a, SampleFormat::Float32).unwrap();
        let before = std::fs::read(&i).unwrap();
        let e = EditList::new().trim(250, 4750).cut(1000, 1500).cut(3000, 3100).gain(-3.0);
        let ms = e.render(&i, &o, SampleFormat::Float32).unwrap();
        assert_eq!(ms, e.edited_duration_ms(5000));
        let rendered = wav::read_wav(&o).unwrap();
        assert_eq!(rendered.samples, e.apply(&a).samples);
        // Original untouched.
        assert_eq!(std::fs::read(&i).unwrap(), before);
        assert!(e.render(&i, &i, SampleFormat::Int16).is_err());
    }

    #[test]
    fn serde_roundtrip_with_defaults() {
        let e = EditList::new().trim(1, 2).cut(3, 4).range_gain(5, 6, -1.5);
        let json = serde_json::to_string(&e).unwrap();
        assert_eq!(serde_json::from_str::<EditList>(&json).unwrap(), e);
        let minimal: EditList = serde_json::from_str("{}").unwrap();
        assert_eq!(minimal.fade_ms, 5);
        assert!(minimal.is_identity());
    }
}
