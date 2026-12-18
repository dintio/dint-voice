//! Wire protocol between the CLI / second instance and the running app.
//!
//! Newline-delimited **JSON-RPC 2.0**, one message per line, the same shape as the
//! process-plugin protocol (`docs/PLUGINS.md`):
//!
//! ```text
//! → {"jsonrpc":"2.0","id":1,"method":"start","params":{"mode":"meeting"}}
//! ← {"jsonrpc":"2.0","id":1,"result":{"type":"status","state":"recording","mode":"meeting",...}}
//! ← {"jsonrpc":"2.0","id":2,"error":{"code":-32001,"message":"a recording is already running","data":{"kind":"busy"}}}
//! ```
//!
//! Every connection starts with `ipc.hello { version }` so an older CLI talking to a newer
//! app gets a clear [`ErrorKind::VersionMismatch`] instead of a hang.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

/// Version of the control protocol, exchanged with `ipc.hello`.
pub const PROTOCOL_VERSION: u32 = 1;
/// JSON-RPC version string.
pub const JSONRPC_VERSION: &str = "2.0";
/// Default upper bound for one message (one line), in bytes.
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 1 << 20;
/// Default number of search results.
pub const DEFAULT_SEARCH_LIMIT: u32 = 20;
/// Largest accepted search limit.
pub const MAX_SEARCH_LIMIT: u32 = 500;
/// Longest accepted search query, in characters.
pub const MAX_QUERY_CHARS: usize = 1000;
/// Largest number of forwarded argv entries.
pub const MAX_FORWARD_ARGS: usize = 64;
/// Longest forwarded argv entry, in bytes.
pub const MAX_FORWARD_ARG_BYTES: usize = 4096;
/// Longest text accepted by `speak`, in characters.
pub const MAX_SPEAK_CHARS: usize = 4000;
/// Longest `speak` agent label, in characters.
const MAX_AGENT_CHARS: usize = 64;
/// Longest `speak` target app id, in characters.
const MAX_TARGET_APP_CHARS: usize = 255;

/// All method names understood by the server.
pub const METHODS: &[&str] = &[
    "ipc.hello",
    "toggle",
    "start",
    "stop",
    "cancel",
    "status",
    "show",
    "quit",
    "open",
    "transcribe",
    "export",
    "search",
    "forward",
    "speak",
];

/// Kind of recording session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecordMode {
    /// Push-to-talk / toggle dictation into the focused field.
    Dictation,
    /// Meeting recording (system audio + microphone).
    Meeting,
}

impl RecordMode {
    /// Lowercase wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dictation => "dictation",
            Self::Meeting => "meeting",
        }
    }
}

impl fmt::Display for RecordMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Output format for `export`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    /// Markdown.
    Md,
    /// Plain text.
    Txt,
    /// SubRip subtitles.
    Srt,
    /// WebVTT subtitles.
    Vtt,
    /// Structured JSON.
    Json,
}

/// Parameters of `speak`: read a line aloud and optionally listen for a spoken reply.
///
/// Sent by coding-agent hooks (`dint speak`) and scripts. Wire shape:
/// `{"method":"speak","params":{"text":"Tests are green.","agent":"codex","listen":true}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpeakRequest {
    /// The line to speak (plain text, at most [`MAX_SPEAK_CHARS`] characters).
    pub text: String,
    /// Label of the harness that asks (`claude-code`, `codex`, `pi`, …), for logs and UI.
    /// 1 to 64 characters of `[a-z0-9-]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// After speaking, record a hands-free reply and type it into `target_app`.
    #[serde(default)]
    pub listen: bool,
    /// Bundle id (macOS) of the app the agent runs in, e.g. `com.apple.Terminal`. The app
    /// only listens when that app is frontmost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_app: Option<String>,
}

