//! Data types exchanged across extension points. All are serde-serializable
//! because the same types travel over the process protocol.

use serde::{Deserialize, Serialize};

/// The application that receives dictated text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetApp {
    /// Bundle id (macOS), executable name (Windows), desktop file id (Linux).
    pub id: String,
    pub name: Option<String>,
    pub window_title: Option<String>,
    /// Website host when the app is a browser, if known.
    pub url_host: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextMode {
    #[default]
    Dictation,
    Meeting,
    Command,
}

/// Context handed to text processors and voice commands.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TextContext {
    pub mode: TextMode,
    pub language: Option<String>,
    pub target: Option<TargetApp>,
    /// Text before the cursor in the target field, when available.
    pub text_before: Option<String>,
    /// Id of the voice mode the text is processed for (e.g. `email`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub streaming: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    Text {
        text: String,
    },
    /// Base64-encoded PNG (e.g. an active-window screenshot).
    ImagePng {
        data: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<ContentPart>,
}

impl Message {
    pub fn text(role: Role, text: impl Into<String>) -> Self {
        Self { role, content: vec![ContentPart::Text { text: text.into() }] }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompletionRequest {
    pub model: String,
    pub messages: Vec<Message>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub temperature: Option<f32>,
    /// JSON schema for structured output, when the provider supports it.
    #[serde(default)]
    pub json_schema: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletionResponse {
    pub text: String,
    pub model: String,
}

/// Mono PCM audio, f32 samples in [-1, 1].
#[derive(Debug, Clone, PartialEq)]
pub struct AudioChunk {
    pub sample_rate: u32,
    pub samples: Vec<f32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TranscribeOptions {
    /// Languages to expect; empty means auto-detect.
    pub languages: Vec<String>,
    /// Extra vocabulary to bias recognition towards.
    pub vocabulary: Vec<String>,
    pub diarize: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscribedSegment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub speaker: Option<String>,
}

/// Output of a streaming engine after each push.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamUpdate {
    /// Text that became final since the previous update.
    pub committed: String,
    /// Current tentative tail (replaces the previous one).
    pub tentative: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextRequest {
    pub field_text: bool,
    pub visible_text: bool,
    pub screenshot: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenContext {
    pub target: Option<TargetApp>,
    pub field_text: Option<String>,
    pub selection: Option<String>,
    pub visible_text: Option<String>,
    /// PNG bytes of the active window only. Never persisted.
    #[serde(skip)]
    pub screenshot_png: Option<Vec<u8>>,
    /// True when the focused field is a password field; nothing may be read or sent.
    pub secure_field: bool,
}

/// What a voice command wants the host to do.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CommandAction {
    InsertText {
        text: String,
    },
    /// Key chord in a portable notation, e.g. "enter", "cmd+shift+z".
    PressKeys {
        keys: String,
    },
    /// Run an LLM prompt on the current selection and replace it.
    TransformSelection {
        prompt: String,
    },
    /// Plugin-defined action, forwarded as an event.
    Custom {
        name: String,
        #[serde(default)]
        args: serde_json::Value,
    },
}

/// Everything an exporter needs about a finished meeting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeetingExport {
    pub meeting: dint_core::Meeting,
    pub segments: Vec<dint_core::Segment>,
    pub summary: Option<String>,
    /// Diarized speakers referenced by `segments[].speaker` (empty when the
    /// meeting was not split into speakers).
    #[serde(default)]
    pub speakers: Vec<dint_core::Speaker>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutEvent {
    Pressed,
    Released,
}
