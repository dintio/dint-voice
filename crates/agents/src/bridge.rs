//! The Agent Bridge: all agent sessions on this machine in one place, for the phone (through
//! [`crate::server`]) and the CLI.
//!
//! * keeps per session a bounded transcript, the pending permission requests (oldest first) and
//!   the last line it spoke;
//! * numbers every update (`seq`) so a client that reconnects asks for what it missed;
//! * routes spoken utterances ([`crate::voice::parse_command`]) to the *current* session (the one
//!   last started, prompted or switched to);
//! * writes an audit log (JSONL) of every prompt, decision and stop that came from a client,
//!   without prompt text unless `audit_text` is on.

use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::codec::CodecError;
use crate::model::{
    AgentEvent, AgentKind, Decision, PermissionRequest, SessionOptions, ToolStatus, TurnOutcome,
};
use crate::voice::{self, VoiceCommand};

/// Transcript entries kept per session.
pub const MAX_TRANSCRIPT: usize = 500;
/// Updates kept for clients that reconnect.
pub const MAX_BACKLOG: usize = 2000;
/// Most sessions at once.
pub const MAX_SESSIONS: usize = 16;
/// Longest accepted prompt, in bytes.
pub const MAX_PROMPT_BYTES: usize = 64 * 1024;

/// What the bridge needs from a running session (implemented by [`crate::session::SessionHandle`]).
pub trait SessionControl: Send + Sync {
    /// Sends a prompt.
    fn prompt(&self, text: &str) -> Result<(), CodecError>;
    /// Answers a permission request.
    fn decide(&self, request_id: &str, decision: Decision) -> Result<(), CodecError>;
    /// Stops the running turn.
    fn interrupt(&self);
}

impl SessionControl for crate::session::SessionHandle {
    fn prompt(&self, text: &str) -> Result<(), CodecError> {
        crate::session::SessionHandle::prompt(self, text)
    }
    fn decide(&self, request_id: &str, decision: Decision) -> Result<(), CodecError> {
        crate::session::SessionHandle::decide(self, request_id, decision)
    }
    fn interrupt(&self) {
        crate::session::SessionHandle::interrupt(self)
    }
}

/// Starts sessions; [`RealStarter`] runs real agents, tests use a fake.
pub trait Starter: Send + Sync {
    /// Starts `kind` and sends its events to `sink`.
    fn start(
        &self,
        kind: AgentKind,
        opts: SessionOptions,
        sink: Box<dyn Fn(AgentEvent) + Send>,
    ) -> Result<Box<dyn SessionControl>, String>;
}

/// Starts real agents through [`crate::session::start`].
pub struct RealStarter;

impl Starter for RealStarter {
    fn start(
        &self,
        kind: AgentKind,
        opts: SessionOptions,
        sink: Box<dyn Fn(AgentEvent) + Send>,
    ) -> Result<Box<dyn SessionControl>, String> {
        Ok(Box::new(crate::session::start(kind, opts, sink)?))
    }
}

/// State of a session as the phone shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    /// The agent starts up.
    Starting,
    /// Waiting for a prompt.
    Idle,
    /// Working on a turn.
    Running,
    /// Waiting for the person to approve something.
    NeedsApproval,
    /// The agent exited or failed to start.
    Ended,
}

/// One line of a session transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Entry {
    /// What the person sent.
    User { text: String },
    /// A complete agent message.
    Agent { text: String },
    /// A tool call (updated in place by id).
    Tool { id: String, title: String, status: ToolStatus },
    /// A permission request and, once answered, how.
    Approval {
        request: PermissionRequest,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        decision: Option<Decision>,
    },
    /// An error or status note.
    Note { text: String },
}

/// Summary of a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: Uuid,
    pub agent: AgentKind,
    pub cwd: PathBuf,
    pub title: String,
    pub state: SessionState,
    /// The agent's own session id (to resume later), once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<String>,
    /// Pending permission requests, oldest first.
    pub pending: Vec<PermissionRequest>,
    /// The last line spoken for this session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_spoken: Option<String>,
    pub created_ms: u64,
    pub updated_ms: u64,
}

/// One update for clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Update {
    /// Id of this bridge run; a client that sees a new epoch starts over from `seq` 0.
    pub epoch: Uuid,
    /// Increases by one per update (bridge-wide).
    pub seq: u64,
    pub session: Uuid,
    /// The session after this update.
    pub info: SessionInfo,
    /// The agent event that caused it, when there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<AgentEvent>,
    /// The line to speak now, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speak: Option<String>,
}

/// Bridge errors (shown to the person; never contain prompt text).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BridgeError {
    #[error("no such session")]
    NoSession,
    #[error("no session is active; start one first")]
    NoCurrent,
    #[error("nothing is waiting for approval")]
    NothingPending,
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Agent(String),
}