impl SpeakRequest {
    /// Checks the bounds of all fields; errors are [`ErrorKind::InvalidParams`] and never
    /// contain the text.
    pub fn validate(&self) -> Result<(), ControlError> {
        let invalid = |msg: &str| Err(ControlError::new(ErrorKind::InvalidParams, msg));
        if self.text.trim().is_empty() {
            return invalid("empty text");
        }
        if self.text.chars().count() > MAX_SPEAK_CHARS {
            return invalid("text too long");
        }
        if let Some(agent) = &self.agent
            && !is_agent_label(agent)
        {
            return invalid("agent must be 1-64 characters of a-z, 0-9 and -");
        }
        if let Some(app) = &self.target_app
            && !is_app_id(app)
        {
            return invalid("invalid target app");
        }
        Ok(())
    }
}

/// `[a-z0-9-]{1,64}`.
fn is_agent_label(s: &str) -> bool {
    (1..=MAX_AGENT_CHARS).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// 1 to 255 characters without whitespace or control characters (a bundle id or app id).
pub(crate) fn is_app_id(s: &str) -> bool {
    !s.is_empty()
        && s.chars().count() <= MAX_TARGET_APP_CHARS
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// A request from a client to the running app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", deny_unknown_fields)]
pub enum ControlRequest {
    /// Handshake; answered by the server itself.
    #[serde(rename = "ipc.hello")]
    Hello {
        /// Protocol version of the client.
        version: u32,
    },
    /// Start dictation when idle, stop the running session otherwise.
    #[serde(rename = "toggle")]
    Toggle,
    /// Start a recording session.
    #[serde(rename = "start")]
    Start {
        /// Dictation or meeting.
        mode: RecordMode,
    },
    /// Stop the running session (and process it).
    #[serde(rename = "stop")]
    Stop,
    /// Cancel the running session (discard it).
    #[serde(rename = "cancel")]
    Cancel,
    /// Current session state.
    #[serde(rename = "status")]
    Status,
    /// Bring the main window to the front.
    #[serde(rename = "show")]
    Show,
    /// Quit the app.
    #[serde(rename = "quit")]
    Quit,
    /// Open a `dint://` link (validated by the server with [`crate::links::DeepLink`]).
    #[serde(rename = "open")]
    Open {
        /// The raw link.
        url: String,
    },
    /// Transcribe an audio file.
    #[serde(rename = "transcribe")]
    Transcribe {
        /// Absolute path of the audio file.
        path: PathBuf,
        /// Language hint (BCP 47, e.g. `nl` or `en-GB`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        language: Option<String>,
        /// Do not show windows or the overlay and do not store the result in the history.
        #[serde(default)]
        headless: bool,
    },
    /// Export a meeting or dictation.
    #[serde(rename = "export")]
    Export {
        /// Item id.
        id: Uuid,
        /// Output format.
        format: ExportFormat,
        /// Absolute output path; `None` returns the content in the response.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        out: Option<PathBuf>,
    },
    /// Full-text search.
    #[serde(rename = "search")]
    Search {
        /// Search query.
        query: String,
        /// Maximum number of hits.
        #[serde(default = "default_limit")]
        limit: u32,
    },
    /// A second instance forwards its command line (e.g. a deep link on Windows/Linux).
    #[serde(rename = "forward")]
    Forward {
        /// Arguments of the second instance (without the program name).
        argv: Vec<String>,
        /// Working directory of the second instance.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<PathBuf>,
    },
    /// Read a line aloud (and optionally listen for a spoken reply).
    #[serde(rename = "speak")]
    Speak(SpeakRequest),
}

fn default_limit() -> u32 {
    DEFAULT_SEARCH_LIMIT
}

impl ControlRequest {
    /// JSON-RPC method name.
    pub fn method(&self) -> &'static str {
        match self {
            Self::Hello { .. } => "ipc.hello",
            Self::Toggle => "toggle",
            Self::Start { .. } => "start",
            Self::Stop => "stop",
            Self::Cancel => "cancel",
            Self::Status => "status",
            Self::Show => "show",
            Self::Quit => "quit",
            Self::Open { .. } => "open",
            Self::Transcribe { .. } => "transcribe",
            Self::Export { .. } => "export",
            Self::Search { .. } => "search",
            Self::Forward { .. } => "forward",
            Self::Speak(_) => "speak",
        }
    }

    /// Checks parameter bounds. Deep links are parsed separately by the dispatcher.
    pub fn validate(&self) -> Result<(), ControlError> {
        let invalid = |msg: &str| Err(ControlError::new(ErrorKind::InvalidParams, msg));
        match self {
            Self::Open { url } if url.len() > crate::links::MAX_LINK_LEN => invalid("link too long"),
            Self::Transcribe { path, language, .. } => {
                if !path.is_absolute() {
                    return invalid("path must be absolute");
                }
                if let Some(lang) = language
                    && !is_language_tag(lang)
                {
                    return invalid("invalid language tag");
                }
                Ok(())
            }
            Self::Export { out: Some(out), .. } if !out.is_absolute() => {
                invalid("output path must be absolute")
            }
            Self::Search { query, limit } => {
                if query.trim().is_empty() {
                    return invalid("empty search query");
                }
                if query.chars().count() > MAX_QUERY_CHARS {
                    return invalid("search query too long");
                }
                if *limit == 0 || *limit > MAX_SEARCH_LIMIT {
                    return invalid("limit out of range");
                }
                Ok(())
            }
            Self::Forward { argv, cwd } => {
                if argv.len() > MAX_FORWARD_ARGS || argv.iter().any(|a| a.len() > MAX_FORWARD_ARG_BYTES) {
                    return invalid("too many or too long arguments");
                }
                if cwd.as_ref().is_some_and(|c| !c.is_absolute()) {
                    return invalid("cwd must be absolute");
                }
                Ok(())
            }
            Self::Speak(req) => req.validate(),
            _ => Ok(()),
        }
    }
}

/// Loose BCP 47 check: `xx`, `xxx`, optionally followed by `-subtag`s; at most 16 bytes.
pub fn is_language_tag(tag: &str) -> bool {
    if tag.is_empty() || tag.len() > 16 {
        return false;
    }
    let mut parts = tag.split('-');
    let primary = parts.next().unwrap_or_default();
    (2..=3).contains(&primary.len())
        && primary.bytes().all(|b| b.is_ascii_alphabetic())
        && parts.all(|p| (1..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// State of the recording session in the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionState {
    /// Nothing is recording.
    Idle,
    /// A session is recording.
    Recording,
    /// A session is paused.
    Paused,
    /// Recording stopped; transcription / post-processing is running.
    Processing,
}

/// Answer to `status` (and to `toggle` / `start` / `stop` / `cancel`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusInfo {
    /// Session state.
    pub state: SessionState,
    /// Mode of the current session, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<RecordMode>,
    /// Id of the current dictation / meeting, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<Uuid>,
    /// Recording time so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
}

impl StatusInfo {
    /// An idle status.
    pub fn idle() -> Self {
        Self { state: SessionState::Idle, mode: None, session_id: None, elapsed_ms: None }
    }

    /// One-line human description, e.g. `Recording meeting (01:23)`.
    pub fn human(&self) -> String {
        let state = match self.state {
            SessionState::Idle => return "Idle".to_owned(),
            SessionState::Recording => "Recording",
            SessionState::Paused => "Paused",
            SessionState::Processing => "Processing",
        };
        let mut s = state.to_owned();
        if let Some(mode) = self.mode {
            s.push(' ');
            s.push_str(mode.as_str());
        }
        if let Some(ms) = self.elapsed_ms {
            let secs = ms / 1000;
            if secs >= 3600 {
                s.push_str(&format!(" ({}:{:02}:{:02})", secs / 3600, secs / 60 % 60, secs % 60));
            } else {
                s.push_str(&format!(" ({:02}:{:02})", secs / 60, secs % 60));
            }
        }
        s
    }
}

/// Result of `transcribe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transcription {
    /// Full transcript text.
    pub text: String,
    /// Detected or used language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

/// Result of `export`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportOutcome {
    /// File written by the app (when `out` was given).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// Exported content (when no `out` was given).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

/// Kind of a stored item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    /// A dictation.
    Dictation,
    /// A meeting.
    Meeting,
}

/// One search hit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    /// Item id.
    pub id: Uuid,
    /// Dictation or meeting.
    pub kind: ItemKind,
    /// Title (meetings).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Matching snippet.
    pub snippet: String,
    /// Creation time, unix milliseconds (UTC).
    pub created_at_ms: i64,
}

