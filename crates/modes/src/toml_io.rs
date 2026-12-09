//! TOML import/export.
//!
//! Two shapes are accepted:
//! * a **single mode** (what a plugin ships in `modes/<id>.toml`): the mode's
//!   fields at top level;
//! * a **bundle** (export/backup/share): `version = 1`, `[[mode]]` tables and
//!   optional `[[rule]]` tables.

use serde::{Deserialize, Serialize};

use crate::mode::VoiceMode;
use crate::rules::AppRule;
use crate::{Error, Result, validate};

pub const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModeBundle {
    #[serde(default = "version")]
    pub version: u32,
    #[serde(default, rename = "mode", skip_serializing_if = "Vec::is_empty")]
    pub modes: Vec<VoiceMode>,
    #[serde(default, rename = "rule", skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<AppRule>,
}

fn version() -> u32 {
    FORMAT_VERSION
}

/// Serialize one mode (plugin file shape).
pub fn export_mode(mode: &VoiceMode) -> Result<String> {
    Ok(toml::to_string_pretty(mode)?)
}

/// Serialize modes and rules as a bundle.
pub fn export_bundle(modes: &[VoiceMode], rules: &[AppRule]) -> Result<String> {
    let b = ModeBundle { version: FORMAT_VERSION, modes: modes.to_vec(), rules: rules.to_vec() };
    Ok(toml::to_string_pretty(&b)?)
}

/// Parse a single-mode file.
pub fn import_mode(text: &str) -> Result<VoiceMode> {
    let m: VoiceMode = toml::from_str(text)?;
    validate(&m)?;
    Ok(m)
}

/// Parse either shape. Every mode is validated; rules must point to a mode in
/// the bundle or to a built-in.
pub fn import(text: &str) -> Result<ModeBundle> {
    let table: toml::Table = toml::from_str(text)?;
    if !table.contains_key("mode") && table.contains_key("id") {
        return Ok(ModeBundle {
            version: FORMAT_VERSION,
            modes: vec![import_mode(text)?],
            rules: Vec::new(),
        });
    }
    let b: ModeBundle = toml::from_str(text)?;
    if b.version > FORMAT_VERSION {
        return Err(Error::Version(b.version));
    }
    for m in &b.modes {
        validate(m)?;
    }
    for r in &b.rules {
        let known = b.modes.iter().any(|m| m.id == r.mode) || crate::BUILTIN_IDS.contains(&r.mode.as_str());
        if !known {
            return Err(Error::Invalid(format!("rule points to unknown mode {:?}", r.mode)));
        }
    }
    Ok(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AppMatch, builtin_modes, default_rules};

    #[test]
    fn bundle_roundtrip_of_builtins() {
        let modes = builtin_modes();
        let rules = default_rules();
        let text = export_bundle(&modes, &rules).unwrap();
        let back = import(&text).unwrap();
        assert_eq!(back.modes, modes);
        assert_eq!(back.rules, rules);
    }

    #[test]
    fn single_mode_file_from_a_plugin() {
        let text = r#"
            id = "jira"
            language = "en"
            icon = "ticket"
            [name]
            en = "Jira ticket"
            nl = "Jira-ticket"
            [[processors]]
            id = "io.dint.normalize"
            [[processors]]
            id = "com.example.jira-fields"
            params = { project = "DINT" }
            [llm]
            prompt = "Write a ticket.\n<transcript>{{text}}</transcript>"
            [insert]
            mode = "clipboard"
        "#;
        let b = import(text).unwrap();
        let m = &b.modes[0];
        assert_eq!(m.id, "jira");
        assert_eq!(m.language.code(), Some("en"));
        assert_eq!(m.insert.mode, crate::InsertMode::Clipboard);
        assert_eq!(m.processors[1].params["project"].as_str(), Some("DINT"));
        assert_eq!(m.unknown_processors(&["io.dint.normalize"]), ["com.example.jira-fields"]);
        assert_eq!(import_mode(&export_mode(m).unwrap()).unwrap(), *m);
    }

    #[test]
    fn invalid_input_is_rejected() {
        assert!(matches!(
            import("id = \"Bad Id\"\nname = { en = \"x\", nl = \"x\" }"),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(import("version = 9"), Err(Error::Version(9))));
        assert!(matches!(import("id = 3"), Err(Error::Parse(_))));
        let no_text = "id = \"x\"\nname = { en = \"X\", nl = \"X\" }\nllm = { prompt = \"hi\" }";
        assert!(matches!(import(no_text), Err(Error::Invalid(_))));
        let bad_rule = ModeBundle {
            version: 1,
            modes: vec![],
            rules: vec![AppRule::new(AppMatch::BundleId("x".into()), "nope")],
        };
        let text = toml::to_string(&bad_rule).unwrap();
        assert!(matches!(import(&text), Err(Error::Invalid(_))));
    }
}
