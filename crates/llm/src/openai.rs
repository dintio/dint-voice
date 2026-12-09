use std::sync::Arc;

use dint_net::{NetClient, NetConfig, Profile};
use dint_plugin::{
    CompletionRequest, CompletionResponse, ContentPart, LlmProvider, ModelInfo, Permission, Plugin,
    PluginError, PluginManifest, Registrar, Result, Role,
};
use serde_json::{Value, json};

use crate::{Capabilities, Preset, client, net_err, trim_base};

/// Any `/v1/chat/completions` server.
pub struct OpenAiCompatible {
    manifest: PluginManifest,
    inner: Arc<OpenAiInner>,
}

pub(crate) struct OpenAiInner {
    pub(crate) name: String,
    pub(crate) base: String,
    pub(crate) key: Option<String>,
    pub(crate) caps: Capabilities,
    pub(crate) extra_headers: Vec<(String, String)>,
    pub(crate) http: Arc<NetClient>,
}

impl OpenAiCompatible {
    /// Provider for a preset. `base_url` overrides the preset URL (required for `Custom`).
    pub fn new(preset: Preset, base_url: Option<&str>, api_key: Option<String>, net: &NetConfig) -> Self {
        let base = base_url.map(trim_base).unwrap_or_else(|| preset.base_url().to_owned());
        let mut extra = Vec::new();
        if preset == Preset::OpenRouter {
            extra.push(("HTTP-Referer".to_owned(), "https://dint.io".to_owned()));
            extra.push(("X-Title".to_owned(), "Dint Voice".to_owned()));
        }
        let inner = OpenAiInner {
            name: preset.display_name().to_owned(),
            base,
            key: api_key.filter(|k| !k.is_empty()),
            caps: preset.capabilities(),
            extra_headers: extra,
            http: client(Profile::Llm, net),
        };
        Self {
            manifest: PluginManifest::builtin(
                &format!("io.dint.llm.{}", preset.id()),
                preset.display_name(),
                &[Permission::Network],
            ),
            inner: Arc::new(inner),
        }
    }

    pub fn capabilities(&self) -> Capabilities {
        self.inner.caps
    }

    /// The provider without plugin wrapping, e.g. to call it directly.
    pub fn provider(&self) -> Arc<dyn LlmProvider> {
        self.inner.clone()
    }

    pub(crate) fn from_inner(id: &str, name: &str, inner: OpenAiInner) -> Self {
        Self { manifest: PluginManifest::builtin(id, name, &[Permission::Network]), inner: Arc::new(inner) }
    }
}

impl Plugin for OpenAiCompatible {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }
    fn register(&self, r: &mut Registrar<'_>) -> Result<()> {
        r.llm_provider("chat", self.inner.clone())
    }
}

impl OpenAiInner {
    fn headers(&self) -> Vec<(&str, String)> {
        let mut h: Vec<(&str, String)> =
            self.extra_headers.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        if let Some(k) = &self.key {
            h.push(("Authorization", format!("Bearer {k}")));
        }
        h
    }
}

impl LlmProvider for OpenAiInner {
    fn name(&self) -> &str {
        &self.name
    }