/// A successful answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlResponse {
    /// Answer to `ipc.hello`.
    Hello {
        /// Protocol version of the server.
        version: u32,
        /// App version.
        app_version: String,
    },
    /// Done, nothing to report.
    Ok,
    /// Session status.
    Status(StatusInfo),
    /// Transcription result.
    Transcript(Transcription),
    /// Export result.
    Exported(ExportOutcome),
    /// Search results.
    SearchResults {
        /// Hits, best first.
        hits: Vec<SearchHit>,
    },
}

/// Category of a [`ControlError`]; maps to a JSON-RPC error code and a CLI exit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// Invalid JSON.
    ParseError,
    /// Not a valid JSON-RPC request.
    InvalidRequest,
    /// Unknown method.
    MethodNotFound,
    /// Bad parameters.
    InvalidParams,
    /// Unexpected failure in the app.
    Internal,
    /// A recording is already running / the app is busy.
    Busy,
    /// An OS permission is missing (microphone, accessibility, ...).
    PermissionDenied,
    /// Disabled in the settings ("Access for scripts and MCP").
    Disabled,
    /// Item not found.
    NotFound,
    /// The app does not implement this request.
    Unsupported,
    /// Client and app speak different protocol versions.
    VersionMismatch,
    /// The peer is not the same OS user.
    Unauthorized,
    /// The message exceeds the size limit.
    TooLarge,
}