impl From<CodecError> for BridgeError {
    fn from(e: CodecError) -> Self {
        Self::Agent(e.to_string())
    }
}

/// What a spoken utterance did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum VoiceOutcome {
    Prompted {
        session: Uuid,
    },
    Decided {
        session: Uuid,
        request: String,
        decision: Decision,
    },
    Stopped {
        session: Uuid,
    },
    Switched {
        session: Uuid,
    },
    /// A line to speak back (repeat / status / "no session for Codex yet").
    Say {
        text: String,
    },
}

/// Settings.
#[derive(Debug, Clone, Default)]
pub struct BridgeConfig {
    /// Sessions may only start inside these folders (canonical). Empty = anywhere.
    pub roots: Vec<PathBuf>,
    /// JSONL audit log; `None` = no log.
    pub audit_log: Option<PathBuf>,
    /// Also log prompt text in the audit log.
    pub audit_text: bool,
}

struct Session {
    info: SessionInfo,
    /// Shared so calls never take it out of the map (concurrent prompt + approve both work).
    control: Option<Arc<dyn SessionControl>>,
    transcript: VecDeque<Entry>,
    last_message: Option<String>,
}

#[derive(Default)]
struct State {
    sessions: BTreeMap<Uuid, Session>,
    current: Option<Uuid>,
    seq: u64,
    backlog: VecDeque<Update>,
}

/// The bridge. Cheap to share (`Arc`).
pub struct Bridge {
    starter: Box<dyn Starter>,
    config: BridgeConfig,
    state: Mutex<State>,
    changed: Condvar,
    me: Weak<Bridge>,
    /// Changes on every start, so clients notice a restart (their `since` is then meaningless).
    epoch: Uuid,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl Bridge {
    /// A bridge that starts sessions with `starter`.
    pub fn new(starter: Box<dyn Starter>, config: BridgeConfig) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            starter,
            config,
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            me: me.clone(),
            epoch: Uuid::now_v7(),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Checks `cwd` against the configured roots; returns the canonical path.
    pub fn check_cwd(&self, cwd: &Path) -> Result<PathBuf, BridgeError> {
        let canon = std::fs::canonicalize(cwd)
            .map_err(|_| BridgeError::Invalid(format!("folder {} does not exist", cwd.display())))?;
        if !canon.is_dir() {
            return Err(BridgeError::Invalid(format!("{} is not a folder", cwd.display())));
        }
        if !self.config.roots.is_empty() && !self.config.roots.iter().any(|r| canon.starts_with(r)) {
            return Err(BridgeError::Invalid(format!("{} is outside the allowed folders", cwd.display())));
        }
        Ok(canon)
    }

    /// Starts a session and makes it current.
    pub fn start(&self, kind: AgentKind, mut opts: SessionOptions) -> Result<SessionInfo, BridgeError> {
        opts.cwd = self.check_cwd(&opts.cwd)?;
        let id = Uuid::now_v7();
        let title = format!(
            "{} · {}",
            kind.label(),
            opts.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into())
        );
        let now = now_ms();
        let info = SessionInfo {
            id,
            agent: kind,
            cwd: opts.cwd.clone(),
            title,
            state: SessionState::Starting,
            agent_session_id: opts.resume.clone(),
            pending: Vec::new(),
            last_spoken: None,
            created_ms: now,
            updated_ms: now,
        };
        {
            let mut st = self.lock();
            let live = st.sessions.values().filter(|s| s.info.state != SessionState::Ended).count();
            if live >= MAX_SESSIONS {
                return Err(BridgeError::Invalid(format!("at most {MAX_SESSIONS} sessions at once")));
            }
            st.sessions.insert(
                id,
                Session {
                    info: info.clone(),
                    control: None,
                    transcript: VecDeque::new(),
                    last_message: None,
                },
            );
            st.current = Some(id);
        }
        let me = self.me.clone();
        let sink = Box::new(move |ev: AgentEvent| {
            if let Some(b) = me.upgrade() {
                b.on_event(id, ev);
            }
        });
        match self.starter.start(kind, opts, sink) {
            Ok(control) => {
                let mut st = self.lock();
                if let Some(s) = st.sessions.get_mut(&id) {
                    s.control = Some(Arc::from(control));
                }
                self.audit(id, "start", serde_json::json!({ "agent": kind, "cwd": info.cwd }));
                Ok(self.publish(&mut st, id, None, None))
            }
            Err(e) => {
                let mut st = self.lock();
                if let Some(s) = st.sessions.get_mut(&id) {
                    s.info.state = SessionState::Ended;
                    push(&mut s.transcript, Entry::Note { text: e.clone() });
                }
                self.publish(&mut st, id, None, None);
                Err(BridgeError::Agent(e))
            }
        }
    }

