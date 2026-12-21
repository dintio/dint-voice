//! Sevi Desktop: its Host Protocol (Sevi-Desktop `host/src/protocol.ts`) over one WebSocket.
//! Prompts go through the Host, so the conversation shows up in Sevi Desktop with Ship, PR
//! autopilot and the rest.
//!
//! ```text
//! → {id, method:"runs.prompt", params:{workspace, text, mode:"ask", conversationId?}}  ← {id, result:{conversationId}}
//! ← {event:"run.turn",   data:{conversationId, turn:{kind:"assistant", text, toolCalls, partial?}}}
//! ← {event:"run.status", data:{conversationId, status:"running"|"idle"|"error"|...}}
//! ← {event:"run.dialog", data:{conversationId, dialog:{id, method:"confirm", title, message}}}
//! → {id, method:"runs.respond", params:{conversationId, id, answer:{confirmed:true}}}
//! ← {event:"run.dialogClosed", data:{conversationId, id}}
//! → {id, method:"runs.abort", params:{conversationId}}
//! ```
//!
//! The Host listens on 127.0.0.1 with a token; [`RemoteInfo`] reads both from
//! `~/.sevi/desktop/remote.json`, which Sevi Desktop writes when "Allow Dint Voice" is on.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::codec::{Codec, CodecError, Frame, Step, one_line};
use crate::model::{
    AgentEvent, AgentKind, Decision, PermissionRequest, SessionOptions, ToolStatus, TurnOutcome,
};

/// Where Sevi Desktop publishes its Host address for local clients.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RemoteInfo {
    /// `ws://127.0.0.1:<port>/`.
    pub url: String,
    /// Token for the `token` query parameter.
    pub token: String,
}

impl RemoteInfo {
    /// Default location: `$SEVI_DESKTOP_STATE/remote.json` or `~/.sevi/desktop/remote.json`.
    pub fn default_path() -> Option<PathBuf> {
        if let Some(dir) = std::env::var_os("SEVI_DESKTOP_STATE") {
            return Some(PathBuf::from(dir).join("remote.json"));
        }
        directories::BaseDirs::new().map(|d| d.home_dir().join(".sevi/desktop/remote.json"))
    }

    /// Reads and checks the file. Only loopback `ws://` URLs are accepted: the token must never
    /// leave the machine.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| {
            format!(
                "Sevi Desktop is not reachable ({}: {e}); is it running with Dint Voice allowed?",
                path.display()
            )
        })?;
        let info: RemoteInfo =
            serde_json::from_str(&text).map_err(|e| format!("bad {}: {e}", path.display()))?;
        if !is_loopback_ws(&info.url) {
            return Err(format!("refusing non-loopback Sevi Desktop URL {}", info.url));
        }
        if info.token.len() < 16 {
            return Err("Sevi Desktop token is too short".into());
        }
        Ok(info)
    }

    /// The URL with the token as query parameter.
    pub fn connect_url(&self) -> String {
        let base = self.url.split('?').next().unwrap_or(&self.url);
        let base = if base.ends_with('/') { base.to_owned() } else { format!("{base}/") };
        format!("{base}?token={}", self.token)
    }
}

