use dint_core::{DictionaryEntry, Id, InsertMethod, Snippet};
use rusqlite::{OptionalExtension, params};

use crate::Store;
use crate::convert::{from_ts, get_id, key, ts};
use crate::{Error, Result};

impl Store {
    pub fn upsert_dictionary_entry(&self, e: &DictionaryEntry) -> Result<()> {
        self.conn.execute(
            "INSERT INTO dictionary (id, term, variants, learned, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (term) DO UPDATE SET variants = excluded.variants,
                learned = excluded.learned, updated_at = excluded.updated_at",
            params![key(e.id), e.term, serde_json::to_string(&e.variants)?, e.learned, ts(e.updated_at)],
        )?;
        Ok(())
    }

    pub fn dictionary(&self) -> Result<Vec<DictionaryEntry>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT id, term, variants, learned, updated_at FROM dictionary ORDER BY term")?;
        let rows = stmt.query_map([], |r| {
            let variants: String = r.get(2)?;
            Ok(DictionaryEntry {
                id: get_id(r, 0)?,
                term: r.get(1)?,
                variants: serde_json::from_str(&variants).unwrap_or_default(),
                learned: r.get(3)?,
                updated_at: from_ts(r.get(4)?),
            })
        })?;
        rows.collect::<rusqlite::Result<_>>().map_err(Error::from)
    }

    pub fn delete_dictionary_entry(&self, id: Id<DictionaryEntry>) -> Result<()> {
        self.conn.execute("DELETE FROM dictionary WHERE id = ?1", [key(id)])?;
        Ok(())
    }

    pub fn delete_snippet(&self, id: Id<Snippet>) -> Result<()> {
        self.conn.execute("DELETE FROM snippets WHERE id = ?1", [key(id)])?;
        Ok(())
    }

    pub fn upsert_snippet(&self, s: &Snippet) -> Result<()> {
        self.conn.execute(
            "INSERT INTO snippets (id, trigger, expansion, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (trigger) DO UPDATE SET expansion = excluded.expansion, updated_at = excluded.updated_at",
            params![key(s.id), s.trigger, s.expansion, ts(s.updated_at)],
        )?;
        Ok(())
    }

    pub fn snippets(&self) -> Result<Vec<Snippet>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT id, trigger, expansion, updated_at FROM snippets ORDER BY trigger")?;
        let rows = stmt.query_map([], |r| {
            Ok(Snippet {
                id: get_id(r, 0)?,
                trigger: r.get(1)?,
                expansion: r.get(2)?,
                updated_at: from_ts(r.get(3)?),
            })
        })?;
        rows.collect::<rusqlite::Result<_>>().map_err(Error::from)
    }

    /// Remember which insertion method worked (or was chosen) for an app.
    pub fn set_app_insert_method(&self, app: &str, method: InsertMethod) -> Result<()> {
        self.conn.execute(
            "INSERT INTO app_profiles (app, insert_method, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (app) DO UPDATE SET insert_method = excluded.insert_method, updated_at = excluded.updated_at",
            params![app, method.as_str(), ts(dint_core::now())],
        )?;
        Ok(())
    }

    pub fn app_insert_method(&self, app: &str) -> Result<Option<InsertMethod>> {
        let v: Option<Option<String>> = self
            .conn
            .query_row("SELECT insert_method FROM app_profiles WHERE app = ?1", [app], |r| r.get(0))
            .optional()?;
        Ok(v.flatten().as_deref().and_then(InsertMethod::parse))
    }

    /// Per-app opt-in for screen-aware auto-correction (off by default).
    pub fn set_app_screen_fix(&self, app: &str, enabled: bool) -> Result<()> {
        self.conn.execute(
            "INSERT INTO app_profiles (app, screen_fix, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (app) DO UPDATE SET screen_fix = excluded.screen_fix, updated_at = excluded.updated_at",
            params![app, enabled, ts(dint_core::now())],
        )?;
        Ok(())
    }

    pub fn app_screen_fix(&self, app: &str) -> Result<bool> {
        let v: Option<bool> = self
            .conn
            .query_row("SELECT screen_fix FROM app_profiles WHERE app = ?1", [app], |r| r.get(0))
            .optional()?;
        Ok(v.unwrap_or(false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionary_upserts_by_term_case_insensitive() {
        let s = Store::open_in_memory().unwrap();
        let now = dint_core::now();
        s.upsert_dictionary_entry(&DictionaryEntry {
            id: Id::new(),
            term: "Sevi".into(),
            variants: vec!["Sevvy".into()],
            learned: false,
            updated_at: now,
        })
        .unwrap();
        s.upsert_dictionary_entry(&DictionaryEntry {
            id: Id::new(),
            term: "sevi".into(),
            variants: vec!["Sevvy".into(), "Seffie".into()],
            learned: true,
            updated_at: now,
        })
        .unwrap();
        let all = s.dictionary().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].term, "Sevi");
        assert_eq!(all[0].variants, ["Sevvy", "Seffie"]);
        s.delete_dictionary_entry(all[0].id).unwrap();
        assert!(s.dictionary().unwrap().is_empty());
    }

    #[test]
    fn snippets_and_app_profiles() {
        let s = Store::open_in_memory().unwrap();
        s.upsert_snippet(&Snippet {
            id: Id::new(),
            trigger: "mijn adres".into(),
            expansion: "Damrak 1, Amsterdam".into(),
            updated_at: dint_core::now(),
        })
        .unwrap();
        assert_eq!(s.snippets().unwrap()[0].expansion, "Damrak 1, Amsterdam");
        let id = s.snippets().unwrap()[0].id;
        s.delete_snippet(id).unwrap();
        assert!(s.snippets().unwrap().is_empty());

        assert_eq!(s.app_insert_method("com.apple.TextEdit").unwrap(), None);
        assert!(!s.app_screen_fix("com.apple.TextEdit").unwrap());
        s.set_app_screen_fix("com.apple.TextEdit", true).unwrap();
        s.set_app_insert_method("com.apple.TextEdit", InsertMethod::Keystrokes).unwrap();
        assert_eq!(s.app_insert_method("com.apple.TextEdit").unwrap(), Some(InsertMethod::Keystrokes));
        assert!(s.app_screen_fix("com.apple.TextEdit").unwrap());
    }
}
