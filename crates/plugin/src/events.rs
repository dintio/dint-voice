use serde::{Deserialize, Serialize};

use dint_core::{Dictation, Id, Meeting};

/// Events emitted by the host. Plugins subscribe by kind.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Event {
    #[serde(rename = "app.started")]
    AppStarted { version: String },
    #[serde(rename = "dictation.started")]
    DictationStarted { target_app: Option<String> },
    #[serde(rename = "dictation.finished")]
    DictationFinished { dictation: Dictation },
    #[serde(rename = "meeting.started")]
    MeetingStarted { meeting: Id<Meeting>, title: String },
    #[serde(rename = "meeting.ended")]
    MeetingEnded { meeting: Id<Meeting> },
    #[serde(rename = "meeting.ready")]
    MeetingReady { meeting: Id<Meeting>, summary: Option<String> },
    /// A plugin-defined action from a voice command.
    #[serde(rename = "command.custom")]
    CommandCustom { name: String, args: serde_json::Value },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EventKind {
    #[serde(rename = "app.started")]
    AppStarted,
    #[serde(rename = "dictation.started")]
    DictationStarted,
    #[serde(rename = "dictation.finished")]
    DictationFinished,
    #[serde(rename = "meeting.started")]
    MeetingStarted,
    #[serde(rename = "meeting.ended")]
    MeetingEnded,
    #[serde(rename = "meeting.ready")]
    MeetingReady,
    #[serde(rename = "command.custom")]
    CommandCustom,
}

impl Event {
    pub fn kind(&self) -> EventKind {
        match self {
            Self::AppStarted { .. } => EventKind::AppStarted,
            Self::DictationStarted { .. } => EventKind::DictationStarted,
            Self::DictationFinished { .. } => EventKind::DictationFinished,
            Self::MeetingStarted { .. } => EventKind::MeetingStarted,
            Self::MeetingEnded { .. } => EventKind::MeetingEnded,
            Self::MeetingReady { .. } => EventKind::MeetingReady,
            Self::CommandCustom { .. } => EventKind::CommandCustom,
        }
    }
}

impl EventKind {
    /// Events that carry transcript text or summaries need `read-transcripts`.
    pub fn contains_transcripts(self) -> bool {
        matches!(self, Self::DictationFinished | Self::MeetingReady)
    }
}
