use std::sync::Arc;

use crate::{
    CommandAction, Permission, Plugin, PluginManifest, Registrar, Result, TextContext, VoiceCommand,
};

/// "nieuwe regel" / "new line", "nieuwe alinea" / "new paragraph",
/// "verstuur" / "send it" / "druk op enter" / "press enter".
pub struct BasicCommands {
    manifest: PluginManifest,
}

impl Default for BasicCommands {
    fn default() -> Self {
        Self {
            manifest: PluginManifest::builtin(
                "io.dint.commands",
                "Basic voice commands",
                &[Permission::ReadTranscripts],
            ),
        }
    }
}

impl Plugin for BasicCommands {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }
    fn register(&self, r: &mut Registrar<'_>) -> Result<()> {
        r.voice_command("basic", 100, Arc::new(Basic))
    }
}

struct Basic;

impl VoiceCommand for Basic {
    fn matches(&self, text: &str, _: &TextContext) -> Result<Option<CommandAction>> {
        let t = text.trim().trim_end_matches(['.', '!']).to_lowercase();
        Ok(match t.as_str() {
            "nieuwe regel" | "new line" => Some(CommandAction::InsertText { text: "\n".into() }),
            "nieuwe alinea" | "new paragraph" => Some(CommandAction::InsertText { text: "\n\n".into() }),
            "verstuur" | "send it" | "druk op enter" | "press enter" => {
                Some(CommandAction::PressKeys { keys: "enter".into() })
            }
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_dutch_and_english() {
        let c = Basic;
        let ctx = TextContext::default();
        assert_eq!(
            c.matches("Nieuwe regel.", &ctx).unwrap(),
            Some(CommandAction::InsertText { text: "\n".into() })
        );
        assert_eq!(
            c.matches("send it", &ctx).unwrap(),
            Some(CommandAction::PressKeys { keys: "enter".into() })
        );
        assert_eq!(c.matches("verstuur de offerte", &ctx).unwrap(), None);
    }
}
