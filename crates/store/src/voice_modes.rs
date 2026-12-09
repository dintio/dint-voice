//! Storage for voice modes. The mode document itself (`config`, JSON) is
//! owned by `dint-modes`; the store only keeps it with a name, order and
//! a tombstone for sync.

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::Store;
use crate::convert::{from_ts, ts};
use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredVoiceMode {
    /// Stable id, e.g. `email`.
    pub id: String,
    pub name: String,
    /// Serialized mode (JSON).
    pub config: serde_json::Value,
    pub builtin: bool,
    /// Order in pickers.
    pub position: i64,
    pub updated_at: OffsetDateTime,
    /// Tombstone: deleted modes stay as a row so deletion syncs.
    pub deleted_at: Option<OffsetDateTime>,
}

const COLUMNS: &str = "id, name, config, builtin, position, updated_at, deleted_at";

impl Store {
    /// Insert or replace a mode (clears a tombstone).
    pub fn upsert_voice_mode(&self, m: &StoredVoiceMode) -> Result<()> {
        self.conn.execute(
            &format!(
                "INSERT INTO voice_modes ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (id) DO UPDATE SET name = excluded.name, config = excluded.config,
                    builtin = excluded.builtin, position = excluded.position,
                    updated_at = excluded.updated_at, deleted_at = excluded.deleted_at"
            ),
            params![
                m.id,
                m.name,
                serde_json::to_string(&m.config)?,
                m.builtin,
                m.position,
                ts(m.updated_at),
                m.deleted_at.map(ts),
            ],
        )?;
        Ok(())
    }

    /// Apply a synced mode only if it is newer than the local row (last-writer-wins).
    pub fn merge_voice_mode(&self, m: &StoredVoiceMode) -> Result<bool> {
        let local: Option<i64> = self
            .conn
            .query_row("SELECT updated_at FROM voice_modes WHERE id = ?1", [&m.id], |r| r.get(0))
            .optional()?;
        if local.is_some_and(|t| t >= ts(m.updated_at)) {
            return Ok(false);
        }
        self.upsert_voice_mode(m)?;
        Ok(true)
    }

    pub fn voice_mode(&self, id: &str) -> Result<Option<StoredVoiceMode>> {
        self.conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM voice_modes WHERE id = ?1 AND deleted_at IS NULL"),
                [id],
                read,
            )
            .optional()
            .map_err(Error::from)
    }

    /// Live (not deleted) modes in picker order.
    pub fn voice_modes(&self) -> Result<Vec<StoredVoiceMode>> {
        self.voice_modes_where("deleted_at IS NULL")
    }

    /// All rows including tombstones (for sync).
    pub fn voice_modes_with_tombstones(&self) -> Result<Vec<StoredVoiceMode>> {
        self.voice_modes_where("1 = 1")
    }

    fn voice_modes_where(&self, cond: &str) -> Result<Vec<StoredVoiceMode>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM voice_modes WHERE {cond} ORDER BY position, id"
        ))?;
        let rows = stmt.query_map([], read)?;
        rows.collect::<rusqlite::Result<_>>().map_err(Error::from)
    }

    /// Soft-delete (tombstone). Returns false if no live mode had this id.
    pub fn delete_voice_mode(&self, id: &str) -> Result<bool> {
        let now = ts(dint_core::now());
        let n = self.conn.execute(
            "UPDATE voice_modes SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, now],
        )?;
        Ok(n > 0)
    }
}

fn read(r: &rusqlite::Row<'_>) -> rusqlite::Result<StoredVoiceMode> {
    let config: String = r.get(2)?;
    Ok(StoredVoiceMode {
        id: r.get(0)?,
        name: r.get(1)?,
        config: serde_json::from_str(&config).unwrap_or(serde_json::Value::Null),
        builtin: r.get(3)?,
        position: r.get(4)?,
        updated_at: from_ts(r.get(5)?),
        deleted_at: r.get::<_, Option<i64>>(6)?.map(from_ts),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(id: &str, pos: i64) -> StoredVoiceMode {
        StoredVoiceMode {
            id: id.into(),
            name: id.to_uppercase(),
            config: serde_json::json!({ "id": id, "insert": "after_release" }),
            builtin: false,
            position: pos,
            updated_at: dint_core::now(),
            deleted_at: None,
        }
    }

    #[test]
    fn crud_order_tombstones_and_merge() {
        let s = Store::open_in_memory().unwrap();
        s.upsert_voice_mode(&mode("email", 2)).unwrap();
        s.upsert_voice_mode(&mode("code", 1)).unwrap();
        assert_eq!(
            s.voice_modes().unwrap().iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["code", "email"]
        );
        assert_eq!(s.voice_mode("email").unwrap().unwrap().config["insert"], "after_release");

        assert!(s.delete_voice_mode("code").unwrap());
        assert!(!s.delete_voice_mode("code").unwrap());
        assert!(s.voice_mode("code").unwrap().is_none());
        assert_eq!(s.voice_modes().unwrap().len(), 1);
        assert_eq!(s.voice_modes_with_tombstones().unwrap().len(), 2);

        let mut older = mode("email", 0);
        older.name = "Old".into();
        older.updated_at -= time::Duration::hours(1);
        assert!(!s.merge_voice_mode(&older).unwrap());
        let mut newer = older.clone();
        newer.updated_at = dint_core::now() + time::Duration::hours(1);
        assert!(s.merge_voice_mode(&newer).unwrap());
        assert_eq!(s.voice_mode("email").unwrap().unwrap().name, "Old");
    }
}
