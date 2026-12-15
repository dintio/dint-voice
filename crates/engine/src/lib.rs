//! Speech recognition with transcribe-cpp and model management (built-in speech-engine plugin).
//!
//! [`TranscribeCpp`] registers one [`SpeechEngine`] (`io.dint.transcribe-cpp/local`)
//! that runs GGUF models from the [`models`] catalog fully on-device. The host
//! passes 16 kHz mono f32 audio ([`SAMPLE_RATE`]).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use dint_plugin::{
    AudioChunk, ModelInfo, Plugin, PluginError, PluginManifest, Registrar, Result, SpeechEngine,
    SpeechStream, StreamUpdate, TranscribeOptions, TranscribedSegment,
};
use transcribe_cpp as tc;

pub mod diarize;
pub mod models;
pub mod ratings;

pub use diarize::{SpeakerTurn, assign_speakers, default_diarize_model_id, diarize_catalog};
pub use models::{CatalogModel, catalog, default_model_id, download, fetch, is_installed};
pub use ratings::{SpeechRating, rating as speech_rating};

pub const PLUGIN_ID: &str = "io.dint.transcribe-cpp";
/// Id of the registered speech engine (full id `io.dint.transcribe-cpp/local`).
pub const ENGINE_ID: &str = "local";
/// Registry id of the on-device speech engine (`io.dint.transcribe-cpp/local`).
pub fn local_engine_id() -> String {
    format!("{PLUGIN_ID}/{ENGINE_ID}")
}
/// Sample rate the engine expects (mono f32).
pub const SAMPLE_RATE: u32 = 16_000;

/// Built-in plugin providing local speech recognition.
pub struct TranscribeCpp {
    manifest: PluginManifest,
    engine: Arc<LocalEngine>,
}

impl TranscribeCpp {
    /// `models_dir` holds the downloaded GGUF files (see [`models::download`]).
    pub fn new(models_dir: PathBuf) -> Self {
        Self {
            manifest: PluginManifest::builtin(PLUGIN_ID, "Speech recognition (transcribe-cpp)", &[]),
            engine: Arc::new(LocalEngine { models_dir, loaded: Mutex::new(HashMap::new()) }),
        }
    }

    /// Loads `model` now so the first dictation does not pay the load time.
    /// Blocking (hundreds of ms to seconds); call from a background thread.
    pub fn preload(&self, model: &str) -> Result<()> {
        self.engine.model(model).map(|_| ())
    }

    /// Drops all cached models (e.g. after the user deletes or switches models).
    pub fn unload_all(&self) {
        self.engine.loaded.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }

    /// The engine as a trait object, for hosts that want to use it without the registry.
    pub fn engine(&self) -> Arc<dyn SpeechEngine> {
        self.engine.clone()
    }
}

impl Plugin for TranscribeCpp {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }
    fn register(&self, r: &mut Registrar<'_>) -> Result<()> {
        r.speech_engine(ENGINE_ID, self.engine.clone())
    }
    /// Free the models before the process exits: ggml's Metal device destructor (run from
    /// `exit()`) aborts when a model still holds GPU residency sets.
    fn shutdown(&self) {
        self.unload_all();
    }
}

struct LocalEngine {
    models_dir: PathBuf,
    /// Loaded models by catalog id. `tc::Model` is an `Arc` handle, cheap to clone.
    loaded: Mutex<HashMap<String, tc::Model>>,
}

fn failed(msg: impl Into<String>) -> PluginError {
    PluginError::Failed(msg.into())
}

fn tc_err(context: &str, e: tc::Error) -> PluginError {
    PluginError::Failed(format!("{context}: {e}"))
}

impl LocalEngine {
    fn resolve(&self, model: &str) -> Result<CatalogModel> {
        let id = if model.is_empty() { default_model_id() } else { model };
        models::find(id).ok_or_else(|| failed(format!("unknown speech model '{id}'")))
    }

    fn model(&self, model: &str) -> Result<(CatalogModel, tc::Model)> {
        let entry = self.resolve(model)?;
        let mut loaded = self.loaded.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(m) = loaded.get(entry.id) {
            return Ok((entry, m.clone()));
        }
        if !is_installed(&self.models_dir, entry.id) {
            return Err(failed(format!("speech model '{}' is not downloaded", entry.id)));
        }
        let path = models::model_path(&self.models_dir, &entry);
        let started = std::time::Instant::now();
        let m = tc::Model::load(&path)
            .map_err(|e| tc_err(&format!("cannot load speech model '{}'", entry.id), e))?;
        tracing::info!(
            model = entry.id,
            arch = %m.arch(),
            backend = %m.backend(),
            ms = started.elapsed().as_millis() as u64,
            "speech model loaded"
        );
        loaded.insert(entry.id.to_owned(), m.clone());
        Ok((entry, m))
    }

