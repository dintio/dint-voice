use std::sync::{Arc, RwLock};

use dint_core::{DictionaryEntry, Snippet};

use crate::{Permission, Plugin, PluginManifest, Registrar, Result, Stage, TextContext, TextProcessor};

/// Dictionary and snippets loaded from the store. The host updates it when
/// the user edits the dictionary.
#[derive(Debug, Default, Clone)]
pub struct VocabularyData {
    pub dictionary: Vec<DictionaryEntry>,
    pub snippets: Vec<Snippet>,
}

/// Applies dictionary corrections and snippet expansions.
pub struct Vocabulary {
    manifest: PluginManifest,
    data: Arc<RwLock<VocabularyData>>,
}

impl Vocabulary {
    pub fn new(data: Arc<RwLock<VocabularyData>>) -> Self {
        Self {
            manifest: PluginManifest::builtin(
                "io.dint.vocabulary",
                "Dictionary and snippets",
                &[Permission::ReadTranscripts],
            ),
            data,
        }
    }
}

impl Plugin for Vocabulary {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }
    fn register(&self, r: &mut Registrar<'_>) -> Result<()> {
        r.text_processor("dictionary", 0, Arc::new(DictionaryProcessor(self.data.clone())))?;
        r.text_processor("snippets", 10, Arc::new(SnippetProcessor(self.data.clone())))
    }
}

struct DictionaryProcessor(Arc<RwLock<VocabularyData>>);
struct SnippetProcessor(Arc<RwLock<VocabularyData>>);

impl TextProcessor for DictionaryProcessor {
    fn stage(&self) -> Stage {
        Stage::Vocabulary
    }
    fn process(&self, text: &str, _: &TextContext) -> Result<String> {
        let data = self.0.read().unwrap_or_else(|e| e.into_inner());
        let mut out = text.to_owned();
        for entry in &data.dictionary {
            for variant in entry.variants.iter().chain(std::iter::once(&entry.term)) {
                out = replace_phrase(&out, variant, &entry.term);
            }
        }
        Ok(out)
    }
}

impl TextProcessor for SnippetProcessor {
    fn stage(&self) -> Stage {
        Stage::Vocabulary
    }
    fn process(&self, text: &str, _: &TextContext) -> Result<String> {
        let data = self.0.read().unwrap_or_else(|e| e.into_inner());
        let mut out = text.to_owned();
        for s in &data.snippets {
            out = replace_phrase(&out, &s.trigger, &s.expansion);
        }
        Ok(out)
    }
}

/// Case-insensitive whole-word replacement of `phrase` by `with`.
fn replace_phrase(text: &str, phrase: &str, with: &str) -> String {
    let phrase = phrase.trim();
    if phrase.is_empty() {
        return text.to_owned();
    }
    let lower_text = text.to_lowercase();
    let lower_phrase = phrase.to_lowercase();
    // Lowercasing can change byte lengths for some scripts; fall back to exact matching then.
    if lower_text.len() != text.len() || lower_phrase.len() != phrase.len() {
        return text.replace(phrase, with);
    }
    let is_word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric());
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while let Some(pos) = lower_text[i..].find(&lower_phrase) {
        let start = i + pos;
        let end = start + phrase.len();
        let before = text[..start].chars().next_back();
        let after = text[end..].chars().next();
        out.push_str(&text[i..start]);
        if is_word(before) || is_word(after) {
            out.push_str(&text[start..end]);
        } else {
            out.push_str(with);
        }
        i = end;
    }
    out.push_str(&text[i..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use dint_core::Id;

    fn data() -> Arc<RwLock<VocabularyData>> {
        let now = dint_core::now();
        Arc::new(RwLock::new(VocabularyData {
            dictionary: vec![DictionaryEntry {
                id: Id::new(),
                term: "Sevi".into(),
                variants: vec!["Sevvy".into(), "seffie".into()],
                learned: false,
                updated_at: now,
            }],
            snippets: vec![Snippet {
                id: Id::new(),
                trigger: "mijn adres".into(),
                expansion: "Damrak 1, Amsterdam".into(),
                updated_at: now,
            }],
        }))
    }

    #[test]
    fn dictionary_fixes_variants_as_whole_words() {
        let p = DictionaryProcessor(data());
        assert_eq!(
            p.process("bel sevvy en SEFFIE, niet sevvyland", &TextContext::default()).unwrap(),
            "bel Sevi en Sevi, niet sevvyland"
        );
        assert_eq!(p.process("sevi app", &TextContext::default()).unwrap(), "Sevi app");
    }

    #[test]
    fn snippets_expand() {
        let p = SnippetProcessor(data());
        assert_eq!(
            p.process("Stuur het naar Mijn adres.", &TextContext::default()).unwrap(),
            "Stuur het naar Damrak 1, Amsterdam."
        );
    }

    #[test]
    fn updates_are_seen_live() {
        let d = data();
        let p = DictionaryProcessor(d.clone());
        d.write().unwrap().dictionary.clear();
        assert_eq!(p.process("sevvy", &TextContext::default()).unwrap(), "sevvy");
    }
}
