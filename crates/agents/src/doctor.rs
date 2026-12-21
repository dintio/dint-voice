//! Which agents can run here.

use serde::Serialize;

use crate::model::AgentKind;

/// Availability of one agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentStatus {
    pub agent: AgentKind,
    pub label: &'static str,
    pub available: bool,
    /// Where it was found, or what is missing.
    pub detail: String,
}

/// Status of every agent.
pub fn agents() -> Vec<AgentStatus> {
    AgentKind::ALL.into_iter().map(status).collect()
}

fn status(kind: AgentKind) -> AgentStatus {
    let (available, detail) = match kind {
        AgentKind::SeviDesktop => match crate::sevi::RemoteInfo::default_path() {
            Some(p) => match crate::sevi::RemoteInfo::load(&p) {
                Ok(info) => (true, info.url),
                Err(e) => (false, e),
            },
            None => (false, "no home directory".into()),
        },
        _ => {
            let program = match kind {
                AgentKind::ClaudeCode => "claude",
                AgentKind::Codex => "codex",
                _ => "gemini",
            };
            let var = format!("DINT_AGENT_{}_BIN", kind.id().replace('-', "_").to_uppercase());
            let path = std::env::var(&var)
                .ok()
                .map(std::path::PathBuf::from)
                .filter(|p| p.is_absolute() && p.is_file())
                .or_else(|| dint_exec::find_on_path(program));
            match path {
                Some(p) => (true, p.display().to_string()),
                None => (false, crate::session::install_hint(kind)),
            }
        }
    };
    AgentStatus { agent: kind, label: kind.label(), available, detail }
}
