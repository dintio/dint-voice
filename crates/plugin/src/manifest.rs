use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{EventKind, PluginError, Result, Stage};

/// `plugin.toml`, the description of a plugin.
///
/// ```toml
/// id = "com.example.uppercase"
/// name = "Uppercase"
/// version = "0.1.0"
/// api = "^0.1"
/// description = "Shouts everything."
/// permissions = ["read-transcripts"]
///
/// [runtime]
/// type = "process"
/// command = "./uppercase"
///
/// [[provides]]
/// type = "text-processor"
/// stage = "style"
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginManifest {
    /// Reverse-DNS style unique id: lowercase letters, digits, '.', '-', '_'.
    pub id: String,
    pub name: String,
    pub version: semver::Version,
    /// Required plugin API version (semver requirement).
    pub api: semver::VersionReq,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub permissions: Vec<Permission>,
    #[serde(default)]
    pub runtime: Runtime,
    #[serde(default)]
    pub provides: Vec<Capability>,
    /// User-facing settings, rendered by the host in Settings → Plugins.
    #[serde(default)]
    pub settings: Vec<SettingField>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Runtime {
    /// Compiled into the app.
    #[default]
    Builtin,
    /// Separate executable speaking JSON-RPC over stdio (any language).
    Process {
        /// Path relative to the plugin directory, or a program on PATH.
        command: String,
        #[serde(default)]
        args: Vec<String>,
        /// Per-call timeout in milliseconds.
        #[serde(default = "default_timeout_ms")]
        timeout_ms: u64,
    },
}

fn default_timeout_ms() -> u64 {
    10_000
}

/// What a non-builtin plugin offers. Built-in plugins register in code and
/// do not need this list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Capability {
    TextProcessor {
        stage: Stage,
        #[serde(default)]
        priority: i32,
    },
    LlmProvider {
        name: String,
    },
    VoiceCommand,
    Exporter {
        name: String,
    },
    EventSubscriber {
        events: Vec<EventKind>,
    },
}

impl Capability {
    pub fn label(&self) -> &'static str {
        match self {
            Self::TextProcessor { .. } => "text-processor",
            Self::LlmProvider { .. } => "llm-provider",
            Self::VoiceCommand => "voice-command",
            Self::Exporter { .. } => "exporter",
            Self::EventSubscriber { .. } => "event-subscriber",
        }
    }
}

/// Permissions are shown to the user before a plugin is enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Permission {
    /// Dictations, transcripts and summaries.
    ReadTranscripts,
    /// Focused field text and active-window screenshots.
    ReadScreen,
    Microphone,
    SystemAudio,
    /// Type or paste into other applications.
    InsertText,
    /// Listen to global keyboard shortcuts.
    Shortcuts,
    /// Talk to the network (LLM APIs, webhooks).
    Network,
    /// Write files outside the plugin's own directory (e.g. Markdown export).
    WriteFiles,
}

impl Permission {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadTranscripts => "read-transcripts",
            Self::ReadScreen => "read-screen",
            Self::Microphone => "microphone",
            Self::SystemAudio => "system-audio",
            Self::InsertText => "insert-text",
            Self::Shortcuts => "shortcuts",
            Self::Network => "network",
            Self::WriteFiles => "write-files",
        }
    }
}

// No deny_unknown_fields here: serde does not support it together with flatten.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingField {
    pub key: String,
    pub label: String,
    #[serde(flatten)]
    pub kind: SettingKind,
    #[serde(default)]
    pub help: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SettingKind {
    Text {
        #[serde(default)]
        default: String,
    },
    /// Stored in the OS keychain, never in the database.
    Secret,
    Bool {
        #[serde(default)]
        default: bool,
    },
    Choice {
        options: Vec<String>,
        #[serde(default)]
        default: Option<String>,
    },
}

impl PluginManifest {
    pub fn parse(source: &str) -> Result<Self> {
        let m: Self = toml::from_str(source).map_err(|e| PluginError::Manifest(e.to_string()))?;
        m.validate()?;
        Ok(m)
    }

    pub fn load(path: &Path) -> Result<Self> {
        Self::parse(&std::fs::read_to_string(path)?)
    }

    /// Manifest for a plugin compiled into the app.
    pub fn builtin(id: &str, name: &str, permissions: &[Permission]) -> Self {
        Self {
            id: id.to_owned(),
            name: name.to_owned(),
            version: semver::Version::parse(env!("CARGO_PKG_VERSION")).expect("crate version is semver"),
            api: semver::VersionReq::STAR,
            description: String::new(),
            authors: vec!["Dint".into()],
            license: Some("MIT".into()),
            homepage: None,
            permissions: permissions.to_vec(),
            runtime: Runtime::Builtin,
            provides: Vec::new(),
            settings: Vec::new(),
        }
    }

