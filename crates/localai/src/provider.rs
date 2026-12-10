//! The `dint-local` LLM provider: OpenAI-compatible calls to the local
//! llama.cpp server, which is started on first use.

use std::sync::{Arc, Mutex};

use dint_llm::{OpenAiCompatible, Preset};
use dint_net::NetConfig;
use dint_plugin::{CompletionRequest, CompletionResponse, LlmProvider, ModelInfo, PluginError, Result};

use crate::catalog;
use crate::server::{Endpoint, LocalAi};

/// Provider id in settings (`llm.provider`, task overrides, voice modes).
pub const PROVIDER_ID: &str = "dint-local";
pub const DISPLAY_NAME: &str = "Dint local models (free)";

pub struct LocalProvider {
    ai: Arc<LocalAi>,
    net: NetConfig,
    /// Client for the current endpoint (the port changes when the server restarts).
    client: Mutex<Option<(Endpoint, Arc<dyn LlmProvider>)>>,
}

impl LocalProvider {
    pub fn new(ai: Arc<LocalAi>, net: &NetConfig) -> Self {
        // Loopback only, whatever the global setting says.
        Self { ai, net: NetConfig { local_only: true, ..net.clone() }, client: Mutex::new(None) }
    }

    fn client(&self) -> Result<Arc<dyn LlmProvider>> {
        let ep = self.ai.ensure_running()?;
        let mut g = self.client.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cur, p)) = g.as_ref()
            && *cur == ep
        {
            return Ok(p.clone());
        }
        let p = OpenAiCompatible::new(Preset::Custom, Some(&ep.base_url), Some(ep.key.clone()), &self.net)
            .provider();
        *g = Some((ep, p.clone()));
        Ok(p)
    }
}

impl LlmProvider for LocalProvider {
    fn name(&self) -> &str {
        DISPLAY_NAME
    }

    /// Downloaded models (no server start needed).
    fn models(&self) -> Result<Vec<ModelInfo>> {
        Ok(self
            .ai
            .installed()
            .into_iter()
            .map(|m| ModelInfo {
                id: m.id.to_owned(),
                name: m.name.to_owned(),
                vision: false,
                languages: vec![],
                streaming: false,
            })
            .collect())
    }

    fn complete(&self, req: &CompletionRequest) -> Result<CompletionResponse> {
        if catalog::find(&req.model).is_none() {
            return Err(PluginError::Failed(format!(
                "'{}' is not a Dint local model; pick one on the Models page",
                req.model
            )));
        }
        if !self.ai.is_installed(&req.model) {
            return Err(PluginError::Failed(format!(
                "Local model '{}' is not downloaded; download it on the Models page",
                req.model
            )));
        }
        let first = self.client()?.complete(req);
        match first {
            // The server died between the check and the call: start it once more.
            Err(_) if !self.ai.is_running() => self.client()?.complete(req),
            r => r,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(model: &str) -> CompletionRequest {
        CompletionRequest {
            model: model.into(),
            messages: vec![],
            max_tokens: None,
            temperature: None,
            json_schema: None,
        }
    }

    #[test]
    fn explains_unknown_and_missing_models() {
        let dir = tempfile::tempdir().unwrap();
        let p = LocalProvider::new(Arc::new(LocalAi::with_release(dir.path(), None)), &NetConfig::default());
        assert!(p.models().unwrap().is_empty());
        let e = p.complete(&req("gpt-4o")).unwrap_err().to_string();
        assert!(e.contains("not a Dint local model"), "{e}");
        let e = p.complete(&req("qwen3.5-2b")).unwrap_err().to_string();
        assert!(e.contains("not downloaded"), "{e}");
    }
}
