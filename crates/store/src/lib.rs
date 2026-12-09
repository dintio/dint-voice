//! Local storage for Dint Voice.
//!
//! * One SQLite database per user profile (WAL mode, foreign keys on).
//! * Audio files live next to it under `audio/`, referenced by relative path.
//! * Full-text search via FTS5 with diacritics folded (Dutch and English).
//!
//! The store is synchronous and cheap to call; the app runs it on a
//! background executor. Open one [`Store`] for writing and as many
//! [`Store::open_read_only`] handles as needed for UI queries.

mod convert;
mod dictations;
mod error;
mod history;
mod jobs;
mod meetings;
pub use meetings::speaker_order;
mod paths;
mod recordings;
mod search;
mod settings;
mod uploads;
mod vocabulary;
mod voice_modes;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};

use rusqlite::{Connection, OpenFlags};
use rusqlite_migration::{M, Migrations};

pub use error::{Error, Result};
pub use history::{HistoryFilter, HistoryItem, HistoryPage, TextSource, TextVersion};
pub use jobs::{Backoff, Job, JobKind, JobStatus};
pub use paths::DataDirs;
pub use recordings::{
    Recording, RecordingKind, RecordingState, RecordingTrack, StartOutcome, StopReason, TrackEvent,
    TrackEventKind, TrackKind, TrackStatus, VideoContainer, VideoFile,
};
pub use settings::keys;
pub use settings::{AnySettingKey, Scope, SettingKey, SettingsChanged, StoredSetting, looks_like_secret};
pub use uploads::{UploadEntry, UploadStatus};
pub use voice_modes::StoredVoiceMode;

const MIGRATIONS: &[M<'static>] = &[
    M::up(include_str!("../migrations/0001_initial.sql")),
    M::up(include_str!("../migrations/0002_recordings_jobs_modes_sync.sql")),
];

type WatcherList = Mutex<Vec<mpsc::Sender<SettingsChanged>>>;
type Watchers = Arc<WatcherList>;

pub struct Store {
    conn: Connection,
    /// Receivers of [`SettingsChanged`] (see [`Store::subscribe_settings`]),
    /// shared by every handle on the same database file.
    watchers: Watchers,
}

/// Watcher list per database file, so a write through one handle (e.g. the
/// sync worker's) reaches subscribers of another (the app's).
fn shared_watchers(path: &Path) -> Watchers {
    static ALL: OnceLock<Mutex<HashMap<PathBuf, Weak<WatcherList>>>> = OnceLock::new();
    let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut all = ALL.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|_, w| w.strong_count() > 0);
    if let Some(w) = all.get(&key).and_then(Weak::upgrade) {
        return w;
    }
    let w = Watchers::default();
    all.insert(key, Arc::downgrade(&w));
    w
}

impl Store {
    /// Open (and migrate) the database at `path`.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut conn = Connection::open(path)?;
        configure(&conn)?;
        migrations().to_latest(&mut conn)?;
        tracing::debug!(path = %path.display(), "store opened");
        Ok(Self { conn, watchers: shared_watchers(path) })
    }

    /// Read-only handle for UI queries while another handle writes.
    pub fn open_read_only(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        Ok(Self { conn, watchers: shared_watchers(path) })
    }

    /// In-memory database, for tests and previews.
    pub fn open_in_memory() -> Result<Self> {
        let mut conn = Connection::open_in_memory()?;
        configure(&conn)?;
        migrations().to_latest(&mut conn)?;
        Ok(Self { conn, watchers: Watchers::default() })
    }

    /// Crash recovery. Call once at startup, before any recording starts:
    /// * meetings still `recording` → `interrupted`;
    /// * recordings in an active state → `interrupted`, each with a queued
    ///   `recover` job (file repair) in `processing_jobs`;
    /// * jobs that were `running` → back to `queued`;
    /// * uploads that were `uploading` stay due and resume at their stored offset.
    ///
    /// Returns the number of interrupted meetings plus recordings.
    pub fn recover_interrupted(&self) -> Result<usize> {
        let now = dint_core::now();
        let tx = self.conn.unchecked_transaction()?;
        let meetings = tx.execute(
            "UPDATE meetings SET status = 'interrupted', updated_at = ?1 WHERE status IN ('recording', 'processing')",
            [convert::ts(now)],
        )?;
        let ids: Vec<dint_core::Id<Recording>> = {
            let mut stmt = tx.prepare(
                "SELECT id FROM recordings WHERE state IN ('arming', 'recording', 'paused', 'finalizing')",
            )?;
            stmt.query_map([], |r| convert::get_id(r, 0))?.collect::<rusqlite::Result<_>>()?
        };
        tx.execute(
            "UPDATE recordings SET state = 'interrupted', ended_at = COALESCE(ended_at, ?1), updated_at = ?1
             WHERE state IN ('arming', 'recording', 'paused', 'finalizing')",
            [convert::ts(now)],
        )?;
        tx.execute(
            "UPDATE processing_jobs SET status = 'queued', updated_at = ?1 WHERE status = 'running'",
            [convert::ts(now)],
        )?;
        tx.commit()?;
        for id in &ids {
            self.enqueue_job(&Job::new(JobKind::Recover, Some(id.uuid()), serde_json::json!({})))?;
        }
        let n = meetings + ids.len();
        if n > 0 {
            tracing::warn!(meetings, recordings = ids.len(), "marked interrupted sessions");
        }
        Ok(n)
    }

    pub fn schema_version(&self) -> Result<usize> {
        let v: usize = self.conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        Ok(v)
    }
}

fn configure(conn: &Connection) -> Result<()> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "busy_timeout", 5000)?;
    Ok(())
}

fn migrations() -> Migrations<'static> {
    Migrations::from_slice(MIGRATIONS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_are_valid() {
        migrations().validate().unwrap();
    }

    #[test]
    fn upgrades_v1_database_with_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voice.db");
        {
            let mut conn = Connection::open(&path).unwrap();
            Migrations::from_slice(&MIGRATIONS[..1]).to_latest(&mut conn).unwrap();
            conn.execute(
                "INSERT INTO dictations (id, created_at, raw_text, final_text) VALUES (?1, 1, 'hoi', 'hoi')",
                [uuid::Uuid::now_v7().as_bytes().as_slice()],
            )
            .unwrap();
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(s.schema_version().unwrap(), 2);
        let page = s.history_page(&HistoryFilter::default()).unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].voice_mode, None);
        assert_eq!(s.search("hoi", 5).unwrap().len(), 1);
    }

    #[test]
    fn opens_on_disk_and_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/voice.db");
        {
            let s = Store::open(&path).unwrap();
            assert_eq!(s.schema_version().unwrap(), MIGRATIONS.len());
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(s.schema_version().unwrap(), MIGRATIONS.len());
        let ro = Store::open_read_only(&path).unwrap();
        assert!(ro.recent_dictations(10).unwrap().is_empty());
    }
}
