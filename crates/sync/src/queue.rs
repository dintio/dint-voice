use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use dint_core::Id;
use dint_store::{Backoff, Store, UploadEntry, UploadStatus};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::hash::{ContentHash, hash_file};
use crate::policy::{SyncItem, SyncPolicy};
use crate::target::{CommitMeta, SyncTarget};
use crate::{Result, SyncError};

/// 8 MiB, the `sync.chunk_bytes` default.
pub const DEFAULT_CHUNK_SIZE: usize = 8 * 1024 * 1024;

/// After this many attempts a transient failure becomes permanent (manual retry in the UI).
pub const DEFAULT_MAX_ATTEMPTS: u32 = 20;

/// Offset corrections (409) tolerated within one attempt before giving up.
const MAX_OFFSET_FIXES: u32 = 3;

/// What `UploadEntry::meta` holds for this crate.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct QueueMeta {
    item: SyncItem,
    #[serde(default)]
    relative_path: Option<String>,
    #[serde(default)]
    extra: serde_json::Value,
}

/// Result of one attempt on one entry.
#[derive(Debug, Clone, PartialEq)]
pub enum UploadOutcome {
    /// All bytes sent and committed. `resumed_from` > 0 when an earlier attempt got that far.
    Uploaded { resumed_from: u64, bytes_sent: u64 },
    /// The target already had the blob: only the metadata was committed.
    Deduplicated,
    /// Transient failure; the entry is due again at `next_attempt_at`.
    Retrying { offset: u64, error: String, next_attempt_at: OffsetDateTime },
    /// Permanent failure (or too many attempts); needs a manual retry.
    Failed { error: String },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunReport {
    pub uploaded: usize,
    pub deduplicated: usize,
    pub retrying: usize,
    pub failed: usize,
    pub bytes_sent: u64,
}

/// Persistent, resumable, deduplicating upload queue on top of the store's
/// `upload_queue` table. One queue per store; entries are per target.
///
/// The queue does no threading or scheduling itself: the host calls
/// [`UploadQueue::run_due`] from a background worker when the network is up
/// (and again after `next_attempt_at`).
pub struct UploadQueue<'s> {
    store: &'s Store,
    policy: SyncPolicy,
    backoff: Backoff,
    chunk_size: usize,
    max_attempts: u32,
}

impl<'s> UploadQueue<'s> {
    pub fn new(store: &'s Store) -> Self {
        Self {
            store,
            policy: SyncPolicy::default(),
            backoff: Backoff::default(),
            chunk_size: DEFAULT_CHUNK_SIZE,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
        }
    }

    /// Policy, backoff and chunk size from the store settings.
    pub fn from_settings(store: &'s Store) -> Result<Self> {
        let chunk = store.get(&dint_store::keys::SYNC_CHUNK_BYTES)?;
        Ok(Self::new(store)
            .with_policy(SyncPolicy::from_store(store)?)
            .with_chunk_size(usize::try_from(chunk).unwrap_or(DEFAULT_CHUNK_SIZE)))
    }

    pub fn with_policy(mut self, policy: SyncPolicy) -> Self {
        self.policy = policy;
        self
    }

    pub fn with_backoff(mut self, backoff: Backoff) -> Self {
        self.backoff = backoff;
        self
    }

    /// Bytes per `put_chunk` (min 1 KiB).
    pub fn with_chunk_size(mut self, bytes: usize) -> Self {
        self.chunk_size = bytes.max(1024);
        self
    }

    pub fn with_max_attempts(mut self, n: u32) -> Self {
        self.max_attempts = n.max(1);
        self
    }

    pub fn policy(&self) -> &SyncPolicy {
        &self.policy
    }

    /// Hash `path` and queue it for `target`. Refused when the policy does not
    /// allow `item`. Deduplicates: the same content for the same target
    /// returns the existing entry (also when already uploaded).
    pub fn enqueue(
        &self,
        path: &Path,
        item: SyncItem,
        target: &dyn SyncTarget,
        relative_path: Option<String>,
        extra: serde_json::Value,
    ) -> Result<UploadEntry> {
        if !self.policy.allows(item) {
            return Err(SyncError::PolicyDenied(item.as_str()));
        }
        let (hash, size) = hash_file(path)?;
        let mut e = UploadEntry::new(path.to_string_lossy(), size, hash.to_hex(), target.id());
        e.meta = serde_json::to_value(QueueMeta { item, relative_path, extra })?;
        Ok(self.store.enqueue_upload(&e)?)
    }

