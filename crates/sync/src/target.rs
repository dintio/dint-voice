use serde::{Deserialize, Serialize};

use crate::Result;
use crate::hash::ContentHash;
use crate::policy::SyncItem;

/// Metadata linked to a blob when an upload is committed. Never contains secrets
/// or transcript text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommitMeta {
    pub hash: ContentHash,
    pub size: u64,
    pub item: SyncItem,
    /// Suggested path on the target, e.g. `meetings/2026-12-09/<id>-microphone.ogg`.
    /// `None` = `<hash>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    /// Ids and descriptive fields (meeting id, track, mime type...).
    #[serde(default)]
    pub extra: serde_json::Value,
}

/// A place files are uploaded to: content-addressed, resumable, committed with metadata.
///
/// Protocol per file: `has` (dedupe) → `offset` (create or resume) →
/// `put_chunk`… → `commit`. Implementations must be safe to call again after
/// any failure; the target, not the local queue, is the truth for the offset.
pub trait SyncTarget: Send + Sync {
    /// Stable identifier stored in the queue (e.g. `dir:/…`, `https://…/files/`).
    fn id(&self) -> String;

    /// Whether the complete, verified blob already exists on the target.
    fn has(&self, hash: &ContentHash) -> Result<bool>;

    /// Bytes the target holds for an unfinished upload; creates the upload
    /// (at 0) when it does not exist yet.
    fn offset(&self, hash: &ContentHash, size: u64) -> Result<u64>;

    /// Append `bytes` at `offset`. Returns the new offset. Fails with
    /// [`crate::SyncError::OffsetMismatch`] when the target is elsewhere.
    fn put_chunk(&self, hash: &ContentHash, offset: u64, bytes: &[u8]) -> Result<u64>;

    /// Finish: verify the hash, place the blob and link `meta`. Also called
    /// for blobs that already existed (`has` = true) to link new metadata.
    fn commit(&self, meta: &CommitMeta) -> Result<()>;
}