    fn models(&self) -> Result<Vec<ModelInfo>> {
        let h = self.headers();
        let hs: Vec<(&str, &str)> = h.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let v: Value =
            self.http.get_json(&format!("{}/models", self.base), &hs).map_err(|e| net_err(&self.name, e))?;
        let list = v
            .get("data")
            .and_then(Value::as_array)
            .ok_or_else(|| PluginError::Failed(format!("{}: unexpected /models response", self.name)))?;
        let mut out: Vec<ModelInfo> = list
            .iter()
            .filter_map(|m| m.get("id").and_then(Value::as_str))
            .map(|id| ModelInfo {
                id: id.to_owned(),
                name: id.to_owned(),
                vision: self.caps.vision,
                languages: vec![],
                streaming: self.caps.streaming,
            })
            .collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    fn complete(&self, req: &CompletionRequest) -> Result<CompletionResponse> {
        let body = chat_body(req, self.caps);
        let h = self.headers();
        let hs: Vec<(&str, &str)> = h.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let v: Value = self
            .http
            .post_json(&format!("{}/chat/completions", self.base), &hs, &body)
            .map_err(|e| net_err(&self.name, e))?;
        parse_chat(&v, &req.model)
            .ok_or_else(|| PluginError::Failed(format!("{}: unexpected chat response", self.name)))
    }
}

/// Build an OpenAI chat-completions body.
pub(crate) fn chat_body(req: &CompletionRequest, caps: Capabilities) -> Value {
    let messages: Vec<Value> = req
        .messages
        .iter()
        .map(|m| {
            let role = match m.role {
                Role::System => "system",
                Role::User => "user",
                Role::Assistant => "assistant",
            };
            let only_text = m.content.iter().all(|p| matches!(p, ContentPart::Text { .. }));
            let content = if only_text {
                Value::String(
                    m.content
                        .iter()
                        .filter_map(|p| match p {
                            ContentPart::Text { text } => Some(text.as_str()),
                            ContentPart::ImagePng { .. } => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
            } else {
                Value::Array(
                    m.content
                        .iter()
                        .map(|p| match p {
                            ContentPart::Text { text } => json!({"type": "text", "text": text}),
                            ContentPart::ImagePng { data } => {
                                json!({"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{data}")}})
                            }
                        })
                        .collect(),
                )
            };
            json!({"role": role, "content": content})
        })
        .collect();
    let mut body = json!({"model": req.model, "messages": messages, "stream": false});
    if let Some(t) = req.max_tokens {
        body["max_tokens"] = json!(t);
    }
    if let Some(t) = req.temperature {
        body["temperature"] = json!(t);
    }
    if let Some(schema) = &req.json_schema {
        body["response_format"] = if caps.json_schema {
            json!({"type": "json_schema", "json_schema": {"name": "output", "schema": schema, "strict": true}})
        } else {
            json!({"type": "json_object"})
        };
    }
    body
}

pub(crate) fn parse_chat(v: &Value, fallback_model: &str) -> Option<CompletionResponse> {
    let msg = v.get("choices")?.get(0)?.get("message")?;
    let text = match msg.get("content")? {
        Value::String(s) => s.clone(),
        Value::Array(parts) => {
            parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("")
        }
        Value::Null => String::new(),
        _ => return None,
    };
    let model = v.get("model").and_then(Value::as_str).unwrap_or(fallback_model).to_owned();
    Some(CompletionResponse { text, model })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use dint_net::testing::{MockServer, Reply};
    use dint_plugin::Message;

    use super::*;

    fn net() -> NetConfig {
        NetConfig {
            backoff_base: Duration::from_millis(1),
            backoff_max: Duration::from_millis(5),
            ..NetConfig::default()
        }
    }

    fn req() -> CompletionRequest {
        CompletionRequest {
            model: "gpt-x".into(),
            messages: vec![Message::text(Role::System, "be brief"), Message::text(Role::User, "hallo")],
            max_tokens: Some(50),
            temperature: Some(0.2),
            json_schema: None,
        }
    }

    #[test]
    fn complete_sends_auth_and_parses() {
        let srv = MockServer::start(vec![Reply::json(
            200,
            r#"{"model":"gpt-x-2","choices":[{"message":{"role":"assistant","content":"Hallo!"}}]}"#,
        )]);
        let p = OpenAiCompatible::new(
            Preset::Custom,
            Some(&format!("{}/v1/", srv.base())),
            Some("sk-test".into()),
            &net(),
        );
        let r = p.provider().complete(&req()).unwrap();
        assert_eq!(r.text, "Hallo!");
        assert_eq!(r.model, "gpt-x-2");
        let rec = &srv.requests()[0];
        assert_eq!(rec.path, "/v1/chat/completions");
        assert_eq!(rec.header("authorization").as_deref(), Some("Bearer sk-test"));
        let b = rec.json();
        assert_eq!(b["messages"][1]["content"], "hallo");
        assert_eq!(b["max_tokens"], 50);
        assert!(b.get("response_format").is_none());
    }

    #[test]
    fn retries_on_429() {
        let srv = MockServer::start(vec![
            Reply::new(429, "rate").header("Retry-After", "0"),
            Reply::json(200, r#"{"choices":[{"message":{"content":"ok"}}]}"#),
        ]);
        let p = OpenAiCompatible::new(Preset::Custom, Some(&format!("{}/v1", srv.base())), None, &net());
        assert_eq!(p.provider().complete(&req()).unwrap().text, "ok");
        assert_eq!(srv.requests().len(), 2);
        assert!(srv.requests()[1].header("authorization").is_none());
    }

    #[test]
    fn auth_error_is_mapped() {
        let srv = MockServer::start(vec![Reply::json(401, r#"{"error":"bad"}"#)]);
        let p = OpenAiCompatible::new(Preset::Custom, Some(&srv.base()), Some("k".into()), &net());
        let e = p.provider().complete(&req()).unwrap_err().to_string();
        assert!(e.contains("API key rejected"), "{e}");
    }

    #[test]
    fn models_are_listed_sorted() {
        let srv = MockServer::start(vec![Reply::json(200, r#"{"data":[{"id":"b"},{"id":"a"}]}"#)]);
        let p = OpenAiCompatible::new(Preset::Ollama, Some(&format!("{}/v1", srv.base())), None, &net());
        let m = p.provider().models().unwrap();
        assert_eq!(m.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(srv.requests()[0].path, "/v1/models");
    }

    #[test]
    fn json_schema_and_images() {
        let mut r = req();
        r.json_schema = Some(json!({"type": "object"}));
        r.messages.push(Message {
            role: Role::User,
            content: vec![
                ContentPart::Text { text: "zie".into() },
                ContentPart::ImagePng { data: "AAA".into() },
            ],
        });
        let b = chat_body(&r, Preset::OpenAi.capabilities());
        assert_eq!(b["response_format"]["type"], "json_schema");
        assert_eq!(b["messages"][2]["content"][1]["image_url"]["url"], "data:image/png;base64,AAA");
        let b2 = chat_body(&r, Preset::Groq.capabilities());
        assert_eq!(b2["response_format"]["type"], "json_object");
    }

    #[test]
    fn manifest_declares_network() {
        let p = OpenAiCompatible::new(Preset::OpenAi, None, None, &net());
        assert_eq!(p.manifest().id, "io.dint.llm.openai");
        assert!(p.manifest().permissions.contains(&Permission::Network));
    }

    #[test]
    fn parses_array_content() {
        let v = json!({"choices":[{"message":{"content":[{"type":"text","text":"a"},{"type":"text","text":"b"}]}}]});
        assert_eq!(parse_chat(&v, "m").unwrap().text, "ab");
        assert!(parse_chat(&json!({}), "m").is_none());
    }
}
