//! dint-ipc: single-instance lock, control IPC, deep links and the `dint` CLI.
//!
//! * [`InstanceGuard::acquire`] runs before the UI. The first process for a data directory
//!   becomes [`InstanceGuard::Primary`] and serves [`ControlApi`] with [`IpcServer::serve`];
//!   later processes get [`InstanceGuard::Secondary`] and forward to it with [`IpcClient`].
//! * [`protocol`]: newline-delimited JSON-RPC 2.0 ([`ControlRequest`] / [`ControlResponse`]),
//!   including `speak` ([`SpeakRequest`]) for coding-agent hooks that want a line read aloud.
//! * [`links`]: strict `dint://` parser ([`DeepLink`]).
//! * [`cli`]: clap definition and runner for the `dint` binary.
//!
//! No Tauri or UI dependencies: the desktop app, the CLI and a future server reuse this crate.

pub mod api;
pub mod cli;
mod client;
mod deadline;
pub mod instance;
pub mod links;
pub mod protocol;
mod server;
mod wire;

pub use api::{ControlApi, dispatch};
pub use client::{DEFAULT_TIMEOUT, IpcClient, IpcError, MAX_RESPONSE_BYTES};
pub use instance::{Endpoint, InstanceGuard};
pub use links::{DeepLink, LinkError, PairLink, Secret};
pub use protocol::{
    ControlError, ControlRequest, ControlResponse, ControlResult, ErrorKind, ExportFormat, ExportOutcome,
    ItemKind, MAX_SPEAK_CHARS, PROTOCOL_VERSION, RecordMode, SearchHit, SessionState, SpeakRequest,
    StatusInfo, Transcription,
};
pub use server::{IpcServer, ServerConfig, ServerHandle};
