use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::Id;

/// One dictation: hotkey down → speech → text inserted somewhere.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Dictation {
    pub id: Id<Dictation>,
    pub created_at: OffsetDateTime,
    /// Raw text from the speech model.
    pub raw_text: String,
    /// Text after cleanup / auto-correction. Equals `raw_text` when nothing ran.
    pub final_text: String,
    /// BCP-47 language tag detected or configured, e.g. "nl" or "en".
    pub language: Option<String>,
    /// Application the text went into (bundle id / exe name / desktop file).
    pub target_app: Option<String>,
    pub insert_method: Option<InsertMethod>,
    pub duration_ms: u32,
    pub model: Option<String>,
    pub audio: Option<Id<AudioFile>>,
    /// Voice mode the text was processed with (e.g. `email`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_mode: Option<String>,
    /// Speech engine (`plugin/id`) that produced `raw_text`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
}

/// How text reached the target field. Stored so the app can learn per app
/// which method works.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsertMethod {
    /// Accessibility API (macOS AX, Windows UI Automation, Linux AT-SPI).
    Accessibility,
    /// Synthesized Unicode key events.
    Keystrokes,
    /// Input method engine (IBus/Fcitx on Linux).
    InputMethod,
    /// Clipboard + paste shortcut, clipboard restored afterwards.
    Paste,
    /// Nothing inserted; text only kept in history.
    None,
}

impl InsertMethod {
    pub const ALL: [Self; 5] =
        [Self::Accessibility, Self::Keystrokes, Self::InputMethod, Self::Paste, Self::None];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accessibility => "accessibility",
            Self::Keystrokes => "keystrokes",
            Self::InputMethod => "input_method",
            Self::Paste => "paste",
            Self::None => "none",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == s)
    }
}

/// A recorded meeting or in-person conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Meeting {
    pub id: Id<Meeting>,
    pub title: String,
    pub started_at: OffsetDateTime,
    pub ended_at: Option<OffsetDateTime>,
    pub status: MeetingStatus,
    /// Where the audio came from.
    pub source: MeetingSource,
    pub notes: String,
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingStatus {
    Recording,
    /// Recording finished, final transcription / summary still running.
    Processing,
    Ready,
    /// The app crashed or was killed during recording; audio may be recoverable.
    Interrupted,
    Failed,
}

impl MeetingStatus {
    pub const ALL: [Self; 5] =
        [Self::Recording, Self::Processing, Self::Ready, Self::Interrupted, Self::Failed];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recording => "recording",
            Self::Processing => "processing",
            Self::Ready => "ready",
            Self::Interrupted => "interrupted",
            Self::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingSource {
    /// Desktop: microphone + system audio.
    Desktop,
    /// Paired phone (later).
    Phone,
    /// Imported audio file.
    Import,
}

impl MeetingSource {
    pub const ALL: [Self; 3] = [Self::Desktop, Self::Phone, Self::Import];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Phone => "phone",
            Self::Import => "import",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == s)
    }
}

/// Audio tracks are separate so "me" (mic) and "others" (system) stay apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Track {
    Microphone,
    System,
    /// Single mixed track (phone, import).
    Mixed,
}

impl Track {
    pub const ALL: [Self; 3] = [Self::Microphone, Self::System, Self::Mixed];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Microphone => "microphone",
            Self::System => "system",
            Self::Mixed => "mixed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == s)
    }
}

/// Audio lives on disk, never in the database. The row only points to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioFile {
    pub id: Id<AudioFile>,
    pub meeting: Option<Id<Meeting>>,
    pub track: Track,
    /// Path relative to the app's audio directory.
    pub relative_path: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_ms: u64,
    /// Hex SHA-256 of the complete file, set once the file is finalized.
    pub sha256: Option<String>,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Speaker {
    pub id: Id<Speaker>,
    pub meeting: Id<Meeting>,
    /// Diarization label, e.g. "S1"; "me" for the microphone track.
    pub label: String,
    pub display_name: Option<String>,
}

impl Speaker {
    /// Name to show: the user's name, else "Speaker N" for a label "SN",
    /// else the raw label.
    pub fn name(&self) -> String {
        if let Some(n) = self.display_name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            return n.to_owned();
        }
        match self.label.strip_prefix('S').filter(|n| n.parse::<u32>().is_ok()) {
            Some(n) => format!("Speaker {n}"),
            None => self.label.clone(),
        }
    }
}

#[cfg(test)]
mod speaker_tests {
    use super::*;

    #[test]
    fn speaker_names() {
        let mut s = Speaker { id: Id::new(), meeting: Id::new(), label: "S2".into(), display_name: None };
        assert_eq!(s.name(), "Speaker 2");
        s.display_name = Some("  ".into());
        assert_eq!(s.name(), "Speaker 2");
        s.display_name = Some(" Anna ".into());
        assert_eq!(s.name(), "Anna");
        s.display_name = None;
        s.label = "Sam".into();
        assert_eq!(s.name(), "Sam");
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DictionaryEntry {
    pub id: Id<DictionaryEntry>,
    /// The correct spelling, e.g. "Sevi" or "Nemotron".
    pub term: String,
    /// Known misrecognitions that should map to `term`.
    pub variants: Vec<String>,
    /// Learned automatically from a user correction (vs. typed in by hand).
    pub learned: bool,
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snippet {
    pub id: Id<Snippet>,
    /// Spoken trigger, matched case-insensitively.
    pub trigger: String,
    pub expansion: String,
    pub updated_at: OffsetDateTime,
}

/// One full-text search hit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SearchHit {
    Dictation { id: Id<Dictation>, snippet: String },
    Segment { meeting: Id<Meeting>, start_ms: u64, snippet: String },
}
