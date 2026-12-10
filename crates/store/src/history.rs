//! Dictation history: filtered, paged listing and the edit history of
//! `final_text` (`text_versions`).

use dint_core::{Dictation, Id};
use rusqlite::params_from_iter;
use rusqlite::types::Value;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::Store;
use crate::convert::{from_ts, key, text_enum, ts};
use crate::search::to_fts_query;
use crate::{Error, Result};

text_enum! {
    /// Where a version of the text came from.
    pub enum TextSource {
        /// Text as first inserted (recorded on the first edit).
        Original = "original",
        /// Edited by the user in the history.
        Edit = "edit",
        /// Rewritten by an LLM step.
        Llm = "llm",
        /// New transcription with another model/engine/language.
        Retranscribe = "retranscribe",
        /// Losing side of a sync conflict.
        Sync = "sync",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextVersion {
    pub seq: i64,
    pub dictation: Id<Dictation>,
    pub text: String,
    pub source: TextSource,
    pub created_at: OffsetDateTime,
}

/// Filter for [`Store::history_page`]. All fields are optional and combined with AND.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryFilter {
    /// Full-text search (diacritics folded, last term prefix-matched).
    pub search: Option<String>,
    /// Voice mode id, e.g. `email`.
    pub voice_mode: Option<String>,
    /// Target app id (bundle id / exe / desktop file).
    pub app: Option<String>,
    pub language: Option<String>,
    /// Inclusive lower bound on `created_at`.
    pub from: Option<OffsetDateTime>,
    /// Exclusive upper bound on `created_at`.
    pub to: Option<OffsetDateTime>,
    /// Page size; 0 means 50.
    pub limit: u32,
    pub offset: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryItem {
    pub dictation: Dictation,
    pub voice_mode: Option<String>,
    pub engine: Option<String>,
    /// Highlighted snippet when the filter had a search term.
    pub snippet: Option<String>,
    /// Number of stored earlier versions.
    pub versions: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryPage {
    /// Newest first.
    pub items: Vec<HistoryItem>,
    /// Total matching rows (for "n results").
    pub total: u64,
    /// Offset of the next page, `None` at the end.
    pub next_offset: Option<u32>,
}

impl Store {
    /// One page of dictation history, newest first.
    pub fn history_page(&self, f: &HistoryFilter) -> Result<HistoryPage> {
        let limit = if f.limit == 0 { 50 } else { f.limit.min(500) };
        let fts = f.search.as_deref().and_then(to_fts_query);
        let mut conds: Vec<String> = Vec::new();
        let mut args: Vec<Value> = Vec::new();
        let mut from = String::from("dictations d");
        let snippet = if let Some(q) = &fts {
            from.push_str(" JOIN dictations_fts ON dictations_fts.rowid = d.seq");
            args.push(Value::Text(q.clone()));
            conds.push(format!("dictations_fts MATCH ?{}", args.len()));
            "snippet(dictations_fts, 0, '[', ']', '…', 12)"
        } else {
            "NULL"
        };
        let mut add = |cond: &str, v: Value| {
            args.push(v);
            conds.push(cond.replace('?', &format!("?{}", args.len())));
        };
        if let Some(m) = &f.voice_mode {
            add("d.voice_mode = ?", Value::Text(m.clone()));
        }
        if let Some(a) = &f.app {
            add("d.target_app = ?", Value::Text(a.clone()));
        }
        if let Some(l) = &f.language {
            add("d.language = ?", Value::Text(l.clone()));
        }
        if let Some(t) = f.from {
            add("d.created_at >= ?", Value::Integer(ts(t)));
        }
        if let Some(t) = f.to {
            add("d.created_at < ?", Value::Integer(ts(t)));
        }
        let where_ = if conds.is_empty() { String::new() } else { format!("WHERE {}", conds.join(" AND ")) };

        let total: i64 = self.conn.query_row(
            &format!("SELECT COUNT(*) FROM {from} {where_}"),
            params_from_iter(args.iter()),
            |r| r.get(0),
        )?;

        let n = args.len();
        args.push(Value::Integer(i64::from(limit)));
        args.push(Value::Integer(i64::from(f.offset)));
        let sql = format!(
            "SELECT d.id, d.created_at, d.raw_text, d.final_text, d.language, d.target_app, d.insert_method,
                    d.duration_ms, d.model, d.audio_id, d.voice_mode, d.engine, {snippet},
                    (SELECT COUNT(*) FROM text_versions v WHERE v.dictation_id = d.id)
             FROM {from} {where_} ORDER BY d.created_at DESC, d.seq DESC LIMIT ?{} OFFSET ?{}",
            n + 1,
            n + 2
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(args.iter()), |r| {
            Ok(HistoryItem {
                dictation: crate::dictations::read(r)?,
                voice_mode: r.get(10)?,
                engine: r.get(11)?,
                snippet: r.get(12)?,
                versions: r.get(13)?,
            })
        })?;
        let items: Vec<HistoryItem> = rows.collect::<rusqlite::Result<_>>()?;
        let end = u64::from(f.offset) + items.len() as u64;
        let next_offset = (end < total as u64).then_some(end as u32);
        Ok(HistoryPage { items, total: total as u64, next_offset })
    }

    /// Earlier versions of a dictation's text, oldest first.
    pub fn text_versions(&self, id: Id<Dictation>) -> Result<Vec<TextVersion>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT seq, dictation_id, text, source, created_at FROM text_versions
             WHERE dictation_id = ?1 ORDER BY seq",
        )?;
        let rows = stmt.query_map([key(id)], |r| {
            Ok(TextVersion {
                seq: r.get(0)?,
                dictation: crate::convert::get_id(r, 1)?,
                text: r.get(2)?,
                source: crate::convert::row_enum(r, 3, "text_versions.source", TextSource::parse)?,
                created_at: from_ts(r.get(4)?),
            })
        })?;
        rows.collect::<rusqlite::Result<_>>().map_err(Error::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dint_core::InsertMethod;

    fn d(text: &str, app: &str, lang: &str, minutes_ago: i64) -> Dictation {
        Dictation {
            id: Id::new(),
            created_at: dint_core::now() - time::Duration::minutes(minutes_ago),
            raw_text: text.into(),
            final_text: text.into(),
            language: Some(lang.into()),
            target_app: Some(app.into()),
            insert_method: Some(InsertMethod::Accessibility),
            duration_ms: 1000,
            model: None,
            audio: None,
            voice_mode: None,
            engine: None,
        }
    }

    #[test]
    fn filters_pages_and_search() {
        let s = Store::open_in_memory().unwrap();
        let mail = d("Beste Jan, de offerte volgt morgen.", "com.apple.mail", "nl", 30);
        let slack = d("offerte is verstuurd", "com.tinyspeck.slackmacgap", "nl", 20);
        let code = d("fn main open haakje", "com.microsoft.VSCode", "en", 10);
        let old = d("oude notitie", "com.apple.Notes", "nl", 60 * 24 * 10);
        for x in [&mail, &slack, &code, &old] {
            s.insert_dictation(x).unwrap();
        }
        s.set_dictation_meta(mail.id, Some("email"), Some("io.dint.transcribe-cpp/local")).unwrap();
        s.set_dictation_meta(code.id, Some("code"), None).unwrap();

        let all = s.history_page(&HistoryFilter::default()).unwrap();
        assert_eq!(all.total, 4);
        assert_eq!(all.items[0].dictation.id, code.id, "newest first");
        assert_eq!(all.items[0].voice_mode.as_deref(), Some("code"));
        assert!(all.next_offset.is_none());

        let by_mode =
            s.history_page(&HistoryFilter { voice_mode: Some("email".into()), ..Default::default() });
        let by_mode = by_mode.unwrap();
        assert_eq!(by_mode.items.len(), 1);
        assert_eq!(by_mode.items[0].engine.as_deref(), Some("io.dint.transcribe-cpp/local"));

        let by_app = HistoryFilter { app: Some("com.microsoft.VSCode".into()), ..Default::default() };
        assert_eq!(s.history_page(&by_app).unwrap().items[0].dictation.id, code.id);

        let en = HistoryFilter { language: Some("en".into()), ..Default::default() };
        assert_eq!(s.history_page(&en).unwrap().total, 1);

        let recent =
            HistoryFilter { from: Some(dint_core::now() - time::Duration::days(1)), ..Default::default() };
        assert_eq!(s.history_page(&recent).unwrap().total, 3);
        let range = HistoryFilter {
            from: Some(dint_core::now() - time::Duration::minutes(25)),
            to: Some(dint_core::now() - time::Duration::minutes(15)),
            ..Default::default()
        };
        assert_eq!(s.history_page(&range).unwrap().items[0].dictation.id, slack.id);

        let search = HistoryFilter { search: Some("offer".into()), ..Default::default() };
        let page = s.history_page(&search).unwrap();
        assert_eq!(page.total, 2);
        assert!(page.items.iter().all(|i| i.snippet.as_deref().unwrap().contains("[offerte]")));

        let combined = HistoryFilter {
            search: Some("offerte".into()),
            app: Some("com.apple.mail".into()),
            ..Default::default()
        };
        assert_eq!(s.history_page(&combined).unwrap().items[0].dictation.id, mail.id);

        let p1 = s.history_page(&HistoryFilter { limit: 3, ..Default::default() }).unwrap();
        assert_eq!((p1.items.len(), p1.next_offset), (3, Some(3)));
        let p2 = s.history_page(&HistoryFilter { limit: 3, offset: 3, ..Default::default() }).unwrap();
        assert_eq!((p2.items.len(), p2.next_offset), (1, None));
        assert_eq!(p2.items[0].dictation.id, old.id);

        let none = HistoryFilter { search: Some("   ".into()), ..Default::default() };
        assert_eq!(s.history_page(&none).unwrap().total, 4, "blank search = no search");
    }

    #[test]
    fn editing_records_versions_and_reindexes() {
        let s = Store::open_in_memory().unwrap();
        let x = d("We gaan naar het café", "com.apple.Notes", "nl", 1);
        s.insert_dictation(&x).unwrap();

        s.update_dictation_text(x.id, "We gaan naar de bioscoop").unwrap();
        s.update_dictation_text_from(x.id, "We gaan naar de bioscoop.", TextSource::Llm).unwrap();
        // Same text again: no new version.
        s.update_dictation_text(x.id, "We gaan naar de bioscoop.").unwrap();

        let versions = s.text_versions(x.id).unwrap();
        assert_eq!(
            versions.iter().map(|v| (v.source, v.text.as_str())).collect::<Vec<_>>(),
            [
                (TextSource::Original, "We gaan naar het café"),
                (TextSource::Edit, "We gaan naar de bioscoop"),
                (TextSource::Llm, "We gaan naar de bioscoop."),
            ]
        );
        let got = s.dictation(x.id).unwrap().unwrap();
        assert_eq!(got.final_text, "We gaan naar de bioscoop.");
        assert_eq!(got.raw_text, "We gaan naar het café", "raw_text is never changed");

        assert!(s.search("cafe", 10).unwrap().is_empty());
        assert_eq!(s.search("bioscoop", 10).unwrap().len(), 1);
        let page = s.history_page(&HistoryFilter { search: Some("bioscoop".into()), ..Default::default() });
        assert_eq!(page.unwrap().items[0].versions, 3);

        assert!(matches!(s.update_dictation_text(Id::new(), "x"), Err(Error::NotFound(_))));

        s.delete_dictation(x.id).unwrap();
        assert!(s.text_versions(x.id).unwrap().is_empty(), "versions cascade");
    }
}
