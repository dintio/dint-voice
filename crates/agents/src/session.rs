//! Runs one agent session: a thread owns the [`Codec`] and the transport (a child process over
//! stdio JSONL, or a loopback WebSocket) and turns everything into [`AgentEvent`]s for a sink.
//!
//! All codec calls happen on that one thread, so codecs need no locking; the person's actions
//! (prompt, decide, interrupt) arrive through a channel.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::acp::{self, AcpCodec};
use crate::claude::{self, ClaudeCodec};
use crate::codec::{Codec, CodecError, Frame, LaunchSpec, Step};
use crate::codex::{self, CodexCodec};
use crate::model::{AgentEvent, AgentKind, Decision, SessionOptions};
use crate::sevi::{RemoteInfo, SeviCodec};

/// Largest accepted line / frame from an agent (bytes). Longer lines are dropped.
pub const MAX_FRAME_BYTES: usize = 16 << 20;

/// Where session events go: `(event)`; called on the session thread.
pub type EventSink = Box<dyn Fn(AgentEvent) + Send>;

/// Something the session thread acts on.
enum Input {
    Prompt(String, Sender<Result<(), CodecError>>),
    Decide(String, Decision, Sender<Result<(), CodecError>>),
    Interrupt,
    Frame(Frame),
    Closed(String),
    Shutdown,
}

/// Handle to a running session. Dropping it stops the agent.
pub struct SessionHandle {
    tx: Sender<Input>,
    thread: Option<JoinHandle<()>>,
}

impl SessionHandle {
    /// Sends a prompt.
    pub fn prompt(&self, text: &str) -> Result<(), CodecError> {
        self.ask(|reply| Input::Prompt(text.to_owned(), reply))
    }

    /// Answers a permission request.
    pub fn decide(&self, request_id: &str, decision: Decision) -> Result<(), CodecError> {
        self.ask(|reply| Input::Decide(request_id.to_owned(), decision, reply))
    }

    /// Stops the running turn.
    pub fn interrupt(&self) {
        let _ = self.tx.send(Input::Interrupt);
    }

