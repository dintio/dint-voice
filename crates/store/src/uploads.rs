//! Persistent upload queue (`upload_queue`) for resumable uploads to a sync
//! target. Driven by `dint-sync`; survives restarts and crashes.

use dint_core::Id;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::Store;
use crate::convert::{from_ts, get_id, key, row_enum, text_enum, ts};
use crate::{Error, Result};

text_enum! {
    pub enum UploadStatus {
        Pending = "pending",
        Uploading = "uploading",
        Done = "done",
        Failed = "failed",
        Cancelled = "cancelled",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UploadEntry {
    pub id: Id<UploadEntry>,
    /// Absolute path of the local file.
    pub path: String,
    pub size: u64,
    /// Hex BLAKE3 of the whole file (content address, dedupe key).
    pub blake3: String,
    pub sha256: Option<String>,
    /// Target identifier (e.g. `dir:/…/Nextcloud/Dint`, `https://server/files/`).
    pub target: String,
    /// Bytes confirmed by the target.
    pub offset: u64,
    pub status: UploadStatus,
    pub attempts: u32,
    pub next_attempt_at: OffsetDateTime,
    pub last_error: Option<String>,
    /// Commit metadata (meeting id, track, mime...), never secrets.
    pub meta: serde_json::Value,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

impl UploadEntry {
    pub fn new(
        path: impl Into<String>,
        size: u64,
        blake3: impl Into<String>,
        target: impl Into<String>,
    ) -> Self {
        let now = dint_core::now();
        Self {
            id: Id::new(),
            path: path.into(),
            size,
            blake3: blake3.into(),
            sha256: None,
            target: target.into(),
            offset: 0,
            status: UploadStatus::Pending,
            attempts: 0,
            next_attempt_at: now,
            last_error: None,
            meta: serde_json::json!({}),
            created_at: now,
            updated_at: now,
        }
    }
}

const COLUMNS: &str = "id, path, size, blake3, sha256, target, upload_offset, status, attempts, next_attempt_at, \
     last_error, meta, created_at, updated_at";

impl Store {
    /// Add a file to the queue. Deduplicates on `(target, blake3)`: if the same
    /// content is already queued (or done) for this target, the existing entry
    /// is returned and nothing is inserted.
    pub fn enqueue_upload(&self, e: &UploadEntry) -> Result<UploadEntry> {
        if let Some(existing) = self.upload_by_hash(&e.target, &e.blake3)? {
            return Ok(existing);
        }
        self.conn.execute(
            &format!(
                "INSERT INTO upload_queue ({COLUMNS})
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)"
            ),
            params![
                key(e.id),
                e.path,
                e.size as i64,
                e.blake3,
                e.sha256,
                e.target,
                e.offset as i64,
                e.status.as_str(),
                e.attempts,
                ts(e.next_attempt_at),
                e.last_error,
                serde_json::to_string(&e.meta)?,
                ts(e.created_at),
                ts(e.updated_at),
            ],
        )?;
        Ok(e.clone())
    }

    pub fn upload(&self, id: Id<UploadEntry>) -> Result<Option<UploadEntry>> {
        self.conn
            .query_row(&format!("SELECT {COLUMNS} FROM upload_queue WHERE id = ?1"), [key(id)], read)
            .optional()
            .map_err(Error::from)
    }

    pub fn upload_by_hash(&self, target: &str, blake3: &str) -> Result<Option<UploadEntry>> {
        self.conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM upload_queue WHERE target = ?1 AND blake3 = ?2"),
                params![target, blake3],
                read,
            )
            .optional()
            .map_err(Error::from)
    }

    /// Pending (or interrupted `uploading`) entries due at `now`, oldest first.
    pub fn due_uploads(&self, now: OffsetDateTime, limit: u32) -> Result<Vec<UploadEntry>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM upload_queue WHERE status IN ('pending', 'uploading')
             AND next_attempt_at <= ?1 ORDER BY next_attempt_at, created_at LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![ts(now), limit], read)?;
        rows.collect::<rusqlite::Result<_>>().map_err(Error::from)
    }

    /// All entries not yet done or cancelled (for the UI).
    pub fn open_uploads(&self) -> Result<Vec<UploadEntry>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM upload_queue WHERE status IN ('pending', 'uploading', 'failed')
             ORDER BY created_at"
        ))?;
        let rows = stmt.query_map([], read)?;
        rows.collect::<rusqlite::Result<_>>().map_err(Error::from)
    }

    /// Mark as uploading (attempts + 1).
    pub fn begin_upload(&self, id: Id<UploadEntry>) -> Result<()> {
        self.conn.execute(
            "UPDATE upload_queue SET status = 'uploading', attempts = attempts + 1, updated_at = ?2 WHERE id = ?1",
            params![key(id), ts(dint_core::now())],
        )?;
        Ok(())
    }

    /// Persist progress after each confirmed chunk.
    pub fn set_upload_offset(&self, id: Id<UploadEntry>, offset: u64) -> Result<()> {
        self.conn.execute(
            "UPDATE upload_queue SET upload_offset = ?2, updated_at = ?3 WHERE id = ?1",
            params![key(id), offset as i64, ts(dint_core::now())],
        )?;
        Ok(())
    }

    pub fn complete_upload(&self, id: Id<UploadEntry>) -> Result<()> {
        self.conn.execute(
            "UPDATE upload_queue SET status = 'done', upload_offset = size, last_error = NULL, updated_at = ?2
             WHERE id = ?1",
            params![key(id), ts(dint_core::now())],
        )?;
        Ok(())
    }

    /// Record a failure: back to `pending` at `next_attempt_at`, or `failed` when `permanent`.
    pub fn fail_upload(
        &self,
        id: Id<UploadEntry>,
        error: &str,
        next_attempt_at: OffsetDateTime,
        permanent: bool,
    ) -> Result<()> {
        let status = if permanent { UploadStatus::Failed } else { UploadStatus::Pending };
        self.conn.execute(
            "UPDATE upload_queue SET status = ?2, last_error = ?3, next_attempt_at = ?4, updated_at = ?5
             WHERE id = ?1",
            params![key(id), status.as_str(), error, ts(next_attempt_at), ts(dint_core::now())],
        )?;
        Ok(())
    }

    /// Make a pending or failed upload due now.
    pub fn retry_upload_now(&self, id: Id<UploadEntry>) -> Result<()> {
        let now = ts(dint_core::now());
        self.conn.execute(
            "UPDATE upload_queue SET status = 'pending', next_attempt_at = ?2, updated_at = ?2
             WHERE id = ?1 AND status IN ('pending', 'failed')",
            params![key(id), now],
        )?;
        Ok(())
    }

    pub fn cancel_upload(&self, id: Id<UploadEntry>) -> Result<()> {
        self.conn.execute(
            "UPDATE upload_queue SET status = 'cancelled', updated_at = ?2 WHERE id = ?1 AND status != 'done'",
            params![key(id), ts(dint_core::now())],
        )?;
        Ok(())
    }
}

