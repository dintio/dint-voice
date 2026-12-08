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
mod meetings;
mod paths;
mod search;
mod settings;
mod vocabulary;

use std::path::Path;

use rusqlite::{Connection, OpenFlags};
use rusqlite_migration::{M, Migrations};

pub use error::{Error, Result};
pub use paths::DataDirs;

const MIGRATIONS: &[M<'static>] = &[M::up(include_str!("../migrations/0001_initial.sql"))];

pub struct Store {
    conn: Connection,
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
        Ok(Self { conn })
    }

    /// Read-only handle for UI queries while another handle writes.
    pub fn open_read_only(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        Ok(Self { conn })
    }

    /// In-memory database, for tests and previews.
    pub fn open_in_memory() -> Result<Self> {
        let mut conn = Connection::open_in_memory()?;
        configure(&conn)?;
        migrations().to_latest(&mut conn)?;
        Ok(Self { conn })
    }

    /// Mark meetings that were still recording when the app died.
    /// Call once at startup, before any recording starts.
    pub fn recover_interrupted(&self) -> Result<usize> {
        let n = self.conn.execute(
            "UPDATE meetings SET status = 'interrupted', updated_at = ?1 WHERE status = 'recording'",
            [convert::ts(dint_core::now())],
        )?;
        if n > 0 {
            tracing::warn!(count = n, "marked interrupted meetings");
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