    /// Applies an agent event (called on the session thread).
    pub fn on_event(&self, id: Uuid, ev: AgentEvent) {
        let mut st = self.lock();
        let Some(s) = st.sessions.get_mut(&id) else { return };
        let kind = s.info.agent;
        let mut speak = None;
        match &ev {
            AgentEvent::Ready { agent_session_id } => {
                if agent_session_id.is_some() {
                    s.info.agent_session_id.clone_from(agent_session_id);
                }
                if s.info.state == SessionState::Starting {
                    s.info.state = SessionState::Idle;
                }
            }
            AgentEvent::MessageDelta { .. } => {
                // not stored: the phone shows deltas live, the transcript gets the full message
                if matches!(s.info.state, SessionState::Idle | SessionState::Starting) {
                    s.info.state = SessionState::Running;
                }
            }
            AgentEvent::Message { text } => {
                s.last_message = Some(text.clone());
                push(&mut s.transcript, Entry::Agent { text: text.clone() });
            }
            AgentEvent::ToolCall { id: tid, title, status } => {
                let found = s.transcript.iter_mut().rev().take(50).find_map(|e| match e {
                    Entry::Tool { id, status, .. } if id == tid => Some(status),
                    _ => None,
                });
                match found {
                    Some(st) => *st = *status,
                    None => push(
                        &mut s.transcript,
                        Entry::Tool { id: tid.clone(), title: title.clone(), status: *status },
                    ),
                }
                if matches!(s.info.state, SessionState::Idle | SessionState::Starting) {
                    s.info.state = SessionState::Running;
                }
            }
            AgentEvent::Permission(req) => {
                s.info.pending.push(req.clone());
                s.info.state = SessionState::NeedsApproval;
                push(&mut s.transcript, Entry::Approval { request: req.clone(), decision: None });
                speak = voice::speakable(kind, &ev, None);
            }
            AgentEvent::PermissionResolved { id: rid } => {
                s.info.pending.retain(|p| &p.id != rid);
                if s.info.pending.is_empty() && s.info.state == SessionState::NeedsApproval {
                    s.info.state = SessionState::Running;
                }
            }
            AgentEvent::TurnEnded(outcome) => {
                s.info.pending.clear();
                s.info.state = SessionState::Idle;
                if let TurnOutcome::Failed { message } = outcome {
                    push(&mut s.transcript, Entry::Note { text: message.clone() });
                }
                speak = voice::speakable(kind, &ev, s.last_message.as_deref());
                s.last_message = None;
            }
            AgentEvent::Error { message } => {
                push(&mut s.transcript, Entry::Note { text: message.clone() });
                if s.info.state == SessionState::Starting {
                    // failed before it was ready (not installed, not signed in): nothing to talk to
                    s.info.state = SessionState::Ended;
                    s.info.pending.clear();
                }
                speak = voice::speakable(kind, &ev, None);
            }
            AgentEvent::Exited { message } => {
                push(&mut s.transcript, Entry::Note { text: message.clone() });
                s.info.state = SessionState::Ended;
                s.info.pending.clear();
                speak = voice::speakable(kind, &ev, None);
            }
        }
        if let Some(line) = &speak {
            s.info.last_spoken = Some(line.clone());
        }
        let ended = s.info.state == SessionState::Ended;
        self.publish(&mut st, id, Some(ev), speak);
        if ended {
            // drop the control outside the lock: dropping joins the session thread
            let control = st.sessions.get_mut(&id).and_then(|s| s.control.take());
            drop(st);
            if let Some(c) = control {
                // the session thread itself may be the caller; never join it from there
                std::thread::spawn(move || drop(c));
            }
        }
    }

    fn publish(
        &self,
        st: &mut State,
        id: Uuid,
        event: Option<AgentEvent>,
        speak: Option<String>,
    ) -> SessionInfo {
        let Some(s) = st.sessions.get_mut(&id) else { return placeholder(id) };
        s.info.updated_ms = now_ms();
        let info = s.info.clone();
        st.seq += 1;
        st.backlog.push_back(Update {
            epoch: self.epoch,
            seq: st.seq,
            session: id,
            info: info.clone(),
            event,
            speak,
        });
        while st.backlog.len() > MAX_BACKLOG {
            st.backlog.pop_front();
        }
        self.changed.notify_all();
        info
    }

    /// Updates after `since`, waiting up to `wait` for the first one. Returns the updates and
    /// whether some were already dropped from the backlog (then reload with [`Self::sessions`]).
    pub fn updates_since(&self, since: u64, wait: Duration) -> (Vec<Update>, bool) {
        let mut st = self.lock();
        if since > st.seq {
            // the client counted with an earlier bridge run (restart): tell it to reload
            return (Vec::new(), true);
        }
        if st.seq <= since {
            st = self
                .changed
                .wait_timeout_while(st, wait, |st| st.seq <= since)
                .map(|(g, _)| g)
                .unwrap_or_else(|p| p.into_inner().0);
        }
        let gap = st.backlog.front().is_some_and(|u| u.seq > since + 1) && since < st.seq;
        (st.backlog.iter().filter(|u| u.seq > since).cloned().collect(), gap)
    }