    pub fn entry(&self, id: Id<UploadEntry>) -> Result<Option<UploadEntry>> {
        Ok(self.store.upload(id)?)
    }

    /// Run every entry for `target` that is due at `now` (oldest first).
    pub fn run_due(&self, target: &dyn SyncTarget, now: OffsetDateTime) -> Result<RunReport> {
        let id = target.id();
        let mut report = RunReport::default();
        for e in self.store.due_uploads(now, 1000)?.into_iter().filter(|e| e.target == id) {
            match self.upload_one(target, &e)? {
                UploadOutcome::Uploaded { bytes_sent, .. } => {
                    report.uploaded += 1;
                    report.bytes_sent += bytes_sent;
                }
                UploadOutcome::Deduplicated => report.deduplicated += 1,
                UploadOutcome::Retrying { .. } => report.retrying += 1,
                UploadOutcome::Failed { .. } => report.failed += 1,
            }
        }
        Ok(report)
    }

    /// One attempt for one entry. Store errors bubble up; target and file
    /// errors are recorded on the entry (with backoff) and returned as outcome.
    pub fn upload_one(&self, target: &dyn SyncTarget, e: &UploadEntry) -> Result<UploadOutcome> {
        if matches!(e.status, UploadStatus::Done | UploadStatus::Cancelled) {
            return Ok(UploadOutcome::Deduplicated);
        }
        self.store.begin_upload(e.id)?;
        let attempts = e.attempts + 1;
        let mut offset = e.offset;
        let result = self.attempt(target, e, &mut offset);
        match result {
            Ok(outcome) => {
                self.store.complete_upload(e.id)?;
                Ok(outcome)
            }
            Err(SyncError::Store(err)) => Err(SyncError::Store(err)),
            Err(err) => {
                let msg = err.to_string();
                let permanent = !err.is_transient() || attempts >= self.max_attempts;
                let seed = e.blake3.get(..16).and_then(|h| u64::from_str_radix(h, 16).ok()).unwrap_or(0);
                let next = dint_core::now() + self.backoff.delay(attempts, seed);
                self.store.fail_upload(e.id, &msg, next, permanent)?;
                tracing::warn!(upload = %e.id.uuid(), attempts, offset, permanent, error = %msg, "upload failed");
                Ok(if permanent {
                    UploadOutcome::Failed { error: msg }
                } else {
                    UploadOutcome::Retrying { offset, error: msg, next_attempt_at: next }
                })
            }
        }
    }

    fn attempt(&self, target: &dyn SyncTarget, e: &UploadEntry, offset: &mut u64) -> Result<UploadOutcome> {
        let hash: ContentHash =
            e.blake3.parse().map_err(|_| SyncError::Permanent(format!("bad hash in queue: {}", e.blake3)))?;
        let meta: QueueMeta = serde_json::from_value(e.meta.clone())
            .map_err(|err| SyncError::Permanent(format!("bad queue metadata: {err}")))?;
        let commit = CommitMeta {
            hash,
            size: e.size,
            item: meta.item,
            relative_path: meta.relative_path,
            extra: meta.extra,
        };
        if !self.policy.allows(commit.item) {
            return Err(SyncError::PolicyDenied(commit.item.as_str()));
        }
        if target.has(&hash)? {
            target.commit(&commit)?;
            return Ok(UploadOutcome::Deduplicated);
        }

        let mut file = File::open(&e.path)?;
        if file.metadata()?.len() != e.size {
            return Err(SyncError::Permanent(format!("{} changed since it was queued", e.path)));
        }
        // The target is the truth for the offset (we may have crashed after a
        // chunk was stored but before we saved the new offset, or vice versa).
        *offset = target.offset(&hash, e.size)?;
        if *offset > e.size {
            return Err(SyncError::Permanent(format!("target holds {offset} of {} bytes", e.size)));
        }
        self.store.set_upload_offset(e.id, *offset)?;
        let resumed_from = *offset;
        let mut sent = 0u64;
        let mut fixes = 0;
        let mut buf = vec![0u8; self.chunk_size];
        while *offset < e.size {
            let len = (e.size - *offset).min(buf.len() as u64) as usize;
            file.seek(SeekFrom::Start(*offset))?;
            file.read_exact(&mut buf[..len])?;
            match target.put_chunk(&hash, *offset, &buf[..len]) {
                Ok(next) => {
                    if next <= *offset || next > e.size {
                        return Err(SyncError::Permanent(format!("target returned bad offset {next}")));
                    }
                    sent += next - *offset;
                    *offset = next;
                    self.store.set_upload_offset(e.id, next)?;
                }
                Err(SyncError::OffsetMismatch { expected })
                    if fixes < MAX_OFFSET_FIXES && expected <= e.size =>
                {
                    fixes += 1;
                    *offset = expected;
                    self.store.set_upload_offset(e.id, expected)?;
                }
                Err(err) => return Err(err),
            }
        }
        target.commit(&commit)?;
        Ok(UploadOutcome::Uploaded { resumed_from, bytes_sent: sent })
    }

