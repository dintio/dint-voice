use dint_core::{Dictation, Id, InsertMethod};
use rusqlite::{OptionalExtension, params};

use crate::Store;
use crate::convert::{from_ts, get_id, get_opt_id, key, opt_key, ts};
use crate::{Error, Result};

const COLUMNS: &str =
    "id, created_at, raw_text, final_text, language, target_app, insert_method, duration_ms, model, audio_id";

impl Store {
    pub fn insert_dictation(&self, d: &Dictation) -> Result<()> {
        self.conn.execute(
            &format!("INSERT INTO dictations ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)"),
            params![
                key(d.id),
                ts(d.created_at),
                d.raw_text,
                d.final_text,
                d.language,
                d.target_app,
                d.insert_method.map(InsertMethod::as_str),
                d.duration_ms,
                d.model,
                opt_key(d.audio),
            ],
        )?;
        Ok(())
    }

    /// Replace the final text after cleanup or auto-correction.
    pub fn update_dictation_text(&self, id: Id<Dictation>, final_text: &str) -> Result<()> {
        self.conn
            .execute("UPDATE dictations SET final_text = ?2 WHERE id = ?1", params![key(id), final_text])?;
        Ok(())
    }

    pub fn dictation(&self, id: Id<Dictation>) -> Result<Option<Dictation>> {
        self.conn
            .query_row(&format!("SELECT {COLUMNS} FROM dictations WHERE id = ?1"), [key(id)], read)
            .optional()
            .map_err(Error::from)
    }

    pub fn recent_dictations(&self, limit: u32) -> Result<Vec<Dictation>> {
        let mut stmt = self
            .conn
            .prepare_cached(&format!("SELECT {COLUMNS} FROM dictations ORDER BY created_at DESC LIMIT ?1"))?;
        let rows = stmt.query_map([limit], read)?;
        rows.collect::<rusqlite::Result<_>>().map_err(Error::from)
    }

    pub fn delete_dictation(&self, id: Id<Dictation>) -> Result<()> {
        self.conn.execute("DELETE FROM dictations WHERE id = ?1", [key(id)])?;
        Ok(())
    }
}

fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Dictation> {
    let method: Option<String> = row.get(6)?;
    Ok(Dictation {
        id: get_id(row, 0)?,
        created_at: from_ts(row.get(1)?),
        raw_text: row.get(2)?,
        final_text: row.get(3)?,
        language: row.get(4)?,
        target_app: row.get(5)?,
        insert_method: method.as_deref().and_then(InsertMethod::parse),
        duration_ms: row.get(7)?,
        model: row.get(8)?,
        audio: get_opt_id(row, 9)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn sample(text: &str) -> Dictation {
        Dictation {
            id: Id::new(),
            created_at: dint_core::now(),
            raw_text: text.to_owned(),
            final_text: text.to_owned(),
            language: Some("nl".into()),
            target_app: Some("com.tinyspeck.slackmacgap".into()),
            insert_method: Some(InsertMethod::Accessibility),
            duration_ms: 1200,
            model: Some("nemotron-streaming".into()),
            audio: None,
        }
    }

    #[test]
    fn insert_read_update_delete() {
        let s = Store::open_in_memory().unwrap();
        let d = sample("hallo wereld");
        s.insert_dictation(&d).unwrap();

        let got = s.dictation(d.id).unwrap().unwrap();
        assert_eq!(got.final_text, "hallo wereld");
        assert_eq!(got.insert_method, Some(InsertMethod::Accessibility));
        assert_eq!(ts(got.created_at), ts(d.created_at));

        s.update_dictation_text(d.id, "Hallo wereld.").unwrap();
        assert_eq!(s.dictation(d.id).unwrap().unwrap().final_text, "Hallo wereld.");

        s.delete_dictation(d.id).unwrap();
        assert!(s.dictation(d.id).unwrap().is_none());
    }

    #[test]
    fn recent_is_newest_first() {
        let s = Store::open_in_memory().unwrap();
        let mut a = sample("eerste");
        a.created_at -= time::Duration::seconds(10);
        let b = sample("tweede");
        s.insert_dictation(&a).unwrap();
        s.insert_dictation(&b).unwrap();
        let recent = s.recent_dictations(10).unwrap();
        assert_eq!(recent.iter().map(|d| d.final_text.as_str()).collect::<Vec<_>>(), ["tweede", "eerste"]);
    }
}