    /// Id of this bridge run (see [`Update::epoch`]).
    pub fn epoch(&self) -> Uuid {
        self.epoch
    }

    /// Latest update number.
    pub fn seq(&self) -> u64 {
        self.lock().seq
    }

    /// All sessions, newest first, and the current one.
    pub fn sessions(&self) -> (Vec<SessionInfo>, Option<Uuid>) {
        let st = self.lock();
        let mut list: Vec<SessionInfo> = st.sessions.values().map(|s| s.info.clone()).collect();
        list.sort_by_key(|s| std::cmp::Reverse(s.created_ms));
        (list, st.current)
    }

    /// One session with its transcript.
    pub fn get(&self, id: Uuid) -> Result<(SessionInfo, Vec<Entry>), BridgeError> {
        let st = self.lock();
        let s = st.sessions.get(&id).ok_or(BridgeError::NoSession)?;
        Ok((s.info.clone(), s.transcript.iter().cloned().collect()))
    }

    fn with_control<T>(
        &self,
        id: Uuid,
        f: impl FnOnce(&dyn SessionControl) -> Result<T, CodecError>,
    ) -> Result<T, BridgeError> {
        // Calls into the session block for up to 10 s on its thread; never hold the bridge lock
        // meanwhile (the session thread needs it to report events).
        let control = {
            let st = self.lock();
            let s = st.sessions.get(&id).ok_or(BridgeError::NoSession)?;
            s.control.clone().ok_or_else(|| BridgeError::Agent("the session has ended".into()))?
        };
        let result = f(control.as_ref());
        // the last clone may be ours (stop() ran meanwhile): drop it here, never under the lock
        drop(control);
        result.map_err(BridgeError::from)
    }

