use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use dint_core::{SegmentState, Track};

use crate::{Exporter, MeetingExport, Permission, Plugin, PluginError, PluginManifest, Registrar, Result};

/// Writes each finished meeting as a Markdown file into a folder
/// (Obsidian vault, Nextcloud, iCloud Drive, ...).
pub struct MarkdownExport {
    manifest: PluginManifest,
    folder: PathBuf,
}

impl MarkdownExport {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self {
            manifest: PluginManifest::builtin(
                "io.dint.markdown-export",
                "Markdown export",
                &[Permission::ReadTranscripts, Permission::WriteFiles],
            ),
            folder: folder.into(),
        }
    }
}

impl Plugin for MarkdownExport {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }
    fn register(&self, r: &mut Registrar<'_>) -> Result<()> {
        r.exporter("folder", Arc::new(MarkdownExporter { folder: self.folder.clone() }))
    }
}

struct MarkdownExporter {
    folder: PathBuf,
}

impl Exporter for MarkdownExporter {
    fn name(&self) -> &str {
        "Markdown folder"
    }

    fn export(&self, m: &MeetingExport) -> Result<()> {
        std::fs::create_dir_all(&self.folder)?;
        let date = m.meeting.started_at.date();
        let title = if m.meeting.title.trim().is_empty() { "Meeting" } else { m.meeting.title.trim() };
        let file = self.folder.join(format!("{date} {}.md", sanitize(title)));
        let tmp = file.with_extension("md.tmp");
        std::fs::write(&tmp, render(m, title)).map_err(PluginError::from)?;
        std::fs::rename(&tmp, &file)?;
        Ok(())
    }
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '-' } else { c })
        .collect()
}

fn render(m: &MeetingExport, title: &str) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "---\ndint_meeting: {}\nstarted: {}\n---\n", m.meeting.id, m.meeting.started_at);
    let _ = writeln!(s, "# {title}\n");
    if let Some(summary) = &m.summary {
        let _ = writeln!(s, "## Summary\n\n{}\n", summary.trim());
    }
    if !m.meeting.notes.trim().is_empty() {
        let _ = writeln!(s, "## Notes\n\n{}\n", m.meeting.notes.trim());
    }
    let _ = writeln!(s, "## Transcript\n");
    for seg in m.segments.iter().filter(|s| s.state != SegmentState::Tentative) {
        let secs = seg.start_ms / 1000;
        let speaker = seg.speaker.and_then(|id| m.speakers.iter().find(|s| s.id == id));
        let who = match (speaker, seg.track) {
            (Some(s), _) => s.name(),
            (None, Track::Microphone) => "Me".into(),
            (None, Track::System) => "Others".into(),
            (None, Track::Mixed) => "Speaker".into(),
        };
        let _ = writeln!(s, "**[{:02}:{:02}] {who}:** {}\n", secs / 60, secs % 60, seg.text.trim());
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use dint_core::*;

    #[test]
    fn writes_markdown_file() {
        let dir = tempfile::tempdir().unwrap();
        let now = time::macros::datetime!(2026-12-09 10:00 UTC);
        let meeting = Meeting {
            id: Id::new(),
            title: "Weekstart: plan/Q1".into(),
            started_at: now,
            ended_at: None,
            status: MeetingStatus::Ready,
            source: MeetingSource::Desktop,
            notes: String::new(),
            updated_at: now,
        };
        let seg = Segment {
            id: Id::new(),
            meeting: meeting.id,
            track: Track::Microphone,
            speaker: None,
            start_ms: 65_000,
            end_ms: 66_000,
            text: "Goedemorgen".into(),
            state: SegmentState::Final,
        };
        let anna = Speaker {
            id: Id::new(),
            meeting: meeting.id,
            label: "S1".into(),
            display_name: Some("Anna".into()),
        };
        let seg2 = Segment {
            id: Id::new(),
            track: Track::System,
            speaker: Some(anna.id),
            start_ms: 70_000,
            text: "Hoi".into(),
            ..seg.clone()
        };
        let export = MeetingExport {
            meeting,
            segments: vec![seg, seg2],
            summary: Some("Kort.".into()),
            speakers: vec![anna],
        };
        MarkdownExporter { folder: dir.path().into() }.export(&export).unwrap();
        let body = std::fs::read_to_string(dir.path().join("2026-12-09 Weekstart- plan-Q1.md")).unwrap();
        assert!(body.contains("## Summary\n\nKort."));
        assert!(body.contains("**[01:05] Me:** Goedemorgen"));
        assert!(body.contains("**[01:10] Anna:** Hoi"));
    }
}