    fn ask(&self, make: impl FnOnce(Sender<Result<(), CodecError>>) -> Input) -> Result<(), CodecError> {
        let (reply, rx) = mpsc::channel();
        self.tx.send(make(reply)).map_err(|_| CodecError::NotReady("the session has ended".into()))?;
        rx.recv_timeout(Duration::from_secs(10))
            .map_err(|_| CodecError::NotReady("the session did not answer".into()))?
    }
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        let _ = self.tx.send(Input::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The program to start for a stdio agent: `DINT_AGENT_<KIND>_BIN` (absolute path) wins over
/// the name on `PATH`, e.g. `DINT_AGENT_CODEX_BIN=/opt/homebrew/bin/codex`.
fn program_for(kind: AgentKind, spec: &LaunchSpec) -> String {
    let var = format!("DINT_AGENT_{}_BIN", kind.id().replace('-', "_").to_uppercase());
    std::env::var(var)
        .ok()
        .filter(|p| std::path::Path::new(p).is_absolute())
        .unwrap_or_else(|| spec.program.clone())
}

/// Starts a session of `kind`. Fails fast when the agent cannot be started (not installed,
/// Sevi Desktop not reachable); later failures arrive as [`AgentEvent::Error`].
pub fn start(kind: AgentKind, opts: SessionOptions, sink: EventSink) -> Result<SessionHandle, String> {
    if !opts.cwd.is_absolute() || !opts.cwd.is_dir() {
        return Err(format!("working directory {} does not exist", opts.cwd.display()));
    }
    let (tx, rx) = mpsc::channel();
    let (codec, transport): (Box<dyn Codec>, Transport) = match kind {
        AgentKind::ClaudeCode => {
            let spec = claude::launch(&opts);
            (Box::new(ClaudeCodec::new()), spawn_stdio(kind, &spec, &opts, tx.clone())?)
        }
        AgentKind::Codex => {
            let spec = codex::launch(&opts);
            let t = spawn_stdio(kind, &spec, &opts, tx.clone())?;
            (Box::new(CodexCodec::new(opts)), t)
        }
        AgentKind::Gemini => {
            let spec = acp::gemini_launch(&opts);
            let t = spawn_stdio(kind, &spec, &opts, tx.clone())?;
            (Box::new(AcpCodec::new(kind, opts)), t)
        }
        AgentKind::SeviDesktop => {
            let path = RemoteInfo::default_path().ok_or("no home directory")?;
            let info = RemoteInfo::load(&path)?;
            let t = connect_ws(&info, tx.clone())?;
            (Box::new(SeviCodec::new(opts)), t)
        }
    };
    let thread = std::thread::Builder::new()
        .name(format!("agent-{kind}"))
        .spawn(move || run(codec, transport, rx, sink))
        .map_err(|e| e.to_string())?;
    Ok(SessionHandle { tx, thread: Some(thread) })
}

/// Starts a session on a codec and an already connected transport (tests, custom agents).
pub fn start_with(
    codec: Box<dyn Codec>,
    transport: Transport,
    rx: Receiver<FrameIn>,
    sink: EventSink,
) -> SessionHandle {
    let (tx, inputs) = mpsc::channel();
    let pump = tx.clone();
    std::thread::spawn(move || {
        for f in rx {
            let input = match f {
                FrameIn::Frame(f) => Input::Frame(f),
                FrameIn::Closed(why) => Input::Closed(why),
            };
            if pump.send(input).is_err() {
                break;
            }
        }
    });
    let thread = std::thread::spawn(move || run(codec, transport, inputs, sink));
    SessionHandle { tx, thread: Some(thread) }
}

/// A frame or the end of a transport, for [`start_with`].
pub enum FrameIn {
    /// A frame from the agent.
    Frame(Frame),
    /// The agent went away.
    Closed(String),
}

/// Writes one frame to the agent.
type WriteFn = Box<dyn FnMut(&Frame) -> std::io::Result<()> + Send>;

/// Writes frames to the agent.
pub struct Transport {
    write: WriteFn,
    /// Keeps the child process (killed on drop) or the socket thread alive.
    _keep: Box<dyn Send>,
}

impl Transport {
    /// A transport from a write function and something to keep alive with it.
    pub fn new(
        write: impl FnMut(&Frame) -> std::io::Result<()> + Send + 'static,
        keep: impl Send + 'static,
    ) -> Self {
        Self { write: Box::new(write), _keep: Box::new(keep) }
    }
}

fn run(mut codec: Box<dyn Codec>, mut transport: Transport, rx: Receiver<Input>, sink: EventSink) {
    let kind = codec.kind();
    let apply = |step: Step, transport: &mut Transport| -> bool {
        for frame in &step.send {
            if let Err(e) = (transport.write)(frame) {
                sink(AgentEvent::Exited { message: format!("{} went away ({e})", kind.label()) });
                return false;
            }
        }
        for event in step.events {
            sink(event);
        }
        true
    };
    if !apply(codec.open(), &mut transport) {
        return;
    }
    loop {
        let input = match rx.recv_timeout(Duration::from_secs(3600)) {
            Ok(i) => i,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let ok = match input {
            Input::Prompt(text, reply) => match codec.prompt(&text) {
                Ok(step) => {
                    let _ = reply.send(Ok(()));
                    apply(step, &mut transport)
                }
                Err(e) => {
                    let _ = reply.send(Err(e));
                    true
                }
            },
            Input::Decide(id, decision, reply) => match codec.decide(&id, decision) {
                Ok(step) => {
                    let _ = reply.send(Ok(()));
                    apply(step, &mut transport)
                }
                Err(e) => {
                    let _ = reply.send(Err(e));
                    true
                }
            },
            Input::Interrupt => apply(codec.interrupt(), &mut transport),
            Input::Frame(frame) => apply(codec.receive(frame), &mut transport),
            Input::Closed(why) => {
                apply(
                    Step::events([AgentEvent::Exited { message: format!("{} exited: {why}", kind.label()) }]),
                    &mut transport,
                );
                false
            }
            Input::Shutdown => return,
        };
        if !ok {
            // Drain until shutdown so callers get "ended" instead of hanging.
            for input in rx.iter() {
                match input {
                    Input::Prompt(_, r) | Input::Decide(_, _, r) => {
                        let _ = r.send(Err(CodecError::NotReady("the session has ended".into())));
                    }
                    Input::Shutdown => return,
                    _ => {}
                }
            }
            return;
        }
    }
}

fn spawn_stdio(
    kind: AgentKind,
    spec: &LaunchSpec,
    opts: &SessionOptions,
    tx: Sender<Input>,
) -> Result<Transport, String> {
    let program = program_for(kind, spec);
    let tool = if std::path::Path::new(&program).is_absolute() {
        let sha =
            dint_exec::sha256_file(std::path::Path::new(&program)).map_err(|e| format!("{program}: {e}"))?;
        dint_exec::ApprovedTool::new(kind.id(), &program, sha)
    } else {
        dint_exec::approve_from_path(kind.id(), &program, None).map_err(|_| install_hint(kind))?
    };
    let vars: Vec<&str> = spec.env_passthrough.iter().map(String::as_str).collect();
    let tool = tool.with_env_passthrough(&vars);
    let registry = dint_exec::ToolRegistry::new();
    registry.register(tool).map_err(|e| e.to_string())?;
    let args: Vec<OsString> = spec.args.iter().map(OsString::from).collect();
    let spawn = dint_exec::SpawnOptions::default()
        .stdin(dint_exec::Stdio::Piped)
        .stdout(dint_exec::Stdio::Piped)
        .current_dir(&opts.cwd);
    let mut child = registry.spawn(&kind.id().into(), &args, spawn).map_err(|e| e.to_string())?;
    let mut stdin = child.take_stdin().ok_or("no stdin")?;
    let stdout = child.take_stdout().ok_or("no stdout")?;
    std::thread::Builder::new()
        .name(format!("agent-{kind}-stdout"))
        .spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.by_ref().take(MAX_FRAME_BYTES as u64 + 1).read_line(&mut line) {
                    Ok(0) => {
                        let _ = tx.send(Input::Closed("end of output".into()));
                        return;
                    }
                    Ok(_) if line.len() > MAX_FRAME_BYTES => {
                        tracing::warn!(agent = %kind, "dropping an oversized line");
                        // skip the rest of this line
                        let mut rest = Vec::new();
                        let _ = reader.read_until(b'\n', &mut rest);
                    }
                    Ok(_) => match serde_json::from_str::<Frame>(line.trim()) {
                        Ok(frame) => {
                            if tx.send(Input::Frame(frame)).is_err() {
                                return;
                            }
                        }
                        Err(_) if line.trim().is_empty() => {}
                        Err(_) => tracing::debug!(agent = %kind, "non-JSON output line"),
                    },
                    Err(e) => {
                        let _ = tx.send(Input::Closed(e.to_string()));
                        return;
                    }
                }
            }
        })
        .map_err(|e| e.to_string())?;
    let write = move |frame: &Frame| {
        let mut line = serde_json::to_vec(frame).map_err(std::io::Error::other)?;
        line.push(b'\n');
        stdin.write_all(&line)?;
        stdin.flush()
    };
    Ok(Transport::new(write, child))
}

