//! Extension-point traits. Implementations must be cheap to call from any
//! thread; long-running work is run by the host on a background executor.

use dint_core::{InsertMethod, Track};

use crate::pipeline::Stage;
use crate::types::*;
use crate::{Event, EventKind, Result};

/// Speech-to-text engine (e.g. transcribe-cpp, a cloud API, a server).
pub trait SpeechEngine: Send + Sync {
    fn name(&self) -> &str;
    fn models(&self) -> Vec<ModelInfo>;
    /// Accurate pass over a complete recording.
    fn transcribe(
        &self,
        model: &str,
        audio: &AudioChunk,
        opts: &TranscribeOptions,
    ) -> Result<Vec<TranscribedSegment>>;
    /// Live transcription. Engines without streaming return `None`.
    fn stream(&self, _model: &str, _opts: &TranscribeOptions) -> Result<Option<Box<dyn SpeechStream>>> {
        Ok(None)
    }
}

pub trait SpeechStream: Send {
    fn push(&mut self, samples: &[f32]) -> Result<StreamUpdate>;
    fn finish(self: Box<Self>) -> Result<StreamUpdate>;
}

/// Microphone, system audio, a network stream, a file, ...
pub trait AudioSource: Send + Sync {
    fn name(&self) -> &str;
    fn track(&self) -> Track;
    fn devices(&self) -> Result<Vec<AudioDevice>>;
    /// Start capturing; `sink` receives mono f32 samples at `sample_rate`.
    fn open(&self, device: Option<&str>, sample_rate: u32, sink: AudioSink) -> Result<Box<dyn AudioStream>>;
}

pub type AudioSink = Box<dyn FnMut(&[f32]) + Send>;

pub trait AudioStream: Send {
    fn stop(self: Box<Self>) -> Result<()>;
}

/// Global keyboard shortcut (push-to-talk, toggle). The host owns the
/// binding (stored in settings); the source only reports press/release.
pub trait ShortcutSource: Send + Sync {
    fn name(&self) -> &str;
    /// Check that `binding` (portable notation, e.g. "fn", "ctrl+alt+space",
    /// "right_option") can be listened to.
    fn validate(&self, binding: &str) -> Result<()>;
    /// Start listening. `sink` is called from a background thread.
    fn listen(&self, binding: &str, sink: ShortcutSink) -> Result<Box<dyn ShortcutListener>>;
}

pub type ShortcutSink = Box<dyn FnMut(ShortcutEvent) + Send>;

pub trait ShortcutListener: Send {
    fn stop(self: Box<Self>) -> Result<()>;
}

/// Puts text into the focused field. The host tries inserters in priority
/// order and remembers per app which one worked.
pub trait TextInserter: Send + Sync {
    fn method(&self) -> InsertMethod;
    fn available(&self, target: &TargetApp) -> bool;
    fn insert(&self, target: &TargetApp, text: &str) -> Result<()>;
    /// Replace the last `len` characters that were inserted (used by auto-correction).
    fn replace_last(&self, _target: &TargetApp, _len: usize, _text: &str) -> Result<bool> {
        Ok(false)
    }
}

/// Reads the focused app, field, visible text and optionally a screenshot.
pub trait ContextProvider: Send + Sync {
    fn capture(&self, request: &ContextRequest) -> Result<ScreenContext>;
}

/// One step in the text pipeline that runs on every dictation/transcript.
pub trait TextProcessor: Send + Sync {
    fn stage(&self) -> Stage;
    fn process(&self, text: &str, ctx: &TextContext) -> Result<String>;
}

pub trait LlmProvider: Send + Sync {
    fn name(&self) -> &str;
    fn models(&self) -> Result<Vec<ModelInfo>>;
    fn complete(&self, request: &CompletionRequest) -> Result<CompletionResponse>;
}

/// Recognizes spoken commands ("nieuwe regel", "verstuur", custom phrases).
pub trait VoiceCommand: Send + Sync {
    fn matches(&self, text: &str, ctx: &TextContext) -> Result<Option<CommandAction>>;
}

/// Sends finished meetings somewhere (Markdown folder, webhook, CRM, ...).
pub trait Exporter: Send + Sync {
    fn name(&self) -> &str;
    fn export(&self, meeting: &MeetingExport) -> Result<()>;
}

/// Receives app events. Called on a background thread; must not block long.
pub trait EventSubscriber: Send + Sync {
    fn events(&self) -> &[EventKind];
    fn on_event(&self, event: &Event) -> Result<()>;
}
