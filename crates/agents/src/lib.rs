//! dint-agents: the Agent Bridge. Drives coding agents that run on this machine (Claude Code,
//! Codex, Gemini/ACP, Sevi Desktop) through their own headless protocols, keeps one session
//! model for all of them, and lets a phone work with them by voice in both directions.
//!
//! Layers (see `docs/plan/09-agents.md`):
//!
//! * [`model`]: the common session model (ACP-shaped events, decisions).
//! * [`codec`] + one module per agent ([`claude`], [`codex`], [`acp`], [`sevi`]): sans-I/O
//!   protocol adapters, tested with recorded frames.
//! * [`session`]: runs a codec over a child process (through `dint-exec`) or a loopback WebSocket.
//! * [`bridge`]: all sessions, approvals, transcript, update feed, voice routing, audit log.
//! * [`voice`]: what to speak, spoken commands, system TTS.
//! * [`server`] + [`devices`]: the token-guarded API and web client for the phone.
//! * [`hooks`]: speak when Claude Code / Codex need you, through their own hooks.
//! * [`harness`]: the desktop app's agent-voice hooks (`<app> --agent-hook <agent>`) for Claude
//!   Code, Codex and pi: what to say, and installing/removing the hooks.

pub mod acp;
pub mod bridge;
pub mod claude;
pub mod cli;
pub mod codec;
pub mod codex;
pub mod devices;
pub mod doctor;
mod files;
pub mod harness;
pub mod hooks;
pub mod model;
pub mod server;
pub mod session;
pub mod sevi;
pub mod voice;

pub use bridge::{Bridge, BridgeConfig, BridgeError, RealStarter};
pub use model::{AgentEvent, AgentKind, Decision, PermissionRequest, SessionOptions};