/// How to install a missing agent.
pub fn install_hint(kind: AgentKind) -> String {
    let how = match kind {
        AgentKind::ClaudeCode => {
            "install Claude Code (https://claude.com/claude-code) and sign in once with `claude`"
        }
        AgentKind::Codex => {
            "install Codex (`npm i -g @openai/codex`) and sign in once with `codex`, or set DINT_AGENT_CODEX_BIN"
        }
        AgentKind::Gemini => {
            "install Gemini CLI (`npm i -g @google/gemini-cli`) and sign in once with `gemini`"
        }
        AgentKind::SeviDesktop => "start Sevi Desktop and turn on Settings → Allow Dint Voice",
    };
    format!("{} is not available: {how}", kind.label())
}

fn connect_ws(info: &RemoteInfo, tx: Sender<Input>) -> Result<Transport, String> {
    let url = info.connect_url();
    let addr = url.trim_start_matches("ws://").split(['/', '?']).next().unwrap_or_default().to_owned();
    let stream =
        TcpStream::connect(&addr).map_err(|e| format!("Sevi Desktop is not reachable on {addr}: {e}"))?;
    let (mut ws, _) = tungstenite::client(url.as_str(), stream).map_err(|e| match e {
        tungstenite::HandshakeError::Failure(tungstenite::Error::Http(r)) if r.status() == 401 => {
            "Sevi Desktop refused the token (restart Sevi Desktop or turn Allow Dint Voice off and on)"
                .to_owned()
        }
        e => format!("Sevi Desktop handshake failed: {e}"),
    })?;
    ws.get_ref().set_read_timeout(Some(Duration::from_millis(50))).map_err(|e| e.to_string())?;
    let (out_tx, out_rx) = mpsc::channel::<String>();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_reader = stop.clone();
    std::thread::Builder::new()
        .name("agent-sevi-ws".into())
        .spawn(move || {
            use std::sync::atomic::Ordering;
            loop {
                if stop_reader.load(Ordering::Relaxed) {
                    let _ = ws.close(None);
                    let _ = ws.flush();
                    return;
                }
                while let Ok(text) = out_rx.try_recv() {
                    if let Err(e) = ws.send(tungstenite::Message::text(text)) {
                        let _ = tx.send(Input::Closed(e.to_string()));
                        return;
                    }
                }
                match ws.read() {
                    Ok(tungstenite::Message::Text(t)) => {
                        if let Ok(frame) = serde_json::from_str::<Frame>(t.as_str())
                            && tx.send(Input::Frame(frame)).is_err()
                        {
                            return;
                        }
                    }
                    Ok(tungstenite::Message::Close(_)) => {
                        let _ = tx.send(Input::Closed("Sevi Desktop closed the connection".into()));
                        return;
                    }
                    Ok(_) => {}
                    Err(tungstenite::Error::Io(e))
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) => {}
                    Err(e) => {
                        let _ = tx.send(Input::Closed(e.to_string()));
                        return;
                    }
                }
            }
        })
        .map_err(|e| e.to_string())?;
    struct StopOnDrop(std::sync::Arc<std::sync::atomic::AtomicBool>);
    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
    let write = move |frame: &Frame| {
        out_tx.send(frame.to_string()).map_err(|_| std::io::Error::other("connection closed"))
    };
    Ok(Transport::new(write, StopOnDrop(stop)))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::json;

    use super::*;

    /// A fake agent that answers Claude's initialize + one prompt; checks the session wiring end
    /// to end without a real agent.
    #[test]
    fn session_thread_drives_the_codec() {
        let written = Arc::new(Mutex::new(Vec::<Frame>::new()));
        let w = written.clone();
        let (agent_tx, agent_rx) = mpsc::channel();
        let echo = agent_tx.clone();
        let transport = Transport::new(
            move |f: &Frame| {
                w.lock().unwrap().push(f.clone());
                if f["type"] == "user" {
                    let _ = echo.send(FrameIn::Frame(
                        json!({"type":"assistant","message":{"content":[{"type":"text","text":"hi"}]}}),
                    ));
                    let _ = echo.send(FrameIn::Frame(json!({"type":"result","subtype":"success"})));
                }
                Ok(())
            },
            (),
        );
        let events = Arc::new(Mutex::new(Vec::new()));
        let e = events.clone();
        let (done_tx, done_rx) = mpsc::channel();
        let handle = start_with(
            Box::new(ClaudeCodec::new()),
            transport,
            agent_rx,
            Box::new(move |ev| {
                let end = matches!(ev, AgentEvent::TurnEnded(_));
                e.lock().unwrap().push(ev);
                if end {
                    let _ = done_tx.send(());
                }
            }),
        );
        agent_tx.send(FrameIn::Frame(json!({"type":"system","subtype":"init","session_id":"s"}))).unwrap();
        handle.prompt("hello").unwrap();
        done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(handle.decide("nope", Decision::Allow), Err(CodecError::UnknownRequest("nope".into())));
        let ev = events.lock().unwrap().clone();
        assert_eq!(ev[0], AgentEvent::Ready { agent_session_id: Some("s".into()) });
        assert_eq!(ev[1], AgentEvent::Message { text: "hi".into() });
        assert!(matches!(ev[2], AgentEvent::TurnEnded(_)));
        let w = written.lock().unwrap();
        assert_eq!(w[0]["request"]["subtype"], "initialize");
        assert_eq!(w[1]["type"], "user");
    }

    #[test]
    fn closed_transport_reports_and_ends() {
        let (agent_tx, agent_rx) = mpsc::channel();
        let (ev_tx, ev_rx) = mpsc::channel();
        let handle = start_with(
            Box::new(ClaudeCodec::new()),
            Transport::new(|_: &Frame| Ok(()), ()),
            agent_rx,
            Box::new(move |ev| {
                let _ = ev_tx.send(ev);
            }),
        );
        agent_tx.send(FrameIn::Closed("killed".into())).unwrap();
        let ev = ev_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(ev, AgentEvent::Exited { message: "Claude Code exited: killed".into() });
        // give the thread a moment to switch to draining
        std::thread::sleep(Duration::from_millis(50));
        assert!(handle.prompt("x").is_err());
    }

    #[test]
    fn missing_cwd_fails_fast() {
        let err = start(
            AgentKind::ClaudeCode,
            SessionOptions { cwd: "/definitely/not/here".into(), resume: None, model: None },
            Box::new(|_| {}),
        )
        .err()
        .unwrap();
        assert!(err.contains("does not exist"));
    }
}
