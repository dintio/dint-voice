//! Sync for Dint Voice (03-tauri-network § Upload, 06-voice § Centrale sync).
//!
//! * [`UploadQueue`]: persistent (SQLite `upload_queue` via `dint-store`),
//!   content-addressed (BLAKE3), deduplicated, resumable chunked uploads with
//!   retry and backoff. Survives restarts: an interrupted upload continues at
//!   the offset the target confirms.
//! * [`SyncTarget`]: where files go. [`HttpTarget`] (tus-like HEAD/POST/PATCH
//!   over HTTPS, `reqwest` blocking), [`DirTarget`] (a folder kept in sync by
//!   Nextcloud/Dropbox/iCloud), [`FakeTarget`] (tests, failure injection).
//! * [`SyncPolicy`]: what syncs by default (text yes, audio opt-in, secrets never).
//! * [`merge`]: last-writer-wins for settings and modes, union merge for vocabulary.
//!
//! Nothing here uploads anything unless the host configured a target.

mod dir;
mod error;
mod fake;
mod hash;
mod http;
pub mod merge;
mod policy;
mod queue;
mod target;

pub use dir::DirTarget;
pub use error::{Result, SyncError};
pub use fake::FakeTarget;
pub use hash::{ContentHash, hash_bytes, hash_file};
pub use http::HttpTarget;
pub use policy::{SyncItem, SyncPolicy};
pub use queue::{DEFAULT_CHUNK_SIZE, RunReport, UploadOutcome, UploadQueue};
pub use target::{CommitMeta, SyncTarget};