    pub fn has(&self, p: Permission) -> bool {
        self.permissions.contains(&p)
    }

    pub fn is_compatible(&self) -> bool {
        self.api.matches(&crate::API_VERSION)
    }

    fn validate(&self) -> Result<()> {
        let id_ok = !self.id.is_empty()
            && self.id.len() <= 128
            && self.id.contains('.')
            && self
                .id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_'));
        if !id_ok {
            return Err(PluginError::Manifest(format!(
                "id {:?} must be reverse-DNS style (e.g. com.example.my-plugin)",
                self.id
            )));
        }
        if self.name.trim().is_empty() {
            return Err(PluginError::Manifest("name is empty".into()));
        }
        if matches!(self.runtime, Runtime::Builtin) {
            return Err(PluginError::Manifest("plugin.toml cannot declare a builtin runtime".into()));
        }
        if self.provides.is_empty() {
            return Err(PluginError::Manifest("provides is empty".into()));
        }
        let mut keys = std::collections::HashSet::new();
        for s in &self.settings {
            if !keys.insert(&s.key) {
                return Err(PluginError::Manifest(format!("duplicate setting {:?}", s.key)));
            }
        }
        Ok(())
    }
}

/// Find plugins in `dir`: every subdirectory containing a `plugin.toml`.
/// Broken manifests are returned as errors so the UI can show them.
pub fn discover(dir: &Path) -> Vec<(PathBuf, Result<PluginManifest>)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<_> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.join("plugin.toml").is_file())
        .map(|p| {
            let m = PluginManifest::load(&p.join("plugin.toml"));
            (p, m)
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"
id = "com.example.uppercase"
name = "Uppercase"
version = "0.1.0"
api = "^0.1"
permissions = ["read-transcripts", "network"]

[runtime]
type = "process"
command = "./uppercase"
args = ["--fast"]

[[provides]]
type = "text-processor"
stage = "style"
priority = 5

[[provides]]
type = "event-subscriber"
events = ["dictation.finished", "meeting.ready"]

[[settings]]
key = "mode"
label = "Mode"
kind = "choice"
options = ["upper", "title"]
default = "upper"

[[settings]]
key = "api_key"
label = "API key"
kind = "secret"
"#;

    #[test]
    fn parses_full_manifest() {
        let m = PluginManifest::parse(EXAMPLE).unwrap();
        assert!(m.is_compatible());
        assert!(m.has(Permission::Network));
        assert_eq!(
            m.runtime,
            Runtime::Process {
                command: "./uppercase".into(),
                args: vec!["--fast".into()],
                timeout_ms: 10_000
            }
        );
        assert_eq!(m.provides[0], Capability::TextProcessor { stage: Stage::Style, priority: 5 });
        assert_eq!(
            m.provides[1],
            Capability::EventSubscriber {
                events: vec![EventKind::DictationFinished, EventKind::MeetingReady]
            }
        );
        assert_eq!(m.settings[1].kind, SettingKind::Secret);
    }

    #[test]
    fn rejects_bad_manifests() {
        let bad_id = EXAMPLE.replace("com.example.uppercase", "Upper Case");
        assert!(PluginManifest::parse(&bad_id).is_err());
        let unknown = format!("foo = 1\n{EXAMPLE}");
        assert!(PluginManifest::parse(&unknown).is_err());
        let unknown_perm = EXAMPLE.replace("\"network\"", "\"root\"");
        assert!(PluginManifest::parse(&unknown_perm).is_err());
    }

    #[test]
    fn incompatible_api_is_detected() {
        let m = PluginManifest::parse(&EXAMPLE.replace("^0.1", "^2")).unwrap();
        assert!(!m.is_compatible());
    }

    #[test]
    fn discovers_plugin_directories() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("good")).unwrap();
        std::fs::write(dir.path().join("good/plugin.toml"), EXAMPLE).unwrap();
        std::fs::create_dir_all(dir.path().join("broken")).unwrap();
        std::fs::write(dir.path().join("broken/plugin.toml"), "id = 1").unwrap();
        std::fs::create_dir_all(dir.path().join("not-a-plugin")).unwrap();

        let found = discover(dir.path());
        assert_eq!(found.len(), 2);
        assert!(found[0].1.is_err(), "broken sorts first");
        assert_eq!(found[1].1.as_ref().unwrap().id, "com.example.uppercase");
    }
}