/// `ws://127.0.0.1:<port>[/...]` or `ws://localhost:<port>` / `ws://[::1]:<port>`.
pub fn is_loopback_ws(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("ws://") else { return false };
    let host_port = rest.split(['/', '?']).next().unwrap_or_default();
    let host = match host_port.rsplit_once(':') {
        Some((h, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => return false,
    };
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    Prompt,
    Other,
}

/// Sevi Desktop codec.
#[derive(Debug)]
pub struct SeviCodec {
    workspace: PathBuf,
    conversation_id: Option<String>,
    next_id: u64,
    calls: HashMap<u64, Pending>,
    /// A prompt is on its way and has no conversation id yet: further prompts wait.
    starting: bool,
    queued: VecDeque<String>,
    running: bool,
    /// Open dialogs (`confirm` = Allow/Deny from Sevi's ask mode).
    dialogs: HashSet<String>,
    /// Tool call id → last status reported.
    tools: HashMap<String, ToolStatus>,
    /// Text of the last complete assistant turn reported (to avoid repeats on re-sent turns).
    last_text: HashMap<String, String>,
}

impl SeviCodec {
    /// A codec for a conversation in `opts.cwd` (the workspace); `opts.resume` = conversation id.
    pub fn new(opts: SessionOptions) -> Self {
        Self {
            workspace: opts.cwd,
            conversation_id: opts.resume,
            next_id: 0,
            calls: HashMap::new(),
            starting: false,
            queued: VecDeque::new(),
            running: false,
            dialogs: HashSet::new(),
            tools: HashMap::new(),
            last_text: HashMap::new(),
        }
    }

    fn call(&mut self, kind: Pending, method: &str, params: Value) -> Frame {
        self.next_id += 1;
        self.calls.insert(self.next_id, kind);
        json!({ "id": self.next_id, "method": method, "params": params })
    }

    fn send_prompt(&mut self, text: &str) -> Frame {
        // ask mode: every change waits for Allow / Deny, which reach the phone (same default as
        // Claude Code and Codex here). The person can switch modes in the app.
        let mut params = json!({ "workspace": self.workspace, "text": text, "mode": "ask" });
        match &self.conversation_id {
            Some(id) => params["conversationId"] = json!(id),
            None => self.starting = true,
        }
        self.call(Pending::Prompt, "runs.prompt", params)
    }

    fn ours(&self, data: &Value) -> bool {
        self.conversation_id.as_deref().is_some_and(|id| data["conversationId"] == id)
    }

    fn on_turn(&mut self, turn: &Value) -> Step {
        if turn["kind"] != "assistant" {
            return Step::none();
        }
        let mut events = Vec::new();
        for call in turn["toolCalls"].as_array().into_iter().flatten() {
            let Some(id) = call["id"].as_str() else { continue };
            let status = match call["status"].as_str() {
                Some("done") => ToolStatus::Done,
                Some("error") => ToolStatus::Failed,
                _ => ToolStatus::Running,
            };
            if self.tools.get(id) == Some(&status) {
                continue;
            }
            self.tools.insert(id.to_owned(), status);
            let title = tool_title(call);
            events.push(AgentEvent::ToolCall { id: id.to_owned(), title, status });
        }
        let partial = turn["partial"].as_bool() == Some(true);
        let text = turn["text"].as_str().unwrap_or_default();
        let turn_id = turn["id"].as_str().unwrap_or_default().to_owned();
        if !partial
            && !text.trim().is_empty()
            && self.last_text.get(&turn_id).map(String::as_str) != Some(text)
        {
            self.last_text.insert(turn_id, text.to_owned());
            events.push(AgentEvent::Message { text: text.to_owned() });
        }
        Step::events(events)
    }

    fn on_event(&mut self, name: &str, data: &Value) -> Step {
        if !self.ours(data) {
            return Step::none();
        }
        match name {
            "run.turn" => self.on_turn(&data["turn"]),
            "run.status" => match data["status"].as_str() {
                Some("running" | "starting") => {
                    self.running = true;
                    Step::none()
                }
                Some(s @ ("idle" | "stopped" | "error")) if self.running => {
                    self.running = false;
                    let outcome = if s == "error" {
                        TurnOutcome::Failed {
                            message: data["error"]
                                .as_str()
                                .map(|e| one_line(e, 120))
                                .unwrap_or("run failed".into()),
                        }
                    } else {
                        TurnOutcome::Completed
                    };
                    let mut step = Step::events([AgentEvent::TurnEnded(outcome)]);
                    if let Some(text) = self.queued.pop_front() {
                        step.send.push(self.send_prompt(&text));
                    }
                    step
                }
                _ => Step::none(),
            },
            "run.dialog" => {
                let d = &data["dialog"];
                let Some(id) = d["id"].as_str() else { return Step::none() };
                if d["method"] != "confirm" {
                    // select / input / editor need typing on the computer; say so instead of hiding it
                    return Step::events([AgentEvent::Error {
                        message: format!(
                            "Sevi Desktop asks something only the app can answer: {}",
                            one_line(d["title"].as_str().unwrap_or("a question"), 80)
                        ),
                    }]);
                }
                self.dialogs.insert(id.to_owned());
                // Sevi's ask mode: title "Allow bash?", message = what it does (the command, the file)
                let title = d["title"].as_str().unwrap_or("Allow?");
                let tool = title.strip_prefix("Allow ").unwrap_or(title).trim_end_matches('?').trim();
                let tool = tool.split_whitespace().next().unwrap_or("tool").to_owned();
                let message = d["message"].as_str().map(|m| one_line(m, 300));
                let title = match (&message, tool.as_str()) {
                    (Some(m), "bash") => one_line(m, 80),
                    (Some(m), _) if !m.is_empty() => format!("{tool} {}", one_line(m, 70)),
                    _ => tool.clone(),
                };
                Step::events([AgentEvent::Permission(PermissionRequest {
                    id: id.to_owned(),
                    tool,
                    title,
                    detail: message,
                })])
            }
            "run.dialogClosed" => {
                let id = data["id"].as_str().unwrap_or_default().to_owned();
                if self.dialogs.remove(&id) {
                    Step::events([AgentEvent::PermissionResolved { id }])
                } else {
                    Step::none()
                }
            }
            "run.notify" if data["level"] == "error" => Step::events([AgentEvent::Error {
                message: one_line(data["message"].as_str().unwrap_or("error"), 160),
            }]),
            _ => Step::none(),
        }
    }
}

fn tool_title(call: &Value) -> String {
    let name = call["name"].as_str().unwrap_or("tool");
    let args = &call["args"];
    let s = |k: &str| args.get(k).and_then(Value::as_str);
    match name {
        "bash" => s("command").map(|c| one_line(c, 80)).unwrap_or_else(|| "bash".into()),
        "edit" | "write" | "read" => s("path")
            .map(|p| format!("{name} {}", crate::claude::short_path(p)))
            .unwrap_or_else(|| name.into()),
        _ => name.into(),
    }
}

impl Codec for SeviCodec {
    fn kind(&self) -> AgentKind {
        AgentKind::SeviDesktop
    }

    fn open(&mut self) -> Step {
        let mut step = Step::events([AgentEvent::Ready { agent_session_id: self.conversation_id.clone() }]);
        if self.conversation_id.is_some() {
            // pick up a run that is already going (e.g. started on the computer)
            step.send.push(self.call(Pending::Other, "runs.list", Value::Null));
        }
        step
    }

    fn prompt(&mut self, text: &str) -> Result<Step, CodecError> {
        if self.starting {
            self.queued.push_back(text.to_owned());
            return Ok(Step::none());
        }
        // The Host queues prompts during a run (delivery followUp) itself.
        Ok(Step::send([self.send_prompt(text)]))
    }

    fn decide(&mut self, request_id: &str, decision: Decision) -> Result<Step, CodecError> {
        if !self.dialogs.remove(request_id) {
            return Err(CodecError::UnknownRequest(request_id.into()));
        }
        let cid = self.conversation_id.clone().unwrap_or_default();
        // Sevi's ask mode has Allow / Deny only; "always" is the same as once there.
        let answer = json!({ "confirmed": decision != Decision::Deny });
        let mut step = Step::send([self.call(
            Pending::Other,
            "runs.respond",
            json!({ "conversationId": cid, "id": request_id, "answer": answer }),
        )]);
        step.events.push(AgentEvent::PermissionResolved { id: request_id.into() });
        Ok(step)
    }

    fn interrupt(&mut self) -> Step {
        self.queued.clear();
        match self.conversation_id.clone() {
            Some(cid) if self.running => {
                Step::send([self.call(Pending::Other, "runs.abort", json!({ "conversationId": cid }))])
            }
            _ => Step::none(),
        }
    }

    fn receive(&mut self, frame: Frame) -> Step {
        if let Some(name) = frame["event"].as_str() {
            return self.on_event(name, &frame["data"]);
        }
        let Some(kind) = frame["id"].as_u64().and_then(|id| self.calls.remove(&id)) else {
            return Step::none();
        };
        if let Some(err) = frame.get("error").filter(|e| !e.is_null()) {
            let message = err["message"].as_str().unwrap_or("Sevi Desktop refused the request").to_owned();
            if kind == Pending::Prompt {
                self.starting = false;
                return Step::events([AgentEvent::TurnEnded(TurnOutcome::Failed { message })]);
            }
            return Step::events([AgentEvent::Error { message }]);
        }
        match kind {
            Pending::Prompt => {
                let mut step = Step::none();
                if let Some(id) = frame["result"]["conversationId"].as_str()
                    && self.conversation_id.as_deref() != Some(id)
                {
                    self.conversation_id = Some(id.to_owned());
                    step.events.push(AgentEvent::Ready { agent_session_id: Some(id.to_owned()) });
                }
                self.starting = false;
                self.running = true;
                while let Some(text) = self.queued.pop_front() {
                    step.send.push(self.send_prompt(&text));
                }
                step
            }
            Pending::Other => {
                // runs.list: adopt the state of our conversation (running + open dialogs)
                let mut step = Step::none();
                for run in frame["result"].as_array().into_iter().flatten() {
                    if !self.ours(run) {
                        continue;
                    }
                    self.running = matches!(run["status"].as_str(), Some("running" | "starting"));
                    let cid = run["conversationId"].clone();
                    for dialog in run["dialogs"].as_array().into_iter().flatten() {
                        let data = json!({ "conversationId": cid, "dialog": dialog });
                        step.extend(self.on_event("run.dialog", &data));
                    }
                }
                step
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codec(resume: Option<&str>) -> SeviCodec {
        SeviCodec::new(SessionOptions {
            cwd: "/repos/app".into(),
            resume: resume.map(Into::into),
            model: None,
        })
    }

    #[test]
    fn remote_info_only_accepts_loopback() {
        assert!(is_loopback_ws("ws://127.0.0.1:5123/"));
        assert!(is_loopback_ws("ws://localhost:1"));
        assert!(is_loopback_ws("ws://[::1]:80/x"));
        assert!(!is_loopback_ws("ws://127.0.0.1.evil.com:80/"));
        assert!(!is_loopback_ws("wss://127.0.0.1:80/"));
        assert!(!is_loopback_ws("ws://10.0.0.2:80/"));
        assert!(!is_loopback_ws("ws://127.0.0.1/"));

        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("remote.json");
        std::fs::write(&p, r#"{"url":"ws://127.0.0.1:4000/","token":"0123456789abcdefXYZ"}"#).unwrap();
        let info = RemoteInfo::load(&p).unwrap();
        assert_eq!(info.connect_url(), "ws://127.0.0.1:4000/?token=0123456789abcdefXYZ");
        std::fs::write(&p, r#"{"url":"ws://192.168.1.2:4000/","token":"0123456789abcdefXYZ"}"#).unwrap();
        assert!(RemoteInfo::load(&p).unwrap_err().contains("non-loopback"));
        assert!(RemoteInfo::load(&dir.path().join("missing.json")).unwrap_err().contains("not reachable"));
    }

    #[test]
    fn first_prompt_creates_the_conversation() {
        let mut c = codec(None);
        assert_eq!(c.open().events, [AgentEvent::Ready { agent_session_id: None }]);
        let p = c.prompt("fix the login bug").unwrap();
        assert_eq!(
            p.send[0],
            json!({"id":1,"method":"runs.prompt","params":{"workspace":"/repos/app","text":"fix the login bug","mode":"ask"}})
        );
        assert!(c.prompt("and add a test").unwrap().send.is_empty(), "waits for the conversation id");
        let r = c.receive(json!({"id":1,"result":{"conversationId":"c-1"}}));
        assert_eq!(r.events, [AgentEvent::Ready { agent_session_id: Some("c-1".into()) }]);
        assert_eq!(
            r.send[0]["params"],
            json!({"workspace":"/repos/app","text":"and add a test","mode":"ask","conversationId":"c-1"})
        );
    }

    #[test]
    fn maps_turns_dialogs_and_status() {
        let mut c = codec(Some("c-1"));
        let open = c.open();
        assert_eq!(open.send[0]["method"], "runs.list");
        c.receive(
            json!({"id":1,"result":[{"conversationId":"c-1","status":"running","dialogs":[],"activity":{}}]}),
        );

        // other conversations are ignored
        assert!(
            c.receive(json!({"event":"run.status","data":{"conversationId":"other","status":"idle"}}))
                .events
                .is_empty()
        );

        let t = c.receive(json!({"event":"run.turn","data":{"conversationId":"c-1","turn":{
            "kind":"assistant","id":"a1","text":"","partial":true,
            "toolCalls":[{"id":"t1","name":"bash","args":{"command":"pnpm test"},"status":"running"}]}}}));
        assert_eq!(
            t.events,
            [AgentEvent::ToolCall {
                id: "t1".into(),
                title: "pnpm test".into(),
                status: ToolStatus::Running
            }]
        );
        // the same turn again (streaming) does not repeat the tool call
        let again = c.receive(json!({"event":"run.turn","data":{"conversationId":"c-1","turn":{
            "kind":"assistant","id":"a1","text":"Run","partial":true,
            "toolCalls":[{"id":"t1","name":"bash","args":{"command":"pnpm test"},"status":"running"}]}}}));
        assert!(again.events.is_empty());

        let d = c.receive(json!({"event":"run.dialog","data":{"conversationId":"c-1","dialog":{
            "id":"d1","method":"confirm","title":"Allow bash?","message":"git push origin main"}}}));
        let AgentEvent::Permission(req) = &d.events[0] else { panic!("{d:?}") };
        assert_eq!(
            (req.tool.as_str(), req.title.as_str(), req.detail.as_deref()),
            ("bash", "git push origin main", Some("git push origin main"))
        );
        assert_eq!(
            crate::voice::speakable(AgentKind::SeviDesktop, &d.events[0], None).unwrap(),
            "Sevi Desktop wants to run git push origin main. Approve?"
        );
        let no = c.decide("d1", Decision::Deny).unwrap();
        assert_eq!(no.send[0]["method"], "runs.respond");
        assert_eq!(
            no.send[0]["params"],
            json!({"conversationId":"c-1","id":"d1","answer":{"confirmed":false}})
        );

        let fin = c.receive(json!({"event":"run.turn","data":{"conversationId":"c-1","turn":{
            "kind":"assistant","id":"a1","text":"Tests pass.","toolCalls":[
            {"id":"t1","name":"bash","args":{"command":"pnpm test"},"status":"done"}]}}}));
        assert_eq!(
            fin.events,
            [
                AgentEvent::ToolCall { id: "t1".into(), title: "pnpm test".into(), status: ToolStatus::Done },
                AgentEvent::Message { text: "Tests pass.".into() },
            ]
        );
        let idle = c.receive(json!({"event":"run.status","data":{"conversationId":"c-1","status":"idle"}}));
        assert_eq!(idle.events, [AgentEvent::TurnEnded(TurnOutcome::Completed)]);
    }

    #[test]
    fn dialogs_closed_in_the_app_are_withdrawn() {
        let mut c = codec(Some("c-1"));
        let e = c.receive(json!({"event":"run.dialog","data":{"conversationId":"c-1","dialog":{"id":"d2","method":"confirm","title":"Allow edit?","message":"src/a.txt"}}}));
        let AgentEvent::Permission(req) = &e.events[0] else { panic!() };
        assert_eq!(req.title, "edit src/a.txt");
        let closed = c.receive(json!({"event":"run.dialogClosed","data":{"conversationId":"c-1","id":"d2"}}));
        assert_eq!(closed.events, [AgentEvent::PermissionResolved { id: "d2".into() }]);
        assert!(c.decide("d2", Decision::Allow).is_err());
        let sel = c.receive(json!({"event":"run.dialog","data":{"conversationId":"c-1","dialog":{"id":"d3","method":"select","title":"Pick a branch"}}}));
        assert!(matches!(&sel.events[0], AgentEvent::Error { message } if message.contains("Pick a branch")));
    }

    #[test]
    fn interrupt_aborts_the_run() {
        let mut c = codec(Some("c-1"));
        assert!(c.interrupt().send.is_empty(), "nothing runs");
        c.receive(json!({"event":"run.status","data":{"conversationId":"c-1","status":"running"}}));
        let s = c.interrupt();
        assert_eq!(s.send[0]["method"], "runs.abort");
        let e = c.receive(json!({"event":"run.status","data":{"conversationId":"c-1","status":"error","error":"model down"}}));
        assert_eq!(e.events, [AgentEvent::TurnEnded(TurnOutcome::Failed { message: "model down".into() })]);
    }
}
