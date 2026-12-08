//! Process plugins: a separate executable, in any language, that speaks
//! newline-delimited JSON-RPC 2.0 over stdin/stdout. Logs go to stderr.
//!
//! Host → plugin requests:
//!
//! | method | params | result |
//! |---|---|---|
//! | `initialize` | `{ api_version, plugin_id, settings, data_dir }` | `{}` |
//! | `text.process` | `{ text, context }` | `{ text }` |
//! | `command.match` | `{ text, context }` | `{ action }` or `{ action: null }` |
//! | `llm.models` | `{}` | `{ models: [ModelInfo] }` |
//! | `llm.complete` | `CompletionRequest` | `CompletionResponse` |
//! | `export.meeting` | `MeetingExport` | `{}` |
//! | `event` | `Event` | `{}` |
//! | `shutdown` | `{}` | `{}` (then the plugin exits) |
//!
//! One request at a time per plugin; a request that exceeds the manifest
//! `timeout_ms` kills the process, which is restarted on the next call.
//! See docs/PLUGINS.md for a full example.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::capability::*;
use crate::types::*;
use crate::{
    Capability, Event, EventKind, Plugin, PluginError, PluginManifest, Registrar, Result, Runtime, Stage,
};

/// Plugin loaded from a directory with a `plugin.toml` and a process runtime.
pub struct ProcessPlugin {
    manifest: PluginManifest,
    conn: Arc<Connection>,
}

impl ProcessPlugin {
    /// `settings` are the user's values for the manifest's settings
    /// (secrets resolved from the keychain by the host).
    pub fn new(
        dir: &Path,
        manifest: PluginManifest,
        settings: HashMap<String, Value>,
        data_dir: PathBuf,
    ) -> Result<Self> {
        let Runtime::Process { command, args, timeout_ms } = &manifest.runtime else {
            return Err(PluginError::Manifest("not a process plugin".into()));
        };
        let program = if command.starts_with("./") || command.starts_with("../") {
            dir.join(command)
        } else {
            PathBuf::from(command)
        };
        let conn = Connection {
            program,
            args: args.clone(),
            cwd: dir.to_owned(),
            timeout: Duration::from_millis(*timeout_ms),
            init: json!({
                "api_version": crate::API_VERSION.to_string(),
                "plugin_id": manifest.id,
                "settings": settings,
                "data_dir": data_dir,
            }),
            state: Mutex::new(None),
            plugin: manifest.id.clone(),
        };
        Ok(Self { manifest, conn: Arc::new(conn) })
    }
}

impl Plugin for ProcessPlugin {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }

    fn register(&self, r: &mut Registrar<'_>) -> Result<()> {
        // Start eagerly so a broken plugin fails at load time, not mid-dictation.
        self.conn.ensure_started()?;
        for (i, cap) in self.manifest.provides.iter().enumerate() {
            let conn = self.conn.clone();
            match cap {
                Capability::TextProcessor { stage, priority } => r.text_processor(
                    &format!("text-processor-{i}"),
                    *priority,
                    Arc::new(RemoteProcessor { conn, stage: *stage }),
                )?,
                Capability::LlmProvider { name } => {
                    r.llm_provider(&format!("llm-{i}"), Arc::new(RemoteLlm { conn, name: name.clone() }))?
                }
                Capability::VoiceCommand => {
                    r.voice_command(&format!("command-{i}"), 50, Arc::new(RemoteCommand { conn }))?
                }
                Capability::Exporter { name } => r.exporter(
                    &format!("exporter-{i}"),
                    Arc::new(RemoteExporter { conn, name: name.clone() }),
                )?,
                Capability::EventSubscriber { events } => r.event_subscriber(
                    &format!("events-{i}"),
                    Arc::new(RemoteSubscriber { conn, events: events.clone() }),
                )?,
            }
        }
        Ok(())
    }

    fn shutdown(&self) {
        self.conn.stop();
    }
}

struct Running {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<std::io::Result<String>>,
    next_id: u64,
}

struct Connection {
    program: PathBuf,
    args: Vec<String>,
    cwd: PathBuf,
    timeout: Duration,
    init: Value,
    state: Mutex<Option<Running>>,
    plugin: String,
}