    fn run_options(
        model: &tc::Model,
        opts: &TranscribeOptions,
        timestamps: tc::TimestampKind,
    ) -> tc::RunOptions {
        let vocabulary =
            if model.supports(tc::Feature::Vocabulary) { opts.vocabulary.clone() } else { Vec::new() };
        tc::RunOptions {
            // One expected language becomes a hint; none or several means auto-detect.
            language: match opts.languages.as_slice() {
                [one] => Some(one.clone()),
                _ => None,
            },
            timestamps,
            vocabulary,
            ..Default::default()
        }
    }
}

fn check_rate(sample_rate: u32) -> Result<()> {
    if sample_rate == SAMPLE_RATE {
        Ok(())
    } else {
        Err(failed(format!("speech engine expects {SAMPLE_RATE} Hz audio, got {sample_rate} Hz")))
    }
}

impl SpeechEngine for LocalEngine {
    fn name(&self) -> &str {
        "On-device (transcribe.cpp)"
    }

    fn models(&self) -> Vec<ModelInfo> {
        catalog()
            .into_iter()
            .filter(|m| is_installed(&self.models_dir, m.id))
            .map(|m| ModelInfo {
                id: m.id.to_owned(),
                name: m.name.to_owned(),
                vision: false,
                languages: m.languages.iter().map(|l| (*l).to_owned()).collect(),
                streaming: m.streaming,
            })
            .collect()
    }

    fn transcribe(
        &self,
        model: &str,
        audio: &AudioChunk,
        opts: &TranscribeOptions,
    ) -> Result<Vec<TranscribedSegment>> {
        check_rate(audio.sample_rate)?;
        if audio.samples.is_empty() {
            return Ok(Vec::new());
        }
        let (entry, m) = self.model(model)?;
        let max_ts = m.capabilities().map(|c| c.max_timestamp_kind).unwrap_or(tc::TimestampKind::None);
        let ts = if max_ts == tc::TimestampKind::None {
            tc::TimestampKind::None
        } else {
            tc::TimestampKind::Segment
        };
        let run = Self::run_options(&m, opts, ts);
        let mut session = m.session().map_err(|e| tc_err("cannot start speech session", e))?;
        let result = match session.run(&audio.samples, &run) {
            Ok(r) => r,
            Err(tc::Error::Busy(_)) => {
                return Err(failed(format!(
                    "speech model '{}' is busy with a live stream; finish it first",
                    entry.id
                )));
            }
            Err(e) => return Err(tc_err(&format!("transcription with '{}' failed", entry.id), e)),
        };
        let duration_ms = audio.samples.len() as u64 * 1000 / u64::from(SAMPLE_RATE);
        let mut segments: Vec<TranscribedSegment> = result
            .segments
            .iter()
            .filter(|s| !s.text.trim().is_empty())
            .map(|s| TranscribedSegment {
                start_ms: s.t0_ms.max(0) as u64,
                end_ms: (s.t1_ms.max(0) as u64).max(s.t0_ms.max(0) as u64),
                text: s.text.trim().to_owned(),
                speaker: None,
            })
            .collect();
        if segments.is_empty() && !result.text.trim().is_empty() {
            segments.push(TranscribedSegment {
                start_ms: 0,
                end_ms: duration_ms,
                text: result.text.trim().to_owned(),
                speaker: None,
            });
        }
        Ok(segments)
    }

    fn stream(&self, model: &str, opts: &TranscribeOptions) -> Result<Option<Box<dyn SpeechStream>>> {
        let (entry, m) = self.model(model)?;
        let caps = m.capabilities().map_err(|e| tc_err("cannot read model capabilities", e))?;
        if !entry.streaming || !caps.supports_streaming {
            return Ok(None);
        }
        let run = Self::run_options(&m, opts, tc::TimestampKind::None);
        Ok(Some(Box::new(LiveStream::start(entry.id, m, run)?)))
    }
}

/// `tc::Stream` borrows its `Session`, so the pair lives on a dedicated worker
/// thread and the `SpeechStream` talks to it over channels.
struct LiveStream {
    tx: Sender<Cmd>,
    rx: Receiver<Result<tc::StreamText>>,
    worker: Option<JoinHandle<()>>,
    committed_len: usize,
}

enum Cmd {
    Push(Vec<f32>),
    Finish,
}