impl ErrorKind {
    /// JSON-RPC error code.
    pub fn code(self) -> i64 {
        match self {
            Self::ParseError => -32700,
            Self::InvalidRequest => -32600,
            Self::MethodNotFound => -32601,
            Self::InvalidParams => -32602,
            Self::Internal => -32603,
            Self::Busy => -32001,
            Self::PermissionDenied => -32002,
            Self::Disabled => -32003,
            Self::NotFound => -32004,
            Self::Unsupported => -32005,
            Self::VersionMismatch => -32006,
            Self::Unauthorized => -32007,
            Self::TooLarge => -32008,
        }
    }

    /// Inverse of [`ErrorKind::code`]; unknown codes become [`ErrorKind::Internal`].
    pub fn from_code(code: i64) -> Self {
        const ALL: [ErrorKind; 13] = [
            ErrorKind::ParseError,
            ErrorKind::InvalidRequest,
            ErrorKind::MethodNotFound,
            ErrorKind::InvalidParams,
            ErrorKind::Internal,
            ErrorKind::Busy,
            ErrorKind::PermissionDenied,
            ErrorKind::Disabled,
            ErrorKind::NotFound,
            ErrorKind::Unsupported,
            ErrorKind::VersionMismatch,
            ErrorKind::Unauthorized,
            ErrorKind::TooLarge,
        ];
        ALL.into_iter().find(|k| k.code() == code).unwrap_or(Self::Internal)
    }
}

/// An error answer. Messages must never contain transcript text or secrets.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ControlError {
    /// Category.
    pub kind: ErrorKind,
    /// Human-readable message.
    pub message: String,
}

impl ControlError {
    /// Creates an error.
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }

    /// Shorthand for [`ErrorKind::Busy`].
    pub fn busy(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Busy, message)
    }

    /// Shorthand for [`ErrorKind::Unsupported`].
    pub fn unsupported(method: &str) -> Self {
        Self::new(ErrorKind::Unsupported, format!("`{method}` is not supported by this app"))
    }
}

/// Result type of [`crate::ControlApi`] methods.
pub type ControlResult<T> = Result<T, ControlError>;

/// Encodes a request as one JSON-RPC line (without the trailing newline).
pub fn encode_request(id: u64, req: &ControlRequest) -> String {
    let mut msg = Map::new();
    msg.insert("jsonrpc".into(), JSONRPC_VERSION.into());
    msg.insert("id".into(), id.into());
    // Adjacently tagged: {"method": "...", "params": {...}} (params absent for unit variants).
    if let Ok(Value::Object(tagged)) = serde_json::to_value(req) {
        msg.extend(tagged);
    }
    Value::Object(msg).to_string()
}