    /// Sends a prompt and makes the session current.
    pub fn prompt(&self, id: Uuid, text: &str) -> Result<(), BridgeError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(BridgeError::Invalid("empty prompt".into()));
        }
        if text.len() > MAX_PROMPT_BYTES {
            return Err(BridgeError::Invalid("prompt too long".into()));
        }
        self.with_control(id, |c| c.prompt(text))?;
        let mut st = self.lock();
        st.current = Some(id);
        if let Some(s) = st.sessions.get_mut(&id) {
            push(&mut s.transcript, Entry::User { text: text.to_owned() });
            if s.info.state == SessionState::Idle {
                s.info.state = SessionState::Running;
            }
        }
        let detail = if self.config.audit_text {
            serde_json::json!({ "text": text })
        } else {
            serde_json::json!({ "chars": text.chars().count() })
        };
        self.audit(id, "prompt", detail);
        self.publish(&mut st, id, None, None);
        Ok(())
    }

    /// Answers a permission request.
    pub fn decide(&self, id: Uuid, request: &str, decision: Decision) -> Result<(), BridgeError> {
        self.with_control(id, |c| c.decide(request, decision))?;
        let mut st = self.lock();
        if let Some(s) = st.sessions.get_mut(&id) {
            for e in s.transcript.iter_mut().rev() {
                if let Entry::Approval { request: r, decision: d } = e
                    && r.id == request
                {
                    *d = Some(decision);
                    break;
                }
            }
        }
        self.audit(id, "decide", serde_json::json!({ "request": request, "decision": decision }));
        self.publish(&mut st, id, None, None);
        Ok(())
    }

    /// Stops the running turn.
    pub fn interrupt(&self, id: Uuid) -> Result<(), BridgeError> {
        self.with_control(id, |c| {
            c.interrupt();
            Ok(())
        })?;
        self.audit(id, "interrupt", serde_json::Value::Null);
        Ok(())
    }

    /// Ends a session (kills the agent).
    pub fn stop(&self, id: Uuid) -> Result<(), BridgeError> {
        let control = {
            let mut st = self.lock();
            let s = st.sessions.get_mut(&id).ok_or(BridgeError::NoSession)?;
            s.info.state = SessionState::Ended;
            s.info.pending.clear();
            let c = s.control.take();
            if st.current == Some(id) {
                st.current = None;
            }
            self.publish(&mut st, id, None, None);
            c
        };
        drop(control);
        self.audit(id, "stop", serde_json::Value::Null);
        Ok(())
    }

    /// Makes a session current.
    pub fn focus(&self, id: Uuid) -> Result<(), BridgeError> {
        let mut st = self.lock();
        if !st.sessions.contains_key(&id) {
            return Err(BridgeError::NoSession);
        }
        st.current = Some(id);
        Ok(())
    }

    /// Handles a spoken utterance for `session` (or the current session).
    ///
    /// A spoken "yes" / "no" only answers `request`, the approval the client last spoke out loud,
    /// and only while it is still pending in that session: the person never approves something
    /// they did not hear. Without `request` it answers the current session's request only when
    /// exactly one is pending.
    pub fn utterance(
        &self,
        session: Option<Uuid>,
        text: &str,
        request: Option<&str>,
    ) -> Result<VoiceOutcome, BridgeError> {
        let current = session.or_else(|| self.lock().current);
        match voice::parse_command(text) {
            VoiceCommand::Prompt(p) => {
                let id = current.ok_or(BridgeError::NoCurrent)?;
                self.prompt(id, &p)?;
                Ok(VoiceOutcome::Prompted { session: id })
            }
            VoiceCommand::Decide(decision) => {
                let id = current.ok_or(BridgeError::NoCurrent)?;
                let request = self.spoken_pending(id, request)?;
                self.decide(id, &request, decision)?;
                Ok(VoiceOutcome::Decided { session: id, request, decision })
            }
            VoiceCommand::Stop => {
                let id = current.ok_or(BridgeError::NoCurrent)?;
                self.interrupt(id)?;
                Ok(VoiceOutcome::Stopped { session: id })
            }
            VoiceCommand::Switch(kind) => {
                let found = {
                    let st = self.lock();
                    st.sessions
                        .values()
                        .filter(|s| s.info.agent == kind && s.info.state != SessionState::Ended)
                        .max_by_key(|s| s.info.updated_ms)
                        .map(|s| s.info.id)
                };
                match found {
                    Some(id) => {
                        self.focus(id)?;
                        Ok(VoiceOutcome::Switched { session: id })
                    }
                    None => {
                        Ok(VoiceOutcome::Say { text: format!("No {} session is running.", kind.label()) })
                    }
                }
            }
            VoiceCommand::Repeat => {
                let st = self.lock();
                let line = current
                    .and_then(|id| st.sessions.get(&id))
                    .and_then(|s| s.info.last_spoken.clone())
                    .unwrap_or_else(|| "Nothing to repeat.".into());
                Ok(VoiceOutcome::Say { text: line })
            }
            VoiceCommand::Status => {
                let st = self.lock();
                let text = match current.and_then(|id| st.sessions.get(&id)) {
                    None => "No session is active.".into(),
                    Some(s) => status_line(s),
                };
                Ok(VoiceOutcome::Say { text })
            }
        }
    }

    fn spoken_pending(&self, id: Uuid, request: Option<&str>) -> Result<String, BridgeError> {
        let st = self.lock();
        let s = st.sessions.get(&id).ok_or(BridgeError::NoSession)?;
        match (request, s.info.pending.as_slice()) {
            (_, []) => Err(BridgeError::NothingPending),
            (Some(r), pending) if pending.iter().any(|p| p.id == r) => Ok(r.to_owned()),
            (Some(_), _) => Err(BridgeError::Invalid(
                "that approval is no longer pending; listen to the next one first".into(),
            )),
            (None, [only]) => Ok(only.id.clone()),
            (None, _) => {
                Err(BridgeError::Invalid("several approvals are pending; answer them on screen".into()))
            }
        }
    }

    fn audit(&self, id: Uuid, action: &str, detail: serde_json::Value) {
        let Some(path) = &self.config.audit_log else { return };
        let line =
            serde_json::json!({ "ts_ms": now_ms(), "session": id, "action": action, "detail": detail });
        let res = (|| -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let mut f = open_private_append(path)?;
            writeln!(f, "{line}")
        })();
        if let Err(e) = res {
            tracing::warn!(error = %e, "could not write the agent audit log");
        }
    }
}

fn status_line(s: &Session) -> String {
    let name = s.info.agent.label();
    let tool = s.transcript.iter().rev().find_map(|e| match e {
        Entry::Tool { title, status: ToolStatus::Running, .. } => Some(title.clone()),
        _ => None,
    });
    match s.info.state {
        SessionState::Starting => format!("{name} is starting."),
        SessionState::Idle => format!("{name} is waiting for you."),
        SessionState::Ended => format!("{name} has ended."),
        SessionState::NeedsApproval => match s.info.pending.first() {
            Some(p) => format!("{name} waits for approval: {}.", p.title),
            None => format!("{name} waits for approval."),
        },
        SessionState::Running => match tool {
            Some(t) => format!("{name} is working: {t}."),
            None => format!("{name} is working."),
        },
    }
}

fn push(t: &mut VecDeque<Entry>, e: Entry) {
    t.push_back(e);
    while t.len() > MAX_TRANSCRIPT {
        t.pop_front();
    }
}

fn placeholder(id: Uuid) -> SessionInfo {
    SessionInfo {
        id,
        agent: AgentKind::ClaudeCode,
        cwd: PathBuf::new(),
        title: String::new(),
        state: SessionState::Ended,
        agent_session_id: None,
        pending: Vec::new(),
        last_spoken: None,
        created_ms: 0,
        updated_ms: 0,
    }
}

