use dint_core::{Dictation, Id, InsertMethod};
use rusqlite::{OptionalExtension, params};

use crate::Store;
use crate::convert::{from_ts, get_id, get_opt_id, key, opt_key, ts};
use crate::history::TextSource;
use crate::{Error, Result};

const COLUMNS: &str = "id, created_at, raw_text, final_text, language, target_app, insert_method, duration_ms, \
     model, audio_id, voice_mode, engine";

impl Store {
    pub fn insert_dictation(&self, d: &Dictation) -> Result<()> {
        self.conn.execute(
            &format!("INSERT INTO dictations ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)"),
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
                d.voice_mode,
                d.engine,
            ],
        )?;
        Ok(())
    }

    /// Replace the final text (user edit in the history). The previous text is
    /// kept in `text_versions` and the FTS index follows via trigger.
    /// `raw_text` never changes. Fails with [`Error::NotFound`] for an unknown id.
    pub fn update_dictation_text(&self, id: Id<Dictation>, final_text: &str) -> Result<()> {
        self.update_dictation_text_from(id, final_text, TextSource::Edit)
    }

    /// Like [`Store::update_dictation_text`] with an explicit source (LLM rewrite,
    /// re-transcription, sync). The first change also stores the original text.
    /// Writing the current text again is a no-op.
    pub fn update_dictation_text_from(
        &self,
        id: Id<Dictation>,
        final_text: &str,
        source: TextSource,
    ) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let current: Option<String> = tx
            .query_row("SELECT final_text FROM dictations WHERE id = ?1", [key(id)], |r| r.get(0))
            .optional()?;
        let current = current.ok_or(Error::NotFound("dictations"))?;
        if current == final_text {
            return Ok(());
        }
        let now = ts(dint_core::now());
        let has_versions: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM text_versions WHERE dictation_id = ?1)",
            [key(id)],
            |r| r.get(0),
        )?;
        if !has_versions {
            tx.execute(
                "INSERT INTO text_versions (dictation_id, text, source, created_at) VALUES (?1, ?2, 'original', ?3)",
                params![key(id), current, now],
            )?;
        }
        tx.execute(
            "INSERT INTO text_versions (dictation_id, text, source, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![key(id), final_text, source.as_str(), now],
        )?;
        tx.execute(
            "UPDATE dictations SET final_text = ?2, updated_at = ?3 WHERE id = ?1",
            params![key(id), final_text, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Record which voice mode and engine produced a dictation (history filters).
    pub fn set_dictation_meta(
        &self,
        id: Id<Dictation>,
        voice_mode: Option<&str>,
        engine: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE dictations SET voice_mode = ?2, engine = ?3, updated_at = ?4 WHERE id = ?1",
            params![key(id), voice_mode, engine, ts(dint_core::now())],
        )?;
        Ok(())
    }

    /// Voice mode id recorded for a dictation (`None` if unknown or not set).
    pub fn dictation_voice_mode(&self, id: Id<Dictation>) -> Result<Option<String>> {
        let mode: Option<Option<String>> = self
            .conn
            .query_row("SELECT voice_mode FROM dictations WHERE id = ?1", [key(id)], |r| r.get(0))
            .optional()?;
        Ok(mode.flatten())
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

pub(crate) fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Dictation> {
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
        voice_mode: row.get(10)?,
        engine: row.get(11)?,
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
            voice_mode: None,
            engine: None,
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
        assert_eq!(s.dictation_voice_mode(d.id).unwrap(), None);
    }

    #[test]
    fn voice_mode_and_engine_are_stored_with_the_dictation() {
        let s = Store::open_in_memory().unwrap();
        let d = Dictation {
            voice_mode: Some("email".into()),
            engine: Some("io.dint.transcribe-cpp/local".into()),
            ..sample("hallo")
        };
        s.insert_dictation(&d).unwrap();
        assert_eq!(s.dictation_voice_mode(d.id).unwrap().as_deref(), Some("email"));
        let got = s.dictation(d.id).unwrap().unwrap();
        assert_eq!(got.engine.as_deref(), Some("io.dint.transcribe-cpp/local"));
        s.set_dictation_meta(d.id, Some("code"), None).unwrap();
        assert_eq!(s.dictation_voice_mode(d.id).unwrap().as_deref(), Some("code"));
        assert_eq!(s.dictation_voice_mode(Id::new()).unwrap(), None);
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
