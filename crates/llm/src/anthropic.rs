use std::sync::Arc;

use dint_net::{NetClient, NetConfig, Profile};
use dint_plugin::{
    CompletionRequest, CompletionResponse, ContentPart, LlmProvider, ModelInfo, Permission, Plugin,
    PluginError, PluginManifest, Registrar, Result, Role,
};
use serde_json::{Value, json};

use crate::{client, net_err, trim_base};

pub const ANTHROPIC_BASE: &str = "https://api.anthropic.com/v1";
const VERSION: &str = "2023-06-01";

/// Anthropic Messages API.
pub struct Anthropic {
    manifest: PluginManifest,
    inner: Arc<AnthropicInner>,
}

struct AnthropicInner {
    base: String,
    key: String,
    http: Arc<NetClient>,
}

impl Anthropic {
    pub fn new(api_key: String, base_url: Option<&str>, net: &NetConfig) -> Self {
        Self {
            manifest: PluginManifest::builtin("io.dint.llm.anthropic", "Anthropic", &[Permission::Network]),
            inner: Arc::new(AnthropicInner {
                base: base_url.map(trim_base).unwrap_or_else(|| ANTHROPIC_BASE.to_owned()),
                key: api_key,
                http: client(Profile::Llm, net),
            }),
        }
    }

    pub fn provider(&self) -> Arc<dyn LlmProvider> {
        self.inner.clone()
    }
}

impl Plugin for Anthropic {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }
    fn register(&self, r: &mut Registrar<'_>) -> Result<()> {
        r.llm_provider("messages", self.inner.clone())
    }
}

impl AnthropicInner {
    fn headers(&self) -> [(&str, &str); 2] {
        [("x-api-key", self.key.as_str()), ("anthropic-version", VERSION)]
    }
}

impl LlmProvider for AnthropicInner {
    fn name(&self) -> &str {
        "Anthropic"
    }

    fn models(&self) -> Result<Vec<ModelInfo>> {
        let v: Value = self
            .http
            .get_json(&format!("{}/models", self.base), &self.headers())
            .map_err(|e| net_err("Anthropic", e))?;
        let list = v
            .get("data")
            .and_then(Value::as_array)
            .ok_or_else(|| PluginError::Failed("Anthropic: unexpected /models response".into()))?;
        Ok(list
            .iter()
            .filter_map(|m| {
                let id = m.get("id")?.as_str()?.to_owned();
                let name = m.get("display_name").and_then(Value::as_str).unwrap_or(&id).to_owned();
                Some(ModelInfo { id, name, vision: true, languages: vec![], streaming: true })
            })
            .collect())
    }

    fn complete(&self, req: &CompletionRequest) -> Result<CompletionResponse> {
        let body = messages_body(req);
        let v: Value = self
            .http
            .post_json(&format!("{}/messages", self.base), &self.headers(), &body)
            .map_err(|e| net_err("Anthropic", e))?;
        parse_messages(&v, &req.model)
            .ok_or_else(|| PluginError::Failed("Anthropic: unexpected response".into()))
    }
}

pub(crate) fn messages_body(req: &CompletionRequest) -> Value {
    let mut system = Vec::new();
    let mut messages = Vec::new();
    for m in &req.messages {
        let parts: Vec<Value> = m
            .content
            .iter()
            .map(|p| match p {
                ContentPart::Text { text } => json!({"type": "text", "text": text}),
                ContentPart::ImagePng { data } => {
                    json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": data}})
                }
            })
            .collect();
        match m.role {
            Role::System => {
                for p in &m.content {
                    if let ContentPart::Text { text } = p {
                        system.push(text.clone());
                    }
                }
            }
            Role::User => messages.push(json!({"role": "user", "content": parts})),
            Role::Assistant => messages.push(json!({"role": "assistant", "content": parts})),
        }
    }
    if let Some(schema) = &req.json_schema {
        system.push(format!("Answer with only a JSON value matching this JSON schema, no prose:\n{schema}"));
    }
    let mut body =
        json!({"model": req.model, "max_tokens": req.max_tokens.unwrap_or(1024), "messages": messages});
    if !system.is_empty() {
        body["system"] = json!(system.join("\n\n"));
    }
    if let Some(t) = req.temperature {
        body["temperature"] = json!(t);
    }
    body
}

pub(crate) fn parse_messages(v: &Value, fallback_model: &str) -> Option<CompletionResponse> {
    let parts = v.get("content")?.as_array()?;
    let text = parts
        .iter()
        .filter(|p| p.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|p| p.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("");
    let model = v.get("model").and_then(Value::as_str).unwrap_or(fallback_model).to_owned();
    Some(CompletionResponse { text, model })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use dint_net::testing::{MockServer, Reply};
    use dint_plugin::Message;

    use super::*;

    #[test]
    fn complete_maps_system_and_headers() {
        let srv = MockServer::start(vec![Reply::json(
            200,
            r#"{"model":"claude-x","content":[{"type":"text","text":"Hoi"},{"type":"text","text":"!"}]}"#,
        )]);
        let net = NetConfig { backoff_base: Duration::from_millis(1), ..NetConfig::default() };
        let a = Anthropic::new("sk-ant".into(), Some(&format!("{}/v1", srv.base())), &net);
        let req = CompletionRequest {
            model: "claude-x".into(),
            messages: vec![Message::text(Role::System, "sys"), Message::text(Role::User, "hallo")],
            max_tokens: None,
            temperature: None,
            json_schema: Some(json!({"type": "object"})),
        };
        let r = a.provider().complete(&req).unwrap();
        assert_eq!(r.text, "Hoi!");
        let rec = &srv.requests()[0];
        assert_eq!(rec.path, "/v1/messages");
        assert_eq!(rec.header("x-api-key").as_deref(), Some("sk-ant"));
        assert_eq!(rec.header("anthropic-version").as_deref(), Some(VERSION));
        let b = rec.json();
        assert!(b["system"].as_str().unwrap().starts_with("sys"));
        assert!(b["system"].as_str().unwrap().contains("JSON schema"));
        assert_eq!(b["messages"].as_array().unwrap().len(), 1);
        assert_eq!(b["max_tokens"], 1024);
    }

    #[test]
    fn models_listed() {
        let srv =
            MockServer::start(vec![Reply::json(200, r#"{"data":[{"id":"c1","display_name":"Claude 1"}]}"#)]);
        let a = Anthropic::new("k".into(), Some(&srv.base()), &NetConfig::default());
        let m = a.provider().models().unwrap();
        assert_eq!(m[0].name, "Claude 1");
    }
}
