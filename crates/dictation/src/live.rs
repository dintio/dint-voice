//! Live insertion (A2): a worker thread feeds audio to a streaming engine
//! and inserts every committed piece right away.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};

use dint_ai::{Pipeline, TextJob};
use dint_core::InsertMethod;
use dint_modes::VoiceMode;
use dint_plugin::{Registry, SpeechStream, Stage, TextContext};

use crate::insert::Inserter;
use crate::{guard, join_words};

pub(crate) enum Msg {
    Samples(Vec<f32>),
    /// Recording stopped: flush the engine and insert the rest.
    Finish,
    /// Discard everything; insert nothing more.
    Cancel,
}

pub(crate) struct LiveOutcome {
    /// Committed text as the engine produced it.
    pub raw: String,
    /// Text actually inserted (after the Normalize stage).
    pub inserted: String,
    /// Normalized text that could not be inserted.
    pub pending: String,
    pub method: Option<InsertMethod>,
    pub engine_error: Option<String>,
    pub insert_error: Option<String>,
    /// Handed back so a fallback can keep using the working method.
    pub inserter: Option<Inserter>,
}

pub(crate) struct LiveWorker {
    tx: Sender<Msg>,
    handle: JoinHandle<LiveOutcome>,
}

impl LiveWorker {
    pub(crate) fn spawn(
        stream: Box<dyn SpeechStream>,
        registry: Arc<RwLock<Registry>>,
        inserter: Inserter,
        ctx: TextContext,
        mode: Option<VoiceMode>,
        cancelled: Arc<AtomicBool>,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let handle = thread::Builder::new().name("dint-dictation-live".into()).spawn(move || {
            let mut w = Worker {
                registry,
                inserter,
                ctx,
                mode,
                cancelled,
                unsent: String::new(),
                out: LiveOutcome {
                    raw: String::new(),
                    inserted: String::new(),
                    pending: String::new(),
                    method: None,
                    engine_error: None,
                    insert_error: None,
                    inserter: None,
                },
            };
            w.run(stream, rx);
            let mut out = w.out;
            out.pending = w.unsent;
            out.inserter = Some(w.inserter);
            out
        })?;
        Ok(Self { tx, handle })
    }

    pub(crate) fn sender(&self) -> Sender<Msg> {
        self.tx.clone()
    }

    /// Flush the engine and wait for the last insertion.
    pub(crate) fn finish(self) -> LiveOutcome {
        let _ = self.tx.send(Msg::Finish);
        self.handle.join().unwrap_or_else(|_| LiveOutcome {
            raw: String::new(),
            inserted: String::new(),
            pending: String::new(),
            method: None,
            engine_error: Some("live transcription crashed".into()),
            insert_error: None,
            inserter: None,
        })
    }

    /// Stop without waiting; the worker exits on its own.
    pub(crate) fn cancel(self) {
        let _ = self.tx.send(Msg::Cancel);
    }
}

struct Worker {
    registry: Arc<RwLock<Registry>>,
    inserter: Inserter,
    ctx: TextContext,
    mode: Option<VoiceMode>,
    cancelled: Arc<AtomicBool>,
    /// Normalized text whose insertion failed; retried with the next piece.
    unsent: String,
    out: LiveOutcome,
}

impl Worker {
    fn run(&mut self, stream: Box<dyn SpeechStream>, rx: Receiver<Msg>) {
        let mut stream = Some(stream);
        let mut pending: Option<Msg> = None;
        loop {
            let msg = match pending.take() {
                Some(m) => m,
                // Every sender gone without Finish: treat as cancelled.
                None => rx.recv().unwrap_or(Msg::Cancel),
            };
            match msg {
                Msg::Samples(mut samples) => {
                    // Coalesce whatever queued up while the engine was busy.
                    while let Ok(m) = rx.try_recv() {
                        match m {
                            Msg::Samples(more) => samples.extend(more),
                            other => {
                                pending = Some(other);
                                break;
                            }
                        }
                    }
                    let Some(st) = stream.as_mut() else { continue };
                    match guard("speech engine", || st.push(&samples).map_err(|e| e.to_string())) {
                        Ok(update) => self.commit(&update.committed),
                        Err(e) => {
                            tracing::warn!(%e, "live transcription failed");
                            self.out.engine_error = Some(e);
                            stream = None;
                        }
                    }
                }
                Msg::Finish => {
                    if let Some(st) = stream.take() {
                        match guard("speech engine", || st.finish().map_err(|e| e.to_string())) {
                            Ok(update) => self.commit(&update.committed),
                            Err(e) => {
                                tracing::warn!(%e, "finishing live transcription failed");
                                self.out.engine_error = Some(e);
                            }
                        }
                    }
                    return;
                }
                Msg::Cancel => return,
            }
        }
    }

    fn commit(&mut self, piece: &str) {
        let piece = piece.trim_matches(' ');
        if piece.is_empty() || self.cancelled.load(Ordering::SeqCst) {
            return;
        }
        let raw_add = join_words(&self.out.raw, piece);
        self.out.raw.push_str(&raw_add);

        let before = format!("{}{}", self.out.inserted, self.unsent);
        let mut ctx = self.ctx.clone();
        ctx.text_before = Some(before.clone());
        // Live text only gets the Normalize stage (no LLM): it is typed right away.
        let job = TextJob {
            ctx,
            mode: self.mode.as_ref(),
            pipeline: Pipeline::Stages(&[Stage::Normalize]),
            ..TextJob::new(piece)
        };
        let text = job.run(Some(&self.registry), None).text;
        let add = join_words(&before, &text);
        self.unsent.push_str(&add);
        if self.unsent.is_empty() {
            return;
        }
        match self.inserter.insert(&self.unsent) {
            Ok(method) => {
                self.out.inserted.push_str(&std::mem::take(&mut self.unsent));
                self.out.method = Some(method);
                self.out.insert_error = None;
            }
            Err(e) => {
                tracing::warn!(%e, "live insertion failed, will retry with the next piece");
                self.out.insert_error = Some(e);
            }
        }
    }
}