    /// Manual retry from the UI (also revives permanently failed entries).
    pub fn retry_now(&self, id: Id<UploadEntry>) -> Result<()> {
        Ok(self.store.retry_upload_now(id)?)
    }

    pub fn cancel(&self, id: Id<UploadEntry>) -> Result<()> {
        Ok(self.store.cancel_upload(id)?)
    }

    /// Entries not done or cancelled, for the UI.
    pub fn open(&self) -> Result<Vec<UploadEntry>> {
        Ok(self.store.open_uploads()?)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::fake::FakeTarget;
    use crate::hash::hash_bytes;

    const CHUNK: usize = 1024;

    fn file(dir: &Path, name: &str, len: usize) -> (std::path::PathBuf, Vec<u8>) {
        let data: Vec<u8> = (0..len).map(|i| (i * 7 % 256) as u8).collect();
        let p = dir.join(name);
        std::fs::write(&p, &data).unwrap();
        (p, data)
    }

    fn later() -> OffsetDateTime {
        dint_core::now() + Duration::from_secs(3 * 3600)
    }

    #[test]
    fn interrupted_upload_resumes_at_the_right_offset_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let (path, data) = file(dir.path(), "meeting.ogg", 5 * CHUNK + 300);
        let hash = hash_bytes(&data);
        let target = FakeTarget::new("t");
        let db = dir.path().join("voice.db");

        let id = {
            let store = Store::open(&db).unwrap();
            let q = UploadQueue::new(&store)
                .with_chunk_size(CHUNK)
                .with_policy(SyncPolicy { meeting_audio: true, ..SyncPolicy::default() });
            let e = q
                .enqueue(
                    &path,
                    SyncItem::MeetingAudio,
                    &target,
                    Some("m/a.ogg".into()),
                    serde_json::json!({"m": 1}),
                )
                .unwrap();
            // Connection drops in the middle of the 3rd chunk.
            target.fail_at_bytes(2 * CHUNK as u64 + 500);
            let r = q.run_due(&target, dint_core::now()).unwrap();
            assert_eq!(r.retrying, 1);
            let e = q.entry(e.id).unwrap().unwrap();
            assert_eq!(e.offset, 2 * CHUNK as u64, "progress persisted per chunk");
            assert_eq!(e.status, UploadStatus::Pending);
            assert_eq!(e.attempts, 1);
            assert!(e.last_error.unwrap().contains("connection reset"));
            assert!(e.next_attempt_at > dint_core::now() + Duration::from_secs(50), "backoff stored");
            // Not due yet.
            assert_eq!(q.run_due(&target, dint_core::now()).unwrap(), RunReport::default());
            e.id
        };

        // App restart: new store handle, new queue.
        let store = Store::open(&db).unwrap();
        let q = UploadQueue::new(&store)
            .with_chunk_size(CHUNK)
            .with_policy(SyncPolicy { meeting_audio: true, ..SyncPolicy::default() });
        let e = q.entry(id).unwrap().unwrap();
        let out = q.upload_one(&target, &e).unwrap();
        assert_eq!(
            out,
            UploadOutcome::Uploaded { resumed_from: 2 * CHUNK as u64, bytes_sent: 3 * CHUNK as u64 + 300 }
        );
        let offsets: Vec<u64> = target.chunk_log().iter().map(|c| c.0).collect();
        assert_eq!(offsets, [0, 1024, 2048, 3072, 4096, 5120], "no byte sent twice");
        assert_eq!(target.blob(&hash).unwrap(), data);
        assert_eq!(target.commits()[0].relative_path.as_deref(), Some("m/a.ogg"));
        let e = q.entry(id).unwrap().unwrap();
        assert_eq!((e.status, e.offset), (UploadStatus::Done, e.size));
        assert!(q.open().unwrap().is_empty());
    }

