use std::sync::Arc;

use dint_net::{NetClient, NetConfig, Profile, multipart};
use dint_plugin::{
    AudioChunk, ModelInfo, Permission, Plugin, PluginError, PluginManifest, Registrar, Result, SpeechEngine,
    TranscribeOptions, TranscribedSegment,
};
use serde_json::Value;

use crate::{client, net_err, trim_base};

/// Plugin id prefix of the cloud STT plugins (`io.dint.stt.<provider>`).
pub const STT_PLUGIN_PREFIX: &str = "io.dint.stt.";
/// Id of the speech engine each cloud STT plugin registers.
pub const STT_ENGINE_ID: &str = "cloud";

/// Plugin id of the cloud STT plugin for `provider`, e.g. `io.dint.stt.openai`.
pub fn stt_plugin_id(provider: &str) -> String {
    format!("{STT_PLUGIN_PREFIX}{provider}")
}

/// Registry id of the cloud STT engine for `provider`, e.g. `io.dint.stt.openai/cloud`.
pub fn cloud_engine_id(provider: &str) -> String {
    format!("{}/{STT_ENGINE_ID}", stt_plugin_id(provider))
}

/// True for plugin ids or registry ids of a cloud STT plugin / engine.
pub fn is_cloud_engine(id: &str) -> bool {
    id.starts_with(STT_PLUGIN_PREFIX)
}

/// Cloud STT via OpenAI-style `/v1/audio/transcriptions`.
///
/// Works with OpenAI, Groq and self-hosted servers such as faster-whisper /
/// speaches. Audio leaves the machine, so the host only enables this after
/// explicit consent (send-audio).
pub struct OpenAiStt {
    manifest: PluginManifest,
    engine: Arc<SttEngine>,
}

struct SttEngine {
    name: String,
    base: String,
    key: Option<String>,
    models: Vec<String>,
    http: Arc<NetClient>,
}

impl OpenAiStt {
    /// `base_url` ends in `/v1`. `models` are offered in the model picker.
    pub fn new(
        id: &str,
        name: &str,
        base_url: &str,
        api_key: Option<String>,
        models: Vec<String>,
        net: &NetConfig,
    ) -> Self {
        Self {
            manifest: PluginManifest::builtin(&stt_plugin_id(id), name, &[Permission::Network]),
            engine: Arc::new(SttEngine {
                name: name.into(),
                base: trim_base(base_url),
                key: api_key,
                models,
                http: client(Profile::Stt, net),
            }),
        }
    }

    pub fn openai(key: String, net: &NetConfig) -> Self {
        Self::new(
            "openai",
            "OpenAI (cloud)",
            "https://api.openai.com/v1",
            Some(key),
            vec!["whisper-1".into(), "gpt-4o-transcribe".into()],
            net,
        )
    }

    pub fn groq(key: String, net: &NetConfig) -> Self {
        Self::new(
            "groq",
            "Groq (cloud)",
            "https://api.groq.com/openai/v1",
            Some(key),
            vec!["whisper-large-v3-turbo".into(), "whisper-large-v3".into()],
            net,
        )
    }

    pub fn engine(&self) -> Arc<dyn SpeechEngine> {
        self.engine.clone()
    }
}

impl Plugin for OpenAiStt {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }
    fn register(&self, r: &mut Registrar<'_>) -> Result<()> {
        r.speech_engine(STT_ENGINE_ID, self.engine.clone())
    }
}

impl SpeechEngine for SttEngine {
    fn name(&self) -> &str {
        &self.name
    }

    fn models(&self) -> Vec<ModelInfo> {
        self.models
            .iter()
            .map(|m| ModelInfo {
                id: m.clone(),
                name: m.clone(),
                vision: false,
                languages: vec![],
                streaming: false,
            })
            .collect()
    }

    fn transcribe(
        &self,
        model: &str,
        audio: &AudioChunk,
        opts: &TranscribeOptions,
    ) -> Result<Vec<TranscribedSegment>> {
        if audio.samples.is_empty() {
            return Ok(vec![]);
        }
        let wav = crate::encode_wav_16(&audio.samples, audio.sample_rate);
        let duration_ms = audio.samples.len() as u64 * 1000 / audio.sample_rate.max(1) as u64;
        let model = model.to_owned();
        let language = (opts.languages.len() == 1).then(|| opts.languages[0].clone());
        let prompt = (!opts.vocabulary.is_empty()).then(|| opts.vocabulary.join(", "));
        let verbose = !model.starts_with("gpt-4o");
        let key = self.key.clone();
        let resp = self
            .http
            .send(dint_net::Method::POST, &format!("{}/audio/transcriptions", self.base), |b| {
                let mut form = multipart::Form::new()
                    .part(
                        "file",
                        multipart::Part::bytes(wav.clone())
                            .file_name("audio.wav")
                            .mime_str("audio/wav")
                            .expect("valid mime"),
                    )
                    .text("model", model.clone())
                    .text("response_format", if verbose { "verbose_json" } else { "json" });
                if verbose {
                    form = form.text("timestamp_granularities[]", "segment");
                }
                if let Some(l) = &language {
                    form = form.text("language", l.clone());
                }
                if let Some(p) = &prompt {
                    form = form.text("prompt", p.clone());
                }
                let b = b.multipart(form);
                match &key {
                    Some(k) => b.bearer_auth(k),
                    None => b,
                }
            })
            .map_err(|e| net_err(&self.name, e))?;
        let v: Value = dint_net::decode(resp).map_err(|e| net_err(&self.name, e))?;
        parse_transcription(&v, duration_ms)
            .ok_or_else(|| PluginError::Failed(format!("{}: unexpected transcription response", self.name)))
    }
}