/// Decodes one request line. On error, the returned id is the request id if it could be read
/// (otherwise `null`), so the server can still answer.
pub fn decode_request(line: &[u8]) -> Result<(Value, ControlRequest), (Value, ControlError)> {
    let value: Value = serde_json::from_slice(line)
        .map_err(|_| (Value::Null, ControlError::new(ErrorKind::ParseError, "invalid JSON")))?;
    let Value::Object(mut obj) = value else {
        return Err((Value::Null, ControlError::new(ErrorKind::InvalidRequest, "expected an object")));
    };
    let id = match obj.remove("id") {
        Some(id @ (Value::Number(_) | Value::String(_))) => id,
        _ => {
            return Err((Value::Null, ControlError::new(ErrorKind::InvalidRequest, "missing or invalid id")));
        }
    };
    let bad = |kind, msg: &str| Err((id.clone(), ControlError::new(kind, msg)));
    if obj.remove("jsonrpc").as_ref().and_then(Value::as_str) != Some(JSONRPC_VERSION) {
        return bad(ErrorKind::InvalidRequest, "jsonrpc must be \"2.0\"");
    }
    let method = match obj.remove("method") {
        Some(Value::String(m)) => m,
        _ => return bad(ErrorKind::InvalidRequest, "missing method"),
    };
    if !METHODS.contains(&method.as_str()) {
        return bad(ErrorKind::MethodNotFound, "unknown method");
    }
    let params = obj.remove("params");
    if !obj.is_empty() {
        return bad(ErrorKind::InvalidRequest, "unexpected fields");
    }
    let mut tagged = Map::new();
    tagged.insert("method".into(), Value::String(method));
    match params {
        None | Some(Value::Null) => {}
        Some(Value::Object(p)) if p.is_empty() => {}
        Some(p @ Value::Object(_)) => {
            tagged.insert("params".into(), p);
        }
        Some(_) => return bad(ErrorKind::InvalidParams, "params must be an object"),
    }
    match serde_json::from_value::<ControlRequest>(Value::Object(tagged)) {
        Ok(req) => Ok((id, req)),
        Err(_) => bad(ErrorKind::InvalidParams, "invalid params"),
    }
}

/// Encodes a response line (without the trailing newline).
pub fn encode_response(id: &Value, result: &Result<ControlResponse, ControlError>) -> String {
    match result {
        Ok(resp) => {
            let result = serde_json::to_value(resp).unwrap_or_else(|_| json!({ "type": "ok" }));
            json!({ "jsonrpc": JSONRPC_VERSION, "id": id, "result": result }).to_string()
        }
        Err(e) => json!({
            "jsonrpc": JSONRPC_VERSION,
            "id": id,
            "error": { "code": e.kind.code(), "message": e.message, "data": { "kind": e.kind } },
        })
        .to_string(),
    }
}