impl Connection {
    fn ensure_started(&self) -> Result<()> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.is_none() {
            *state = Some(self.spawn()?);
            let init = self.init.clone();
            if let Err(e) = Self::request_locked(&mut state, &self.plugin, self.timeout, "initialize", init) {
                Self::kill(&mut state);
                return Err(e);
            }
        }
        Ok(())
    }

    fn spawn(&self) -> Result<Running> {
        let mut child = Command::new(&self.program)
            .args(&self.args)
            .current_dir(&self.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| PluginError::Process(format!("cannot start {}: {e}", self.program.display())))?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");

        let (tx, lines) = mpsc::channel();
        std::thread::Builder::new().name(format!("plugin-out:{}", self.plugin)).spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if tx.send(line).is_err() {
                    break;
                }
            }
        })?;
        let plugin = self.plugin.clone();
        std::thread::Builder::new().name(format!("plugin-err:{}", self.plugin)).spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(|l| l.ok()) {
                tracing::info!(target: "dint_plugin::process", plugin = %plugin, "{line}");
            }
        })?;
        tracing::debug!(plugin = %self.plugin, program = %self.program.display(), "plugin process started");
        Ok(Running { child, stdin, lines, next_id: 1 })
    }

    fn request<T: DeserializeOwned>(&self, method: &str, params: impl Serialize) -> Result<T> {
        self.ensure_started()?;
        let params = serde_json::to_value(params).map_err(|e| PluginError::Protocol(e.to_string()))?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let result = Self::request_locked(&mut state, &self.plugin, self.timeout, method, params);
        if matches!(result, Err(PluginError::Timeout(_) | PluginError::Process(_))) {
            Self::kill(&mut state);
        }
        serde_json::from_value(result?).map_err(|e| PluginError::Protocol(format!("{method}: {e}")))
    }

    fn request_locked(
        state: &mut Option<Running>,
        plugin: &str,
        timeout: Duration,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        let run = state.as_mut().ok_or_else(|| PluginError::Process("not running".into()))?;
        let id = run.next_id;
        run.next_id += 1;
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let mut line = serde_json::to_string(&msg).map_err(|e| PluginError::Protocol(e.to_string()))?;
        line.push('\n');
        run.stdin
            .write_all(line.as_bytes())
            .and_then(|_| run.stdin.flush())
            .map_err(|e| PluginError::Process(format!("{plugin}: write failed: {e}")))?;

        let deadline = std::time::Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let line = match run.lines.recv_timeout(left) {
                Ok(Ok(l)) => l,
                Ok(Err(e)) => return Err(PluginError::Process(format!("{plugin}: read failed: {e}"))),
                Err(RecvTimeoutError::Timeout) => return Err(PluginError::Timeout(timeout)),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(PluginError::Process(format!("{plugin}: process exited")));
                }
            };
            if line.trim().is_empty() {
                continue;
            }
            let v: Value = serde_json::from_str(&line)
                .map_err(|e| PluginError::Protocol(format!("{plugin}: invalid JSON on stdout: {e}")))?;
            if v.get("id").and_then(Value::as_u64) != Some(id) {
                tracing::warn!(plugin, "ignoring stale or unsolicited message");
                continue;
            }
            if let Some(err) = v.get("error") {
                let msg = err.get("message").and_then(Value::as_str).unwrap_or("plugin error");
                return Err(PluginError::Failed(msg.to_owned()));
            }
            return Ok(v.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    fn kill(state: &mut Option<Running>) {
        if let Some(mut run) = state.take() {
            let _ = run.child.kill();
            let _ = run.child.wait();
        }
    }

    fn stop(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.is_some() {
            let _ =
                Self::request_locked(&mut state, &self.plugin, Duration::from_secs(2), "shutdown", json!({}));
            if let Some(run) = state.as_mut() {
                // Give the process a moment to exit on its own.
                for _ in 0..20 {
                    if matches!(run.child.try_wait(), Ok(Some(_))) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            Self::kill(&mut state);
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::kill(&mut state);
    }
}

#[derive(serde::Deserialize)]
struct TextResult {
    text: String,
}

#[derive(serde::Deserialize)]
struct ActionResult {
    action: Option<CommandAction>,
}

#[derive(serde::Deserialize)]
struct ModelsResult {
    models: Vec<ModelInfo>,
}

struct RemoteProcessor {
    conn: Arc<Connection>,
    stage: Stage,
}

impl TextProcessor for RemoteProcessor {
    fn stage(&self) -> Stage {
        self.stage
    }
    fn process(&self, text: &str, ctx: &TextContext) -> Result<String> {
        let r: TextResult = self.conn.request("text.process", json!({ "text": text, "context": ctx }))?;
        Ok(r.text)
    }
}

struct RemoteCommand {
    conn: Arc<Connection>,
}

impl VoiceCommand for RemoteCommand {
    fn matches(&self, text: &str, ctx: &TextContext) -> Result<Option<CommandAction>> {
        let r: ActionResult = self.conn.request("command.match", json!({ "text": text, "context": ctx }))?;
        Ok(r.action)
    }
}

struct RemoteLlm {
    conn: Arc<Connection>,
    name: String,
}

impl LlmProvider for RemoteLlm {
    fn name(&self) -> &str {
        &self.name
    }
    fn models(&self) -> Result<Vec<ModelInfo>> {
        let r: ModelsResult = self.conn.request("llm.models", json!({}))?;
        Ok(r.models)
    }
    fn complete(&self, request: &CompletionRequest) -> Result<CompletionResponse> {
        self.conn.request("llm.complete", request)
    }
}

struct RemoteExporter {
    conn: Arc<Connection>,
    name: String,
}

impl Exporter for RemoteExporter {
    fn name(&self) -> &str {
        &self.name
    }
    fn export(&self, meeting: &MeetingExport) -> Result<()> {
        let _: Value = self.conn.request("export.meeting", meeting)?;
        Ok(())
    }
}

struct RemoteSubscriber {
    conn: Arc<Connection>,
    events: Vec<EventKind>,
}

impl EventSubscriber for RemoteSubscriber {
    fn events(&self) -> &[EventKind] {
        &self.events
    }
    fn on_event(&self, event: &Event) -> Result<()> {
        let _: Value = self.conn.request("event", event)?;
        Ok(())
    }
}