/// Segments from a `verbose_json` (or plain `json`) response.
fn parse_transcription(v: &Value, duration_ms: u64) -> Option<Vec<TranscribedSegment>> {
    if let Some(segs) = v.get("segments").and_then(Value::as_array) {
        let out: Vec<TranscribedSegment> = segs
            .iter()
            .filter_map(|s| {
                let text = s.get("text")?.as_str()?.trim().to_owned();
                if text.is_empty() {
                    return None;
                }
                Some(TranscribedSegment {
                    start_ms: (s.get("start")?.as_f64()? * 1000.0).round() as u64,
                    end_ms: (s.get("end")?.as_f64()? * 1000.0).round() as u64,
                    text,
                    speaker: s.get("speaker").and_then(Value::as_str).map(str::to_owned),
                })
            })
            .collect();
        return Some(out);
    }
    let text = v.get("text")?.as_str()?.trim();
    if text.is_empty() {
        return Some(vec![]);
    }
    Some(vec![TranscribedSegment { start_ms: 0, end_ms: duration_ms, text: text.to_owned(), speaker: None }])
}

#[cfg(test)]
mod tests {
    use dint_net::testing::{MockServer, Reply};

    use super::*;

    fn audio() -> AudioChunk {
        AudioChunk { sample_rate: 16_000, samples: vec![0.1; 16_000] }
    }

    #[test]
    fn cloud_engine_ids() {
        assert_eq!(stt_plugin_id("groq"), "io.dint.stt.groq");
        assert_eq!(cloud_engine_id("openai"), "io.dint.stt.openai/cloud");
        assert!(is_cloud_engine(&cloud_engine_id("custom")));
        assert!(is_cloud_engine("io.dint.stt.groq"));
        assert!(!is_cloud_engine("io.dint.transcribe-cpp/local"));

        let mut reg = dint_plugin::Registry::new();
        reg.load(Arc::new(OpenAiStt::openai("k".into(), &NetConfig::default()))).unwrap();
        assert_eq!(reg.ids("speech-engine"), [cloud_engine_id("openai")]);
    }

    #[test]
    fn uploads_multipart_and_parses_segments() {
        let srv = MockServer::start(vec![Reply::json(
            200,
            r#"{"language":"dutch","text":"Hallo wereld. Tot ziens.","segments":[{"start":0.0,"end":0.5,"text":" Hallo wereld."},{"start":0.5,"end":1.0,"text":" Tot ziens."},{"start":1.0,"end":1.0,"text":" "}]}"#,
        )]);
        let stt = OpenAiStt::new(
            "test",
            "Test",
            &format!("{}/v1", srv.base()),
            Some("sk".into()),
            vec!["whisper-1".into()],
            &NetConfig::default(),
        );
        let opts = TranscribeOptions {
            languages: vec!["nl".into()],
            vocabulary: vec!["Dint".into(), "Tauri".into()],
            diarize: false,
        };
        let segs = stt.engine().transcribe("whisper-1", &audio(), &opts).unwrap();
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[1].start_ms, 500);
        assert_eq!(segs[0].text, "Hallo wereld.");
        let rec = &srv.requests()[0];
        assert_eq!(rec.path, "/v1/audio/transcriptions");
        assert!(rec.header("content-type").unwrap().starts_with("multipart/form-data"));
        assert_eq!(rec.header("authorization").as_deref(), Some("Bearer sk"));
        let body = String::from_utf8_lossy(&rec.body);
        assert!(body.contains("name=\"file\"; filename=\"audio.wav\""));
        assert!(body.contains("RIFF"));
        assert!(body.contains("verbose_json"));
        assert!(body.contains("name=\"language\"\r\n\r\nnl"));
        assert!(body.contains("Dint, Tauri"));
    }

    #[test]
    fn plain_json_fallback_and_empty_audio() {
        let srv = MockServer::start(vec![Reply::json(200, r#"{"text":"Hoi"}"#)]);
        let stt = OpenAiStt::new("t", "T", &srv.base(), None, vec![], &NetConfig::default());
        let segs =
            stt.engine().transcribe("gpt-4o-transcribe", &audio(), &TranscribeOptions::default()).unwrap();
        assert_eq!(
            segs,
            vec![TranscribedSegment { start_ms: 0, end_ms: 1000, text: "Hoi".into(), speaker: None }]
        );
        let body = srv.requests()[0].body_str();
        assert!(!body.contains("language"));
        assert!(srv.requests()[0].header("authorization").is_none());
        assert!(
            stt.engine()
                .transcribe(
                    "m",
                    &AudioChunk { sample_rate: 16_000, samples: vec![] },
                    &TranscribeOptions::default()
                )
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn errors_are_mapped() {
        let srv = MockServer::start(vec![Reply::json(401, "{}")]);
        let stt = OpenAiStt::new("t", "T", &srv.base(), Some("x".into()), vec![], &NetConfig::default());
        assert!(
            stt.engine()
                .transcribe("m", &audio(), &TranscribeOptions::default())
                .unwrap_err()
                .to_string()
                .contains("API key")
        );
    }
}
