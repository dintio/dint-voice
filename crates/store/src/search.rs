use dint_core::SearchHit;
use rusqlite::params;

use crate::Result;
use crate::Store;
use crate::convert::get_id;

impl Store {
    /// Full-text search over dictations and committed/final meeting segments.
    /// User input is quoted term by term, so FTS5 syntax characters are safe;
    /// the last term is prefix-matched for search-as-you-type.
    pub fn search(&self, query: &str, limit: u32) -> Result<Vec<SearchHit>> {
        let Some(fts) = to_fts_query(query) else {
            return Ok(Vec::new());
        };
        let mut hits = Vec::new();

        let mut stmt = self.conn.prepare_cached(
            "SELECT d.id, snippet(dictations_fts, 0, '[', ']', '…', 12)
             FROM dictations_fts JOIN dictations d ON d.seq = dictations_fts.rowid
             WHERE dictations_fts MATCH ?1 ORDER BY rank LIMIT ?2",
        )?;
        for row in stmt.query_map(params![fts, limit], |r| {
            Ok(SearchHit::Dictation { id: get_id(r, 0)?, snippet: r.get(1)? })
        })? {
            hits.push(row?);
        }

        let mut stmt = self.conn.prepare_cached(
            "SELECT s.meeting_id, s.start_ms, snippet(segments_fts, 0, '[', ']', '…', 12)
             FROM segments_fts JOIN segments s ON s.seq = segments_fts.rowid
             WHERE segments_fts MATCH ?1 ORDER BY rank LIMIT ?2",
        )?;
        for row in stmt.query_map(params![fts, limit], |r| {
            Ok(SearchHit::Segment { meeting: get_id(r, 0)?, start_ms: r.get(1)?, snippet: r.get(2)? })
        })? {
            hits.push(row?);
        }

        Ok(hits)
    }
}

pub(crate) fn to_fts_query(input: &str) -> Option<String> {
    let terms: Vec<String> = input
        .split_whitespace()
        .map(|t| t.replace('"', ""))
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{t}\""))
        .collect();
    let (last, rest) = terms.split_last()?;
    let mut q = rest.join(" ");
    if !q.is_empty() {
        q.push(' ');
    }
    q.push_str(last);
    q.push('*');
    Some(q)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meetings::tests::{meeting, segment};
    use dint_core::{Dictation, Id, SegmentState};

    fn dictation(text: &str) -> Dictation {
        Dictation {
            id: Id::new(),
            created_at: dint_core::now(),
            raw_text: text.into(),
            final_text: text.into(),
            language: None,
            target_app: None,
            insert_method: None,
            duration_ms: 0,
            model: None,
            audio: None,
            voice_mode: None,
            engine: None,
        }
    }

    #[test]
    fn query_is_escaped_and_prefixed() {
        assert_eq!(to_fts_query("  "), None);
        assert_eq!(to_fts_query("actie pu").unwrap(), "\"actie\" \"pu\"*");
        assert_eq!(to_fts_query("a\"b OR").unwrap(), "\"ab\" \"OR\"*");
    }

    #[test]
    fn finds_dictations_and_segments_with_diacritics_folded() {
        let s = Store::open_in_memory().unwrap();
        let d = dictation("We gaan naar het café om tien uur");
        s.insert_dictation(&d).unwrap();
        let m = meeting();
        s.insert_meeting(&m).unwrap();
        s.upsert_segment(&segment(
            m.id,
            5000,
            "Actiepunt voor Bart: offerte sturen",
            SegmentState::Committed,
        ))
        .unwrap();
        s.upsert_segment(&segment(m.id, 6000, "offerte nog niet vast", SegmentState::Tentative)).unwrap();

        let hits = s.search("cafe", 10).unwrap();
        assert!(matches!(&hits[..], [SearchHit::Dictation { id, .. }] if *id == d.id));

        let hits = s.search("offer", 10).unwrap();
        assert_eq!(hits.len(), 1, "tentative segments are not indexed: {hits:?}");
        assert!(matches!(&hits[0], SearchHit::Segment { start_ms: 5000, .. }));

        s.update_dictation_text(d.id, "Andere tekst").unwrap();
        assert!(s.search("cafe", 10).unwrap().is_empty());
    }
}