/// Decodes a response line into its id and the result or error.
pub fn decode_response(line: &[u8]) -> Result<(Value, Result<ControlResponse, ControlError>), String> {
    let value: Value = serde_json::from_slice(line).map_err(|_| "invalid JSON".to_owned())?;
    let Value::Object(mut obj) = value else {
        return Err("expected an object".into());
    };
    if obj.get("jsonrpc").and_then(Value::as_str) != Some(JSONRPC_VERSION) {
        return Err("jsonrpc must be \"2.0\"".into());
    }
    let id = obj.remove("id").unwrap_or(Value::Null);
    if let Some(result) = obj.remove("result") {
        let resp = serde_json::from_value(result).map_err(|e| format!("invalid result: {e}"))?;
        return Ok((id, Ok(resp)));
    }
    let Some(Value::Object(err)) = obj.remove("error") else {
        return Err("neither result nor error".into());
    };
    let code = err.get("code").and_then(Value::as_i64).unwrap_or(-32603);
    let kind = err
        .get("data")
        .and_then(|d| d.get("kind"))
        .and_then(|k| serde_json::from_value(k.clone()).ok())
        .unwrap_or_else(|| ErrorKind::from_code(code));
    let message = err.get("message").and_then(Value::as_str).unwrap_or("error").to_owned();
    Ok((id, Err(ControlError::new(kind, message))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(req: ControlRequest) {
        let line = encode_request(7, &req);
        let (id, back) = decode_request(line.as_bytes()).expect(&line);
        assert_eq!(id, json!(7));
        assert_eq!(back, req, "{line}");
    }

    #[test]
    fn all_requests_roundtrip() {
        roundtrip(ControlRequest::Hello { version: PROTOCOL_VERSION });
        roundtrip(ControlRequest::Toggle);
        roundtrip(ControlRequest::Start { mode: RecordMode::Meeting });
        roundtrip(ControlRequest::Stop);
        roundtrip(ControlRequest::Cancel);
        roundtrip(ControlRequest::Status);
        roundtrip(ControlRequest::Show);
        roundtrip(ControlRequest::Quit);
        roundtrip(ControlRequest::Open { url: "dint://record/stop".into() });
        roundtrip(ControlRequest::Transcribe {
            path: "/tmp/a.wav".into(),
            language: Some("nl".into()),
            headless: true,
        });
        roundtrip(ControlRequest::Export {
            id: Uuid::now_v7(),
            format: ExportFormat::Srt,
            out: Some("/tmp/x.srt".into()),
        });
        roundtrip(ControlRequest::Search { query: "café".into(), limit: 5 });
        roundtrip(ControlRequest::Forward { argv: vec!["--x".into()], cwd: None });
        roundtrip(ControlRequest::Speak(speak("Klaar.")));
        roundtrip(ControlRequest::Speak(SpeakRequest {
            text: "Tests are green. Shall I commit?".into(),
            agent: Some("claude-code".into()),
            listen: true,
            target_app: Some("com.apple.Terminal".into()),
        }));
    }

    fn speak(text: &str) -> SpeakRequest {
        SpeakRequest { text: text.into(), agent: None, listen: false, target_app: None }
    }

    #[test]
    fn speak_wire_shape() {
        assert!(METHODS.contains(&"speak"));
        let req = ControlRequest::Speak(SpeakRequest { listen: true, ..speak("hoi") });
        assert_eq!(req.method(), "speak");
        let v: Value = serde_json::from_str(&encode_request(4, &req)).unwrap();
        assert_eq!(v, json!({"jsonrpc":"2.0","id":4,"method":"speak","params":{"text":"hoi","listen":true}}));
        // Optional fields default; unknown fields and missing text are rejected.
        let line = r#"{"jsonrpc":"2.0","id":1,"method":"speak","params":{"text":"x"}}"#;
        assert_eq!(decode_request(line.as_bytes()).unwrap().1, ControlRequest::Speak(speak("x")));
        let kind = |s: &str| decode_request(s.as_bytes()).unwrap_err().1.kind;
        assert_eq!(
            kind(r#"{"jsonrpc":"2.0","id":1,"method":"speak","params":{"text":"x","voice":"a"}}"#),
            ErrorKind::InvalidParams
        );
        assert_eq!(
            kind(r#"{"jsonrpc":"2.0","id":1,"method":"speak","params":{}}"#),
            ErrorKind::InvalidParams
        );
        assert_eq!(kind(r#"{"jsonrpc":"2.0","id":1,"method":"speak"}"#), ErrorKind::InvalidParams);
    }

    #[test]
    fn speak_validation() {
        let ok = |r: SpeakRequest| {
            let direct = r.validate().is_ok();
            assert_eq!(direct, ControlRequest::Speak(r).validate().is_ok());
            direct
        };
        assert!(ok(speak("hello")));
        assert!(ok(speak(&"é".repeat(MAX_SPEAK_CHARS))));
        assert!(!ok(speak("")));
        assert!(!ok(speak(" \n\t ")));
        assert!(!ok(speak(&"é".repeat(MAX_SPEAK_CHARS + 1))));
        for good in ["claude-code", "codex", "pi", "a", &"a".repeat(64), "agent-2"] {
            assert!(ok(SpeakRequest { agent: Some(good.into()), ..speak("x") }), "{good}");
        }
        for bad in ["", "Codex", "claude code", "a_b", "é", &"a".repeat(65), "x;rm"] {
            assert!(!ok(SpeakRequest { agent: Some(bad.into()), ..speak("x") }), "{bad}");
        }
        for good in ["com.apple.Terminal", "com.googlecode.iterm2", "dev.warp.Warp-Stable", &"a".repeat(255)]
        {
            assert!(ok(SpeakRequest { target_app: Some(good.into()), ..speak("x") }), "{good}");
        }
        for bad in ["", "com.apple Terminal", "a\nb", "a\u{7}", "\t", &"a".repeat(256)] {
            assert!(!ok(SpeakRequest { target_app: Some(bad.into()), ..speak("x") }), "{bad:?}");
        }
        let e = ControlRequest::Speak(speak("")).validate().unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidParams);
    }

    #[test]
    fn wire_shape_is_jsonrpc() {
        let line = encode_request(1, &ControlRequest::Start { mode: RecordMode::Dictation });
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v, json!({"jsonrpc":"2.0","id":1,"method":"start","params":{"mode":"dictation"}}));
        let line = encode_request(2, &ControlRequest::Toggle);
        assert!(!line.contains("params"), "{line}");
    }

    #[test]
    fn unit_methods_accept_empty_or_null_params() {
        for p in ["{}", "null"] {
            let line = format!(r#"{{"jsonrpc":"2.0","id":"a","method":"toggle","params":{p}}}"#);
            let (id, req) = decode_request(line.as_bytes()).unwrap();
            assert_eq!(id, json!("a"));
            assert_eq!(req, ControlRequest::Toggle);
        }
    }

    #[test]
    fn search_limit_defaults() {
        let line = r#"{"jsonrpc":"2.0","id":1,"method":"search","params":{"query":"x"}}"#;
        let (_, req) = decode_request(line.as_bytes()).unwrap();
        assert_eq!(req, ControlRequest::Search { query: "x".into(), limit: DEFAULT_SEARCH_LIMIT });
    }

    #[test]
    fn decode_errors_have_the_right_kind() {
        let kind = |s: &str| decode_request(s.as_bytes()).unwrap_err().1.kind;
        assert_eq!(kind("{nope"), ErrorKind::ParseError);
        assert_eq!(kind("[]"), ErrorKind::InvalidRequest);
        assert_eq!(kind(r#"{"jsonrpc":"2.0","method":"toggle"}"#), ErrorKind::InvalidRequest);
        assert_eq!(kind(r#"{"jsonrpc":"1.0","id":1,"method":"toggle"}"#), ErrorKind::InvalidRequest);
        assert_eq!(kind(r#"{"jsonrpc":"2.0","id":1,"method":"rm -rf"}"#), ErrorKind::MethodNotFound);
        assert_eq!(
            kind(r#"{"jsonrpc":"2.0","id":1,"method":"start","params":{"mode":"karaoke"}}"#),
            ErrorKind::InvalidParams
        );
        assert_eq!(
            kind(r#"{"jsonrpc":"2.0","id":1,"method":"start","params":{"mode":"meeting","x":1}}"#),
            ErrorKind::InvalidParams
        );
        assert_eq!(
            kind(r#"{"jsonrpc":"2.0","id":1,"method":"start","params":[1]}"#),
            ErrorKind::InvalidParams
        );
        assert_eq!(
            kind(r#"{"jsonrpc":"2.0","id":1,"method":"toggle","params":{"x":1}}"#),
            ErrorKind::InvalidParams
        );
        assert_eq!(
            kind(r#"{"jsonrpc":"2.0","id":1,"method":"toggle","extra":1}"#),
            ErrorKind::InvalidRequest
        );
        // The id survives errors after it was read.
        let (id, _) = decode_request(br#"{"jsonrpc":"2.0","id":9,"method":"zzz"}"#).unwrap_err();
        assert_eq!(id, json!(9));
    }

    #[test]
    fn responses_roundtrip() {
        let cases: Vec<Result<ControlResponse, ControlError>> = vec![
            Ok(ControlResponse::Ok),
            Ok(ControlResponse::Hello { version: 1, app_version: "0.1.0".into() }),
            Ok(ControlResponse::Status(StatusInfo {
                state: SessionState::Recording,
                mode: Some(RecordMode::Meeting),
                session_id: Some(Uuid::now_v7()),
                elapsed_ms: Some(1234),
            })),
            Ok(ControlResponse::Transcript(Transcription { text: "hoi".into(), language: None })),
            Ok(ControlResponse::Exported(ExportOutcome { path: Some("/x".into()), content: None })),
            Ok(ControlResponse::SearchResults {
                hits: vec![SearchHit {
                    id: Uuid::now_v7(),
                    kind: ItemKind::Meeting,
                    title: Some("Standup".into()),
                    snippet: "…".into(),
                    created_at_ms: 1,
                }],
            }),
            Err(ControlError::busy("already recording")),
            Err(ControlError::new(ErrorKind::Disabled, "off")),
        ];
        for case in cases {
            let line = encode_response(&json!(3), &case);
            let (id, back) = decode_response(line.as_bytes()).unwrap();
            assert_eq!(id, json!(3));
            assert_eq!(back, case);
        }
    }

    #[test]
    fn error_kind_falls_back_to_code() {
        let line = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32003,"message":"off"}}"#;
        let (_, res) = decode_response(line.as_bytes()).unwrap();
        assert_eq!(res.unwrap_err().kind, ErrorKind::Disabled);
        assert_eq!(ErrorKind::from_code(-1), ErrorKind::Internal);
        assert!(decode_response(br#"{"jsonrpc":"2.0","id":1}"#).is_err());
    }

    #[test]
    fn validation() {
        let ok = |r: ControlRequest| r.validate().is_ok();
        assert!(!ok(ControlRequest::Transcribe { path: "rel.wav".into(), language: None, headless: false }));
        assert!(ok(ControlRequest::Transcribe {
            path: std::env::temp_dir().join("a.wav"),
            language: Some("en-GB".into()),
            headless: false
        }));
        assert!(!ok(ControlRequest::Transcribe {
            path: std::env::temp_dir().join("a.wav"),
            language: Some("nl; rm".into()),
            headless: false
        }));
        assert!(!ok(ControlRequest::Search { query: "  ".into(), limit: 5 }));
        assert!(!ok(ControlRequest::Search { query: "x".into(), limit: 0 }));
        assert!(!ok(ControlRequest::Search { query: "x".into(), limit: MAX_SEARCH_LIMIT + 1 }));
        assert!(!ok(ControlRequest::Search { query: "x".repeat(MAX_QUERY_CHARS + 1), limit: 1 }));
        assert!(!ok(ControlRequest::Export {
            id: Uuid::nil(),
            format: ExportFormat::Md,
            out: Some("x.md".into())
        }));
        assert!(!ok(ControlRequest::Forward { argv: vec![String::new(); MAX_FORWARD_ARGS + 1], cwd: None }));
        assert!(!ok(ControlRequest::Forward { argv: vec![], cwd: Some("rel".into()) }));
        assert!(!ok(ControlRequest::Open { url: "d".repeat(5000) }));
        assert!(ok(ControlRequest::Toggle));
    }

    #[test]
    fn language_tags() {
        for good in ["nl", "en", "en-GB", "zh-Hant-TW", "yue"] {
            assert!(is_language_tag(good), "{good}");
        }
        for bad in ["", "n", "english", "en_GB", "en-", "en-toolongsubtag", "e1"] {
            assert!(!is_language_tag(bad), "{bad}");
        }
    }

    #[test]
    fn status_human() {
        assert_eq!(StatusInfo::idle().human(), "Idle");
        let s = StatusInfo {
            state: SessionState::Recording,
            mode: Some(RecordMode::Meeting),
            session_id: None,
            elapsed_ms: Some(83_000),
        };
        assert_eq!(s.human(), "Recording meeting (01:23)");
        let s = StatusInfo { elapsed_ms: Some(3_723_000), ..s };
        assert_eq!(s.human(), "Recording meeting (1:02:03)");
    }
}
