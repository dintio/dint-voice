//! Sans-I/O adapter interface: a [`Codec`] turns person actions into protocol frames and protocol
//! frames into [`AgentEvent`]s. It never touches a process or socket, so every adapter is tested
//! with recorded frames; [`crate::session`] owns the I/O.

use serde_json::Value;

use crate::model::{AgentEvent, AgentKind, Decision};

/// One JSON message on the wire (a JSONL line for stdio agents, a text frame for WebSockets).
pub type Frame = Value;

/// What a codec call produces: frames to send (in order) and events to report.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Step {
    /// Frames to write to the agent, in order.
    pub send: Vec<Frame>,
    /// Events for the bridge, in order.
    pub events: Vec<AgentEvent>,
}

impl Step {
    /// Nothing to do.
    pub fn none() -> Self {
        Self::default()
    }
    /// Only frames.
    pub fn send(frames: impl IntoIterator<Item = Frame>) -> Self {
        Self { send: frames.into_iter().collect(), events: Vec::new() }
    }
    /// Only events.
    pub fn events(events: impl IntoIterator<Item = AgentEvent>) -> Self {
        Self { send: Vec::new(), events: events.into_iter().collect() }
    }
    /// Appends another step.
    pub fn extend(&mut self, other: Step) {
        self.send.extend(other.send);
        self.events.extend(other.events);
    }
}

/// Errors from codec calls made by the person (not from frames the agent sent; those become
/// [`AgentEvent::Error`]).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CodecError {
    /// No pending permission request with this id.
    #[error("no pending permission request `{0}`")]
    UnknownRequest(String),
    /// The session is not ready for this (e.g. a prompt while a turn runs and the agent cannot queue).
    #[error("{0}")]
    NotReady(String),
}

/// An agent protocol, without I/O.
pub trait Codec: Send {
    /// Which agent this speaks to.
    fn kind(&self) -> AgentKind;
    /// Frames to send right after the transport opened (handshake, session start).
    fn open(&mut self) -> Step;
    /// The person sends a prompt. Codecs queue it when the session is not ready yet.
    fn prompt(&mut self, text: &str) -> Result<Step, CodecError>;
    /// The person answers a pending [`crate::model::PermissionRequest`].
    fn decide(&mut self, request_id: &str, decision: Decision) -> Result<Step, CodecError>;
    /// The person stops the running turn. A no-op when nothing runs.
    fn interrupt(&mut self) -> Step;
    /// A frame arrived from the agent. Unknown frames are ignored (never an error).
    fn receive(&mut self, frame: Frame) -> Step;
}

/// How to start a stdio agent (the program is looked up on `PATH` and started through `dint-exec`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSpec {
    /// Program name on `PATH` (`claude`, `codex`, `gemini`), or an absolute path.
    pub program: String,
    /// Arguments.
    pub args: Vec<String>,
    /// Environment variables passed through from the bridge's environment when set
    /// (on top of `dint-exec`'s base allowlist: PATH, HOME, LANG, TMPDIR, ...).
    pub env_passthrough: Vec<String>,
}

/// Next JSON-RPC request id, shared helper for the JSON-RPC codecs.
#[derive(Debug, Default)]
pub struct RequestIds(u64);

impl RequestIds {
    /// Returns the next id (1, 2, 3, ...).
    pub fn next_id(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

/// A JSON-RPC 2.0 request frame.
pub fn rpc_request(id: u64, method: &str, params: Value) -> Frame {
    serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

/// A JSON-RPC 2.0 notification frame.
pub fn rpc_notification(method: &str, params: Value) -> Frame {
    serde_json::json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

/// A JSON-RPC 2.0 success response to a request from the agent (`id` is echoed as received).
pub fn rpc_result(id: &Value, result: Value) -> Frame {
    serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// A JSON-RPC 2.0 error response to a request from the agent.
pub fn rpc_error(id: &Value, code: i64, message: &str) -> Frame {
    serde_json::json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// A JSON-RPC id as a map key (`1` and `"1"` stay distinct).
pub fn id_key(id: &Value) -> String {
    match id {
        Value::String(s) => format!("s:{s}"),
        other => format!("n:{other}"),
    }
}

/// Shortens text for titles: first line, at most `max` characters, with `…` when cut.
pub fn one_line(text: &str, max: usize) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    let mut out: String = line.chars().take(max).collect();
    if line.chars().count() > max || text.trim().lines().count() > 1 {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_cuts_and_marks() {
        assert_eq!(one_line("pnpm test", 40), "pnpm test");
        assert_eq!(one_line("\n  abcdef  \nsecond", 40), "abcdef…");
        assert_eq!(one_line("abcdef", 3), "abc…");
        assert_eq!(one_line("", 3), "");
    }

    #[test]
    fn ids_keep_type() {
        assert_ne!(id_key(&Value::from(1)), id_key(&Value::from("1")));
        let mut ids = RequestIds::default();
        assert_eq!((ids.next_id(), ids.next_id()), (1, 2));
    }
}