/// Opens a file for appending, readable by the owner only (Unix).
pub fn open_private_append(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub type SharedSink = Arc<dyn Fn(AgentEvent) + Send + Sync>;

    /// Records calls; tests push agent events through the captured sink.
    #[derive(Default)]
    pub struct FakeStarter {
        pub sinks: Mutex<Vec<SharedSink>>,
        pub calls: Arc<Mutex<Vec<String>>>,
        pub fail: bool,
    }

    struct FakeControl(Arc<Mutex<Vec<String>>>);

    impl SessionControl for FakeControl {
        fn prompt(&self, text: &str) -> Result<(), CodecError> {
            self.0.lock().unwrap().push(format!("prompt:{text}"));
            Ok(())
        }
        fn decide(&self, request_id: &str, decision: Decision) -> Result<(), CodecError> {
            self.0.lock().unwrap().push(format!("decide:{request_id}:{decision:?}"));
            Ok(())
        }
        fn interrupt(&self) {
            self.0.lock().unwrap().push("interrupt".into());
        }
    }

    impl Starter for FakeStarter {
        fn start(
            &self,
            kind: AgentKind,
            _opts: SessionOptions,
            sink: Box<dyn Fn(AgentEvent) + Send>,
        ) -> Result<Box<dyn SessionControl>, String> {
            if self.fail {
                return Err(format!("{} is not available", kind.label()));
            }
            let sink = Mutex::new(sink);
            self.sinks.lock().unwrap().push(Arc::new(move |e| (sink.lock().unwrap())(e)));
            Ok(Box::new(FakeControl(self.calls.clone())))
        }
    }

    pub fn bridge(config: BridgeConfig) -> (Arc<Bridge>, Arc<FakeStarterHandle>) {
        let starter = FakeStarter::default();
        let handle =
            Arc::new(FakeStarterHandle { calls: starter.calls.clone(), sinks: Mutex::new(Vec::new()) });
        let h = handle.clone();
        let bridge = Bridge::new(Box::new(Proxy(starter, h)), config);
        (bridge, handle)
    }

    /// Gives tests access to calls and sinks after the starter moved into the bridge.
    pub struct FakeStarterHandle {
        pub calls: Arc<Mutex<Vec<String>>>,
        pub sinks: Mutex<Vec<SharedSink>>,
    }

    impl FakeStarterHandle {
        pub fn emit(&self, session: usize, e: AgentEvent) {
            let sink = self.sinks.lock().unwrap()[session].clone();
            sink(e);
        }
        pub fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    struct Proxy(FakeStarter, Arc<FakeStarterHandle>);

    impl Starter for Proxy {
        fn start(
            &self,
            kind: AgentKind,
            opts: SessionOptions,
            sink: Box<dyn Fn(AgentEvent) + Send>,
        ) -> Result<Box<dyn SessionControl>, String> {
            let c = self.0.start(kind, opts, sink)?;
            let last = self.0.sinks.lock().unwrap().last().cloned().unwrap();
            self.1.sinks.lock().unwrap().push(last);
            Ok(c)
        }
    }

    fn opts(dir: &Path) -> SessionOptions {
        SessionOptions { cwd: dir.to_path_buf(), resume: None, model: None }
    }

    fn perm(id: &str) -> AgentEvent {
        AgentEvent::Permission(PermissionRequest {
            id: id.into(),
            tool: "Bash".into(),
            title: "pnpm test".into(),
            detail: None,
        })
    }

    #[test]
    fn approval_flow_by_voice() {
        let dir = tempfile::tempdir().unwrap();
        let (b, fake) = bridge(BridgeConfig::default());
        let s = b.start(AgentKind::ClaudeCode, opts(dir.path())).unwrap();
        assert_eq!(s.state, SessionState::Starting);
        fake.emit(0, AgentEvent::Ready { agent_session_id: Some("cc-1".into()) });

        assert_eq!(
            b.utterance(None, "run the tests", None).unwrap(),
            VoiceOutcome::Prompted { session: s.id }
        );
        fake.emit(0, perm("r1"));
        let (info, _) = b.get(s.id).unwrap();
        assert_eq!(info.state, SessionState::NeedsApproval);
        assert_eq!(info.last_spoken.as_deref(), Some("Claude Code wants to run pnpm test. Approve?"));

        assert_eq!(
            b.utterance(None, "yes", Some("r1")).unwrap(),
            VoiceOutcome::Decided { session: s.id, request: "r1".into(), decision: Decision::Allow }
        );
        fake.emit(0, AgentEvent::PermissionResolved { id: "r1".into() });
        fake.emit(0, AgentEvent::Message { text: "All 12 tests pass.".into() });
        fake.emit(0, AgentEvent::TurnEnded(TurnOutcome::Completed));
        assert_eq!(fake.calls(), ["prompt:run the tests", "decide:r1:Allow"]);

        let (info, transcript) = b.get(s.id).unwrap();
        assert_eq!(info.state, SessionState::Idle);
        assert_eq!(info.agent_session_id.as_deref(), Some("cc-1"));
        assert_eq!(info.last_spoken.as_deref(), Some("Claude Code is done. All 12 tests pass."));
        assert!(matches!(&transcript[1], Entry::Approval { decision: Some(Decision::Allow), .. }));
        assert_eq!(
            b.utterance(None, "read that again", None).unwrap(),
            VoiceOutcome::Say { text: "Claude Code is done. All 12 tests pass.".into() }
        );
        assert_eq!(b.utterance(None, "no", None).unwrap_err(), BridgeError::NothingPending);
    }

    #[test]
    fn voice_only_answers_the_approval_that_was_heard() {
        let dir = tempfile::tempdir().unwrap();
        let (b, fake) = bridge(BridgeConfig::default());
        let a = b.start(AgentKind::ClaudeCode, opts(dir.path())).unwrap();
        let c = b.start(AgentKind::Codex, opts(dir.path())).unwrap();
        fake.emit(0, perm("in-a"));
        // current session is Codex (started last): A's request is never answered by voice from here
        assert_eq!(b.utterance(None, "yes", None).unwrap_err(), BridgeError::NothingPending);
        assert!(b.utterance(Some(c.id), "yes", Some("in-a")).is_err());
        // a request that was withdrawn and replaced is not answered by the old "yes"
        fake.emit(1, perm("old"));
        fake.emit(1, AgentEvent::PermissionResolved { id: "old".into() });
        fake.emit(1, perm("new"));
        assert!(matches!(b.utterance(None, "yes", Some("old")).unwrap_err(), BridgeError::Invalid(_)));
        // two pending without saying which: refuse
        fake.emit(1, perm("new2"));
        assert!(matches!(b.utterance(None, "no", None).unwrap_err(), BridgeError::Invalid(_)));
        assert_eq!(
            b.utterance(None, "no", Some("new2")).unwrap(),
            VoiceOutcome::Decided { session: c.id, request: "new2".into(), decision: Decision::Deny }
        );
        assert_eq!(fake.calls(), ["decide:new2:Deny"]);
        assert_eq!(
            b.utterance(Some(a.id), "yes", Some("in-a")).unwrap(),
            VoiceOutcome::Decided { session: a.id, request: "in-a".into(), decision: Decision::Allow }
        );
    }

    #[test]
    fn a_client_from_an_earlier_run_is_told_to_reload() {
        let dir = tempfile::tempdir().unwrap();
        let (b, _) = bridge(BridgeConfig::default());
        b.start(AgentKind::Codex, opts(dir.path())).unwrap();
        let t = std::time::Instant::now();
        let (ups, gap) = b.updates_since(b.seq() + 100, Duration::from_secs(5));
        assert!(ups.is_empty() && gap);
        assert!(t.elapsed() < Duration::from_secs(1), "no waiting on a stale seq");
    }

    #[test]
    fn concurrent_calls_on_one_session_all_reach_it() {
        let dir = tempfile::tempdir().unwrap();
        let (b, fake) = bridge(BridgeConfig::default());
        let s = b.start(AgentKind::Codex, opts(dir.path())).unwrap();
        fake.emit(0, perm("p"));
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let b = b.clone();
                std::thread::spawn(move || b.prompt(s.id, &format!("m{i}")))
            })
            .collect();
        let approve = b.decide(s.id, "p", Decision::Allow);
        for t in threads {
            t.join().unwrap().unwrap();
        }
        approve.unwrap();
        assert_eq!(fake.calls().len(), 9);
    }

    #[test]
    fn errors_do_not_end_a_ready_session_but_exits_do() {
        let dir = tempfile::tempdir().unwrap();
        let (b, fake) = bridge(BridgeConfig::default());
        let s = b.start(AgentKind::Codex, opts(dir.path())).unwrap();
        fake.emit(0, AgentEvent::Ready { agent_session_id: None });
        fake.emit(0, AgentEvent::Error { message: "process exited with code 1".into() });
        assert_eq!(b.get(s.id).unwrap().0.state, SessionState::Idle);
        fake.emit(0, AgentEvent::Exited { message: "Codex exited".into() });
        assert_eq!(b.get(s.id).unwrap().0.state, SessionState::Ended);
    }

    #[test]
    fn updates_are_numbered_and_carry_speech() {
        let dir = tempfile::tempdir().unwrap();
        let (b, fake) = bridge(BridgeConfig::default());
        let s = b.start(AgentKind::Codex, opts(dir.path())).unwrap();
        let start = b.seq();
        fake.emit(0, perm("x"));
        let (ups, gap) = b.updates_since(start, Duration::from_millis(10));
        assert!(!gap);
        assert_eq!(ups.len(), 1);
        assert_eq!(ups[0].session, s.id);
        assert_eq!(ups[0].speak.as_deref(), Some("Codex wants to run pnpm test. Approve?"));
        // waiting with nothing new times out empty
        let (none, _) = b.updates_since(b.seq(), Duration::from_millis(10));
        assert!(none.is_empty());
    }

    #[test]
    fn switch_and_status() {
        let dir = tempfile::tempdir().unwrap();
        let (b, fake) = bridge(BridgeConfig::default());
        let a = b.start(AgentKind::ClaudeCode, opts(dir.path())).unwrap();
        let c = b.start(AgentKind::Codex, opts(dir.path())).unwrap();
        fake.emit(1, AgentEvent::Ready { agent_session_id: None });
        assert_eq!(b.sessions().1, Some(c.id));
        assert_eq!(
            b.utterance(None, "switch to claude", None).unwrap(),
            VoiceOutcome::Switched { session: a.id }
        );
        assert_eq!(
            b.utterance(None, "switch to gemini", None).unwrap(),
            VoiceOutcome::Say { text: "No Gemini session is running.".into() }
        );
        fake.emit(
            0,
            AgentEvent::ToolCall { id: "t".into(), title: "cargo build".into(), status: ToolStatus::Running },
        );
        assert_eq!(
            b.utterance(None, "what is it doing", None).unwrap(),
            VoiceOutcome::Say { text: "Claude Code is working: cargo build.".into() }
        );
    }

    #[test]
    fn roots_limit_where_agents_start() {
        let allowed = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(allowed.path()).unwrap();
        let (b, _) = bridge(BridgeConfig { roots: vec![root], ..Default::default() });
        let sub = allowed.path().join("repo");
        std::fs::create_dir(&sub).unwrap();
        assert!(b.start(AgentKind::Codex, opts(&sub)).is_ok());
        let e = b.start(AgentKind::Codex, opts(other.path())).unwrap_err();
        assert!(matches!(e, BridgeError::Invalid(m) if m.contains("outside")));
        let e = b.start(AgentKind::Codex, opts(&allowed.path().join("../nope-xyz"))).unwrap_err();
        assert!(matches!(e, BridgeError::Invalid(m) if m.contains("does not exist")));
    }

    #[test]
    fn audit_log_records_actions_without_text_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("audit.jsonl");
        let (b, _) = bridge(BridgeConfig { audit_log: Some(log.clone()), ..Default::default() });
        let s = b.start(AgentKind::ClaudeCode, opts(dir.path())).unwrap();
        b.prompt(s.id, "deploy the secret thing").unwrap();
        b.stop(s.id).unwrap();
        let text = std::fs::read_to_string(&log).unwrap();
        let actions: Vec<String> = text
            .lines()
            .map(|l| {
                serde_json::from_str::<serde_json::Value>(l).unwrap()["action"].as_str().unwrap().to_owned()
            })
            .collect();
        assert_eq!(actions, ["start", "prompt", "stop"]);
        assert!(!text.contains("secret"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&log).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert!(b.prompt(s.id, "again").is_err(), "stopped sessions take no prompts");
    }

    #[test]
    fn agent_exit_ends_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let (b, fake) = bridge(BridgeConfig::default());
        let s = b.start(AgentKind::Gemini, opts(dir.path())).unwrap();
        fake.emit(0, AgentEvent::Exited { message: "Gemini exited: end of output".into() });
        let (info, _) = b.get(s.id).unwrap();
        assert_eq!(info.state, SessionState::Ended);
        assert_eq!(info.last_spoken.as_deref(), Some("Gemini: Gemini exited: end of output"));
    }

    #[test]
    fn failed_start_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let starter = FakeStarter { fail: true, ..Default::default() };
        let b = Bridge::new(Box::new(starter), BridgeConfig::default());
        let e = b.start(AgentKind::Codex, opts(dir.path())).unwrap_err();
        assert_eq!(e, BridgeError::Agent("Codex is not available".into()));
        assert_eq!(b.sessions().0[0].state, SessionState::Ended);
    }

    #[test]
    fn prompt_limits() {
        let dir = tempfile::tempdir().unwrap();
        let (b, _) = bridge(BridgeConfig::default());
        let s = b.start(AgentKind::Codex, opts(dir.path())).unwrap();
        assert!(b.prompt(s.id, "   ").is_err());
        assert!(b.prompt(s.id, &"x".repeat(MAX_PROMPT_BYTES + 1)).is_err());
        assert_eq!(b.prompt(Uuid::nil(), "x").unwrap_err(), BridgeError::NoSession);
    }
}