impl LiveStream {
    fn start(id: &'static str, model: tc::Model, run: tc::RunOptions) -> Result<Self> {
        let (tx, cmd_rx) = mpsc::channel::<Cmd>();
        let (out_tx, rx) = mpsc::channel::<Result<tc::StreamText>>();
        let worker = std::thread::Builder::new()
            .name(format!("stt-stream-{id}"))
            .spawn(move || {
                let mut session = match model.session() {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = out_tx.send(Err(tc_err("cannot start speech session", e)));
                        return;
                    }
                };
                let mut stream = match session.stream(&run, &tc::StreamOptions::default()) {
                    Ok(s) => s,
                    Err(tc::Error::Busy(_)) => {
                        let _ = out_tx
                            .send(Err(failed(format!("speech model '{id}' already has a live stream"))));
                        return;
                    }
                    Err(e) => {
                        let _ = out_tx.send(Err(tc_err("cannot start live transcription", e)));
                        return;
                    }
                };
                // Signal readiness.
                if out_tx.send(Ok(tc::StreamText::default())).is_err() {
                    return;
                }
                while let Ok(cmd) = cmd_rx.recv() {
                    match cmd {
                        Cmd::Push(samples) => {
                            let r = stream
                                .feed(&samples)
                                .map(|_| stream.text())
                                .map_err(|e| tc_err("live transcription failed", e));
                            if out_tx.send(r).is_err() {
                                return;
                            }
                        }
                        Cmd::Finish => {
                            let r = stream
                                .finalize()
                                .map(|_| stream.text())
                                .map_err(|e| tc_err("live transcription failed", e));
                            let _ = out_tx.send(r);
                            return;
                        }
                    }
                }
                // Sender dropped without finish: dropping `stream` abandons it.
            })
            .map_err(|e| failed(format!("cannot spawn stream thread: {e}")))?;
        let mut me = Self { tx, rx, worker: Some(worker), committed_len: 0 };
        // Wait for the worker to report that the stream began.
        me.recv()?;
        Ok(me)
    }

    fn recv(&mut self) -> Result<tc::StreamText> {
        match self.rx.recv() {
            Ok(r) => r,
            Err(_) => {
                let panicked = self.worker.take().map(|w| w.join().is_err()).unwrap_or(false);
                Err(failed(if panicked {
                    "live transcription thread panicked"
                } else {
                    "live transcription stopped"
                }))
            }
        }
    }

    fn update(&mut self, text: tc::StreamText) -> StreamUpdate {
        // `committed` is append-only; report only what is new since last time.
        let committed = text.committed.get(self.committed_len..).unwrap_or_default().to_owned();
        self.committed_len = text.committed.len().max(self.committed_len);
        StreamUpdate { committed, tentative: text.tentative }
    }
}

impl SpeechStream for LiveStream {
    fn push(&mut self, samples: &[f32]) -> Result<StreamUpdate> {
        self.tx.send(Cmd::Push(samples.to_vec())).map_err(|_| failed("live transcription stopped"))?;
        let text = self.recv()?;
        Ok(self.update(text))
    }

    fn finish(mut self: Box<Self>) -> Result<StreamUpdate> {
        self.tx.send(Cmd::Finish).map_err(|_| failed("live transcription stopped"))?;
        let text = self.recv()?;
        let mut update = self.update(text);
        // After finalize everything is final.
        if !update.tentative.is_empty() {
            update.committed.push_str(&update.tentative);
            update.tentative.clear();
        }
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
        Ok(update)
    }
}

impl Drop for LiveStream {
    fn drop(&mut self) {
        // Closing the channel ends the worker; it drops (abandons) the stream.
        let (dead_tx, _) = mpsc::channel();
        drop(std::mem::replace(&mut self.tx, dead_tx));
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dint_plugin::Registry;

    #[test]
    fn registers_local_engine() {
        let dir = tempfile::tempdir().unwrap();
        let mut reg = Registry::new();
        reg.load(Arc::new(TranscribeCpp::new(dir.path().to_path_buf()))).unwrap();
        assert_eq!(local_engine_id(), "io.dint.transcribe-cpp/local");
        let engine = reg.speech_engine(&local_engine_id()).expect("engine registered");
        assert!(engine.models().is_empty(), "nothing installed yet");
    }

    #[test]
    fn errors_are_clear() {
        let dir = tempfile::tempdir().unwrap();
        let p = TranscribeCpp::new(dir.path().to_path_buf());
        let e = p.preload(default_model_id()).unwrap_err().to_string();
        assert!(e.contains("not downloaded"), "{e}");
        let e = p.preload("bogus").unwrap_err().to_string();
        assert!(e.contains("unknown speech model"), "{e}");
        let audio = AudioChunk { sample_rate: 44_100, samples: vec![0.0; 10] };
        let e = p.engine().transcribe("", &audio, &TranscribeOptions::default()).unwrap_err().to_string();
        assert!(e.contains("16000 Hz"), "{e}");
        assert!(p.engine().stream("", &TranscribeOptions::default()).is_err());
    }

    #[test]
    fn committed_is_reported_as_delta() {
        // Exercise the delta logic without a model.
        let (tx, _rx_cmd) = mpsc::channel();
        let (_tx_out, rx) = mpsc::channel();
        let mut s = LiveStream { tx, rx, worker: None, committed_len: 0 };
        let t = |c: &str, t: &str| tc::StreamText {
            full: format!("{c}{t}"),
            committed: c.into(),
            tentative: t.into(),
        };
        assert_eq!(s.update(t("", "hal")), StreamUpdate { committed: "".into(), tentative: "hal".into() });
        assert_eq!(
            s.update(t("Hallo ", "dit")),
            StreamUpdate { committed: "Hallo ".into(), tentative: "dit".into() }
        );
        assert_eq!(
            s.update(t("Hallo dit is ", "een")),
            StreamUpdate { committed: "dit is ".into(), tentative: "een".into() }
        );
    }
}