fn read(r: &rusqlite::Row<'_>) -> rusqlite::Result<UploadEntry> {
    let meta: String = r.get(11)?;
    Ok(UploadEntry {
        id: get_id(r, 0)?,
        path: r.get(1)?,
        size: r.get::<_, i64>(2)? as u64,
        blake3: r.get(3)?,
        sha256: r.get(4)?,
        target: r.get(5)?,
        offset: r.get::<_, i64>(6)? as u64,
        status: row_enum(r, 7, "upload_queue.status", UploadStatus::parse)?,
        attempts: r.get(8)?,
        next_attempt_at: from_ts(r.get(9)?),
        last_error: r.get(10)?,
        meta: serde_json::from_str(&meta).unwrap_or(serde_json::Value::Null),
        created_at: from_ts(r.get(12)?),
        updated_at: from_ts(r.get(13)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_dedupe_progress_and_retry() {
        let s = Store::open_in_memory().unwrap();
        let e = UploadEntry::new("/tmp/a.wav", 100, "hash-a", "dir:/x");
        let got = s.enqueue_upload(&e).unwrap();
        assert_eq!(got.id, e.id);
        let dup = UploadEntry::new("/tmp/copy-of-a.wav", 100, "hash-a", "dir:/x");
        assert_eq!(s.enqueue_upload(&dup).unwrap().id, e.id, "same content, same target");
        let other_target = UploadEntry::new("/tmp/a.wav", 100, "hash-a", "https://srv");
        assert_eq!(s.enqueue_upload(&other_target).unwrap().id, other_target.id);

        let now = dint_core::now();
        assert_eq!(s.due_uploads(now, 10).unwrap().len(), 2);
        s.begin_upload(e.id).unwrap();
        s.set_upload_offset(e.id, 40).unwrap();
        s.fail_upload(e.id, "connection reset", now + time::Duration::minutes(1), false).unwrap();
        let row = s.upload(e.id).unwrap().unwrap();
        assert_eq!((row.offset, row.status, row.attempts), (40, UploadStatus::Pending, 1));
        assert_eq!(s.due_uploads(now, 10).unwrap().len(), 1, "backing off");
        s.retry_upload_now(e.id).unwrap();
        assert_eq!(s.due_uploads(dint_core::now(), 10).unwrap().len(), 2);

        s.complete_upload(e.id).unwrap();
        let row = s.upload(e.id).unwrap().unwrap();
        assert_eq!((row.offset, row.status), (100, UploadStatus::Done));
        assert_eq!(s.open_uploads().unwrap().len(), 1);
        s.cancel_upload(other_target.id).unwrap();
        assert!(s.open_uploads().unwrap().is_empty());
    }
}
