//! Transcript export formats (`md`, `txt`, `srt`, `vtt`, `json`).

use dint_media::SubtitleSegment;
use dint_media::subtitles::{to_srt, to_vtt};
use serde::Serialize;

/// Output formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Md,
    Txt,
    Srt,
    Vtt,
    Json,
}

impl Format {
    pub fn parse(s: &str) -> Result<Self, String> {
        Ok(match s.trim().to_ascii_lowercase().as_str() {
            "md" | "markdown" => Self::Md,
            "txt" | "text" => Self::Txt,
            "srt" => Self::Srt,
            "vtt" | "webvtt" => Self::Vtt,
            "json" => Self::Json,
            other => return Err(format!("unknown export format {other:?} (use md, txt, srt, vtt or json)")),
        })
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Md => "md",
            Self::Txt => "txt",
            Self::Srt => "srt",
            Self::Vtt => "vtt",
            Self::Json => "json",
        }
    }
}

/// One transcript line, independent of the store types.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportSegment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker: Option<String>,
    pub text: String,
}

/// Everything an export needs.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportDoc {
    pub id: String,
    pub kind: &'static str,
    pub title: String,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub status: Option<String>,
    pub source: Option<String>,
    pub summary: Option<String>,
    pub segments: Vec<ExportSegment>,
}

/// `hh:mm:ss` (hours only when needed: `mm:ss`).
pub fn stamp(ms: u64) -> String {
    let s = ms / 1000;
    let (h, m, s) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 { format!("{h:02}:{m:02}:{s:02}") } else { format!("{m:02}:{s:02}") }
}

pub fn render(doc: &ExportDoc, format: Format) -> Result<String, String> {
    Ok(match format {
        Format::Md => {
            let mut out = format!("# {}\n\n_{}_\n", md_escape(&doc.title), doc.started_at);
            if let Some(s) = doc.summary.as_deref().filter(|s| !s.trim().is_empty()) {
                out.push_str("\n## Summary\n\n");
                out.push_str(s.trim());
                out.push('\n');
            }
            if !doc.segments.is_empty() {
                out.push_str("\n## Transcript\n\n");
                for s in &doc.segments {
                    match &s.speaker {
                        Some(sp) => out.push_str(&format!(
                            "**[{}] {}:** {}\n\n",
                            stamp(s.start_ms),
                            sp,
                            s.text.trim()
                        )),
                        None => out.push_str(&format!("**[{}]** {}\n\n", stamp(s.start_ms), s.text.trim())),
                    }
                }
            }
            out
        }
        Format::Txt => {
            if doc.kind == "dictation" {
                return Ok(doc.segments.iter().map(|s| s.text.trim()).collect::<Vec<_>>().join("\n"));
            }
            let mut out = String::new();
            for s in &doc.segments {
                match &s.speaker {
                    Some(sp) => out.push_str(&format!("[{}] {}: {}\n", stamp(s.start_ms), sp, s.text.trim())),
                    None => out.push_str(&format!("[{}] {}\n", stamp(s.start_ms), s.text.trim())),
                }
            }
            out
        }
        Format::Srt => to_srt(&subtitle_segments(&doc.segments)),
        Format::Vtt => to_vtt(&subtitle_segments(&doc.segments)),
        Format::Json => serde_json::to_string_pretty(doc).map_err(|e| e.to_string())?,
    })
}

fn subtitle_segments(segs: &[ExportSegment]) -> Vec<SubtitleSegment> {
    segs.iter()
        .filter(|s| !s.text.trim().is_empty())
        .map(|s| {
            let sub = SubtitleSegment::new(s.start_ms, s.end_ms.max(s.start_ms + 1), s.text.trim());
            match &s.speaker {
                Some(sp) => sub.with_speaker(sp),
                None => sub,
            }
        })
        .collect()
}

fn md_escape(s: &str) -> String {
    s.replace('\n', " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> ExportDoc {
        ExportDoc {
            id: "m1".into(),
            kind: "meeting",
            title: "Weekly sync".into(),
            started_at: "2026-12-09T10:00:00Z".into(),
            ended_at: None,
            status: Some("ready".into()),
            source: Some("desktop".into()),
            summary: Some("We agreed on the plan.".into()),
            segments: vec![
                ExportSegment {
                    start_ms: 0,
                    end_ms: 2_500,
                    speaker: Some("Me".into()),
                    text: "Hello all.".into(),
                },
                ExportSegment { start_ms: 61_000, end_ms: 63_200, speaker: None, text: " Bye. ".into() },
            ],
        }
    }

    #[test]
    fn parses_formats() {
        assert_eq!(Format::parse("SRT").unwrap(), Format::Srt);
        assert_eq!(Format::parse("markdown").unwrap(), Format::Md);
        assert!(Format::parse("docx").is_err());
    }

    #[test]
    fn stamps() {
        assert_eq!(stamp(61_000), "01:01");
        assert_eq!(stamp(3_723_000), "01:02:03");
    }

    #[test]
    fn markdown_and_text() {
        let md = render(&doc(), Format::Md).unwrap();
        assert!(md.starts_with("# Weekly sync"));
        assert!(md.contains("## Summary\n\nWe agreed on the plan."));
        assert!(md.contains("**[00:00] Me:** Hello all."));
        assert!(md.contains("**[01:01]** Bye."));
        let txt = render(&doc(), Format::Txt).unwrap();
        assert_eq!(txt, "[00:00] Me: Hello all.\n[01:01] Bye.\n");
    }

    #[test]
    fn subtitles() {
        let srt = render(&doc(), Format::Srt).unwrap();
        assert!(srt.starts_with("1\n00:00:00,000 --> 00:00:02,500"), "{srt}");
        assert!(srt.contains("00:01:01,000 --> 00:01:03,200"));
        let vtt = render(&doc(), Format::Vtt).unwrap();
        assert!(vtt.starts_with("WEBVTT"));
        assert!(vtt.contains("00:01:01.000 --> 00:01:03.200"));
    }

    #[test]
    fn json_roundtrip() {
        let json = render(&doc(), Format::Json).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["title"], "Weekly sync");
        assert_eq!(v["segments"][1]["startMs"], 61_000);
        assert_eq!(v["segments"][0]["speaker"], "Me");
    }

    #[test]
    fn dictation_text_is_plain() {
        let mut d = doc();
        d.kind = "dictation";
        d.segments.truncate(1);
        assert_eq!(render(&d, Format::Txt).unwrap(), "Hello all.");
    }
}
