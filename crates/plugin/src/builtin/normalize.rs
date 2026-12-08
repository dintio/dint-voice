use std::sync::Arc;

use crate::{Permission, Plugin, PluginManifest, Registrar, Result, Stage, TextContext, TextProcessor};

/// Collapses whitespace and capitalizes the first letter of each sentence.
pub struct Normalize {
    manifest: PluginManifest,
}

impl Default for Normalize {
    fn default() -> Self {
        Self {
            manifest: PluginManifest::builtin(
                "io.dint.normalize",
                "Normalize text",
                &[Permission::ReadTranscripts],
            ),
        }
    }
}

impl Plugin for Normalize {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }
    fn register(&self, r: &mut Registrar<'_>) -> Result<()> {
        r.text_processor("whitespace-and-case", 0, Arc::new(NormalizeProcessor))
    }
}

struct NormalizeProcessor;

impl TextProcessor for NormalizeProcessor {
    fn stage(&self) -> Stage {
        Stage::Normalize
    }

    fn process(&self, text: &str, ctx: &TextContext) -> Result<String> {
        let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
        // Continue a sentence if the field already has text that does not end one.
        let mut capitalize = ctx
            .text_before
            .as_deref()
            .map(|b| b.trim_end().is_empty() || b.trim_end().ends_with(['.', '!', '?', '\n']))
            .unwrap_or(true);
        let mut out = String::with_capacity(collapsed.len());
        for c in collapsed.chars() {
            if capitalize && c.is_alphabetic() {
                out.extend(c.to_uppercase());
                capitalize = false;
            } else {
                out.push(c);
            }
            if matches!(c, '.' | '!' | '?') {
                capitalize = true;
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapses_and_capitalizes() {
        let p = NormalizeProcessor;
        let ctx = TextContext::default();
        assert_eq!(
            p.process("  hallo   wereld. hoe gaat   het? goed", &ctx).unwrap(),
            "Hallo wereld. Hoe gaat het? Goed"
        );
    }

    #[test]
    fn continues_open_sentence() {
        let p = NormalizeProcessor;
        let ctx = TextContext { text_before: Some("Ik denk dat".into()), ..Default::default() };
        assert_eq!(p.process("we moeten gaan", &ctx).unwrap(), "we moeten gaan");
    }
}
