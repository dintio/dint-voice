use serde::{Deserialize, Serialize};

use crate::{Id, Meeting, Speaker, Track};

/// Streaming models emit text that is either final (committed) or may still
/// change (tentative). Only committed text is typed into fields or persisted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SegmentState {
    Tentative,
    Committed,
    /// Replaced by the accurate post-recording pass.
    Final,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub id: Id<Segment>,
    pub meeting: Id<Meeting>,
    pub track: Track,
    pub speaker: Option<Id<Speaker>>,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub state: SegmentState,
}

/// Live transcript buffer: an append-only committed part plus one tentative
/// tail that is replaced on every model update.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Transcript {
    committed: String,
    tentative: String,
}

impl Transcript {
    pub fn committed(&self) -> &str {
        &self.committed
    }

    pub fn tentative(&self) -> &str {
        &self.tentative
    }

    /// Apply a model update. Returns the newly committed text, which is
    /// exactly what the insertion layer should type next.
    pub fn update(&mut self, newly_committed: &str, tentative: &str) -> String {
        let added = join_words(&self.committed, newly_committed);
        self.committed.push_str(&added);
        self.tentative = tentative.trim().to_owned();
        added
    }

    /// Promote the tentative tail when the user stops speaking.
    pub fn finish(&mut self) -> String {
        let tail = std::mem::take(&mut self.tentative);
        let added = join_words(&self.committed, &tail);
        self.committed.push_str(&added);
        added
    }

    pub fn text(&self) -> String {
        let mut s = self.committed.clone();
        s.push_str(&join_words(&self.committed, &self.tentative));
        s
    }
}

/// Returns `next` with a leading space when needed to separate it from `prev`.
fn join_words(prev: &str, next: &str) -> String {
    let next = next.trim();
    if next.is_empty() {
        return String::new();
    }
    let needs_space = !prev.is_empty()
        && !prev.ends_with(char::is_whitespace)
        && !next.starts_with(['.', ',', '!', '?', ':', ';', ')']);
    if needs_space { format!(" {next}") } else { next.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_new_committed_text_is_returned() {
        let mut t = Transcript::default();
        assert_eq!(t.update("Hallo", "wereld"), "Hallo");
        assert_eq!(t.text(), "Hallo wereld");
        assert_eq!(t.update("wereld,", "hoe gaat"), " wereld,");
        assert_eq!(t.update("", "hoe gaat het"), "");
        assert_eq!(t.finish(), " hoe gaat het");
        assert_eq!(t.committed(), "Hallo wereld, hoe gaat het");
        assert_eq!(t.tentative(), "");
    }

    #[test]
    fn punctuation_is_not_spaced() {
        let mut t = Transcript::default();
        t.update("Klaar", "");
        assert_eq!(t.update(".", ""), ".");
        assert_eq!(t.committed(), "Klaar.");
    }
}
