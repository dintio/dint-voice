//! The common session model every adapter maps to (modelled on ACP, the Agent Client Protocol).

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Which agent a session runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum AgentKind {
    /// Claude Code (`claude -p --input-format stream-json ...`).
    ClaudeCode,
    /// OpenAI Codex (`codex app-server`, JSON-RPC over stdio).
    Codex,
    /// Gemini CLI over ACP (`gemini --experimental-acp`); the Google / Antigravity agent.
    Gemini,
    /// Sevi Desktop: its Host WebSocket (pi runs), found through `~/.sevi/desktop/remote.json`.
    SeviDesktop,
}

impl AgentKind {
    /// All kinds, in display order.
    pub const ALL: [AgentKind; 4] = [Self::ClaudeCode, Self::Codex, Self::Gemini, Self::SeviDesktop];

    /// Stable id (`claude-code`, `codex`, `gemini`, `sevi-desktop`).
    pub fn id(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
            Self::SeviDesktop => "sevi-desktop",
        }
    }

    /// Name to show or speak.
    pub fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::Gemini => "Gemini",
            Self::SeviDesktop => "Sevi Desktop",
        }
    }
}

impl fmt::Display for AgentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

impl FromStr for AgentKind {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL.into_iter().find(|k| k.id() == s).ok_or_else(|| format!("unknown agent `{s}`"))
    }
}

/// How the person answers a permission request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// Allow this one call.
    Allow,
    /// Allow this and similar calls for the rest of the session.
    AllowAlways,
    /// Refuse this call; the agent continues its turn.
    Deny,
}

/// A tool call waiting for the person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRequest {
    /// Id to pass back with the [`Decision`]; unique within the session.
    pub id: String,
    /// Tool name as the agent calls it (`Bash`, `commandExecution`, `edit`, ...).
    pub tool: String,
    /// One-line description, e.g. the command (`pnpm test`) or `Edit src/main.rs`.
    pub title: String,
    /// More detail (the full command, a reason, a diff), when the agent gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// State of a tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    /// Running (or about to run).
    Running,
    /// Finished.
    Done,
    /// Failed or was refused.
    Failed,
}

/// How a turn ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum TurnOutcome {
    /// The agent finished its answer.
    Completed,
    /// Stopped by the person (interrupt).
    Cancelled,
    /// The agent or the model failed.
    Failed {
        /// Short reason, never transcript text.
        message: String,
    },
}

/// What an adapter reports. The bridge turns these into session state, the transcript the phone
/// shows and (through [`crate::voice`]) the few lines it speaks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    /// The agent is ready; `agent_session_id` is its own id (to resume the session later).
    Ready {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_session_id: Option<String>,
    },
    /// A streamed piece of the agent's answer.
    MessageDelta { text: String },
    /// A complete assistant message (after its deltas, if any).
    Message { text: String },
    /// A tool call started or changed state.
    ToolCall { id: String, title: String, status: ToolStatus },
    /// A tool call waits for [`Decision`].
    Permission(PermissionRequest),
    /// A permission request was answered (here or elsewhere, e.g. in the Desktop UI) or withdrawn.
    PermissionResolved { id: String },
    /// The turn ended.
    TurnEnded(TurnOutcome),
    /// Something went wrong outside a turn (start-up, sign-in). The session goes on.
    Error { message: String },
    /// The agent process or connection is gone; the session has ended.
    Exited { message: String },
}

/// Options for a new session.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SessionOptions {
    /// Working directory (absolute). For Sevi Desktop: the workspace folder.
    pub cwd: PathBuf,
    /// Agent session id to resume (Claude `--resume`, Codex `thread/resume`,
    /// Sevi Desktop conversation id). Ignored by agents that cannot resume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
    /// Model override, passed through as is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}