    #[test]
    fn target_ahead_of_local_offset_is_trusted() {
        let dir = tempfile::tempdir().unwrap();
        let (path, data) = file(dir.path(), "a.txt", 3 * CHUNK);
        let store = Store::open_in_memory().unwrap();
        let target = FakeTarget::new("t");
        let q = UploadQueue::new(&store).with_chunk_size(CHUNK);
        let e = q.enqueue(&path, SyncItem::Dictations, &target, None, serde_json::json!({})).unwrap();
        // Crash after the server stored 1.5 chunks but before we saved anything.
        target.append_partial(&hash_bytes(&data), &data[..CHUNK + 512]);
        let out = q.upload_one(&target, &e).unwrap();
        assert_eq!(
            out,
            UploadOutcome::Uploaded { resumed_from: CHUNK as u64 + 512, bytes_sent: CHUNK as u64 + 512 }
        );
        assert_eq!(target.blob(&hash_bytes(&data)).unwrap(), data);
    }

    #[test]
    fn dedupe_policy_offline_and_permanent_failures() {
        let dir = tempfile::tempdir().unwrap();
        let (path, data) = file(dir.path(), "a.txt", 2000);
        let (copy, _) = file(dir.path(), "b.txt", 2000);
        let store = Store::open_in_memory().unwrap();
        let target = FakeTarget::new("t");
        let q = UploadQueue::new(&store).with_chunk_size(CHUNK).with_max_attempts(2);

        // Audio is opt-in.
        assert!(matches!(
            q.enqueue(&path, SyncItem::DictationAudio, &target, None, serde_json::json!({})),
            Err(SyncError::PolicyDenied("dictation_audio"))
        ));

        let a = q.enqueue(&path, SyncItem::Dictations, &target, None, serde_json::json!({})).unwrap();
        let b = q.enqueue(&copy, SyncItem::Dictations, &target, None, serde_json::json!({})).unwrap();
        assert_eq!(a.id, b.id, "same content, same target: one entry");

        target.go_offline(1);
        assert!(matches!(q.upload_one(&target, &a).unwrap(), UploadOutcome::Retrying { offset: 0, .. }));
        let r = q.run_due(&target, later()).unwrap();
        assert_eq!((r.uploaded, r.bytes_sent), (1, 2000));

        // Already on the target (other device uploaded it): only commit metadata.
        let other = FakeTarget::new("t");
        other.append_partial(&hash_bytes(&data), &data);
        other
            .commit(&CommitMeta {
                hash: hash_bytes(&data),
                size: 2000,
                item: SyncItem::Dictations,
                relative_path: None,
                extra: serde_json::json!({}),
            })
            .unwrap();
        let store2 = Store::open_in_memory().unwrap();
        let q2 = UploadQueue::new(&store2);
        let e = q2.enqueue(&path, SyncItem::Dictations, &other, None, serde_json::json!({})).unwrap();
        assert_eq!(q2.upload_one(&other, &e).unwrap(), UploadOutcome::Deduplicated);
        assert_eq!(other.commits().len(), 2);

        // File changed after queueing → permanent; max attempts → permanent.
        let (c, _) = file(dir.path(), "c.txt", 3000);
        let ce = q.enqueue(&c, SyncItem::Dictations, &target, None, serde_json::json!({})).unwrap();
        std::fs::write(&c, b"short").unwrap();
        assert!(matches!(q.upload_one(&target, &ce).unwrap(), UploadOutcome::Failed { .. }));
        assert_eq!(q.entry(ce.id).unwrap().unwrap().status, UploadStatus::Failed);

        let (d, _) = file(dir.path(), "d.txt", 3001);
        let de = q.enqueue(&d, SyncItem::Dictations, &target, None, serde_json::json!({})).unwrap();
        target.go_offline(10);
        assert!(matches!(q.upload_one(&target, &de).unwrap(), UploadOutcome::Retrying { .. }));
        let de = q.entry(de.id).unwrap().unwrap();
        assert!(matches!(q.upload_one(&target, &de).unwrap(), UploadOutcome::Failed { .. }));
        target.go_offline(0);
        q.retry_now(de.id).unwrap();
        assert_eq!(q.run_due(&target, dint_core::now()).unwrap().uploaded, 1);
    }

    #[test]
    fn settings_drive_policy_and_chunk_size() {
        let store = Store::open_in_memory().unwrap();
        store.set(&dint_store::keys::SYNC_ITEMS_DICTATION_AUDIO, &true).unwrap();
        store.set(&dint_store::keys::SYNC_CHUNK_BYTES, &4096).unwrap();
        let q = UploadQueue::from_settings(&store).unwrap();
        assert!(q.policy().allows(SyncItem::DictationAudio));
        assert_eq!(q.chunk_size, 4096);
    }
}
