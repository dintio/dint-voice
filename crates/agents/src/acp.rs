//! Any agent that speaks ACP (Agent Client Protocol, JSON-RPC 2.0 over stdio): Gemini CLI
//! (`gemini --experimental-acp`, verified with 0.23.0), and the ACP adapters for Claude Code and
//! Codex. Schema: `@agentclientprotocol/sdk` 2.15 `schema/v1/schema.json`.
//!
//! ```text
//! → initialize {protocolVersion:1, clientCapabilities:{fs:{..false}, terminal:false}}
//! → session/new {cwd, mcpServers:[]}        (session/load when resuming and loadSession is on)
//! → session/prompt {sessionId, prompt:[{type:"text",text}]}   ← result {stopReason}
//! ← session/update {sessionId, update:{sessionUpdate:"agent_message_chunk"|"tool_call"|...}}
//! ← session/request_permission {sessionId, toolCall, options:[{optionId,name,kind}]} (request)
//! → result {outcome:{outcome:"selected", optionId}} | {outcome:{outcome:"cancelled"}}
//! → session/cancel {sessionId} (notification)
//! ```
//!
//! We advertise no file-system or terminal capability, so the agent uses its own tools; the
//! client-side `fs/*` and `terminal/*` requests are refused if an agent sends them anyway.

use std::collections::{HashMap, VecDeque};

use serde_json::{Value, json};

use crate::codec::{
    Codec, CodecError, Frame, LaunchSpec, RequestIds, Step, id_key, one_line, rpc_error, rpc_notification,
    rpc_request, rpc_result,
};
use crate::model::{
    AgentEvent, AgentKind, Decision, PermissionRequest, SessionOptions, ToolStatus, TurnOutcome,
};

/// ACP protocol version we speak.
pub const PROTOCOL_VERSION: u64 = 1;

/// Gemini CLI in ACP mode.
pub fn gemini_launch(opts: &SessionOptions) -> LaunchSpec {
    let mut args = vec!["--experimental-acp".to_owned()];
    if let Some(model) = &opts.model {
        args.extend(["--model".into(), model.clone()]);
    }
    LaunchSpec {
        program: "gemini".into(),
        args,
        env_passthrough: [
            "GEMINI_API_KEY",
            "GOOGLE_API_KEY",
            "GOOGLE_CLOUD_PROJECT",
            "GOOGLE_CLOUD_PROJECT_ID",
            "GOOGLE_CLOUD_LOCATION",
            "GOOGLE_GENAI_USE_VERTEXAI",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "USER",
            "SHELL",
            "TERM",
        ]
        .map(String::from)
        .into(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    Initialize,
    NewSession,
    Prompt,
}

/// ACP codec.
#[derive(Debug)]
pub struct AcpCodec {
    kind: AgentKind,
    opts: SessionOptions,
    ids: RequestIds,
    calls: HashMap<u64, Pending>,
    session_id: Option<String>,
    load_session: bool,
    prompting: bool,
    queued: VecDeque<String>,
    /// Permission requests: our id → (JSON-RPC id as received, options).
    approvals: HashMap<String, (Value, Vec<(String, String)>)>,
    /// Tool call id → title.
    tools: HashMap<String, String>,
    /// Text streamed in the current turn (reported as one [`AgentEvent::Message`] at the end).
    text: String,
}

impl AcpCodec {
    /// A codec for an ACP agent of this kind.
    pub fn new(kind: AgentKind, opts: SessionOptions) -> Self {
        Self {
            kind,
            opts,
            ids: RequestIds::default(),
            calls: HashMap::new(),
            session_id: None,
            load_session: false,
            prompting: false,
            queued: VecDeque::new(),
            approvals: HashMap::new(),
            tools: HashMap::new(),
            text: String::new(),
        }
    }

    fn call(&mut self, kind: Pending, method: &str, params: Value) -> Frame {
        let id = self.ids.next_id();
        self.calls.insert(id, kind);
        rpc_request(id, method, params)
    }

    fn send_prompt(&mut self, text: &str) -> Frame {
        self.prompting = true;
        self.text.clear();
        let sid = self.session_id.clone().unwrap_or_default();
        self.call(
            Pending::Prompt,
            "session/prompt",
            json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": text }] }),
        )
    }

    fn next_queued(&mut self) -> Step {
        if self.session_id.is_some()
            && !self.prompting
            && let Some(text) = self.queued.pop_front()
        {
            return Step::send([self.send_prompt(&text)]);
        }
        Step::none()
    }

    fn end_turn(&mut self, outcome: TurnOutcome) -> Step {
        self.prompting = false;
        let mut step = Step::none();
        let text = std::mem::take(&mut self.text);
        if !text.trim().is_empty() {
            step.events.push(AgentEvent::Message { text });
        }
        // Requests still open when the turn ends are void.
        for id in std::mem::take(&mut self.approvals).into_keys() {
            step.events.push(AgentEvent::PermissionResolved { id });
        }
        step.events.push(AgentEvent::TurnEnded(outcome));
        step.extend(self.next_queued());
        step
    }

    fn on_response(&mut self, frame: &Value) -> Step {
        let Some(kind) = frame["id"].as_u64().and_then(|id| self.calls.remove(&id)) else {
            return Step::none();
        };
        if let Some(err) = frame.get("error") {
            let mut message = err["message"].as_str().unwrap_or("request failed").to_owned();
            if let Some(details) = err["data"]["details"].as_str() {
                message = format!("{message}: {}", one_line(details, 160));
            }
            return match kind {
                Pending::Prompt => self.end_turn(TurnOutcome::Failed { message }),
                Pending::NewSession if message.contains("Authentication required") => {
                    Step::events([AgentEvent::Error {
                        message: format!(
                            "{message}. Sign in once in a terminal (run `{}`), then try again.",
                            self.kind.id()
                        ),
                    }])
                }
                _ => Step::events([AgentEvent::Error { message }]),
            };
        }
        let result = &frame["result"];
        match kind {
            Pending::Initialize => {
                self.load_session = result["agentCapabilities"]["loadSession"].as_bool() == Some(true);
                let mut params = json!({ "cwd": self.opts.cwd, "mcpServers": [] });
                let method = match &self.opts.resume {
                    Some(id) if self.load_session => {
                        params["sessionId"] = json!(id);
                        self.session_id = Some(id.clone());
                        "session/load"
                    }
                    _ => "session/new",
                };
                Step::send([self.call(Pending::NewSession, method, params)])
            }
            Pending::NewSession => {
                if let Some(id) = result["sessionId"].as_str() {
                    self.session_id = Some(id.to_owned());
                }
                let mut step =
                    Step::events([AgentEvent::Ready { agent_session_id: self.session_id.clone() }]);
                step.extend(self.next_queued());
                step
            }
            Pending::Prompt => {
                let outcome = match result["stopReason"].as_str() {
                    Some("cancelled") => TurnOutcome::Cancelled,
                    Some("refusal") => TurnOutcome::Failed { message: "the agent refused".into() },
                    Some("max_tokens") => {
                        TurnOutcome::Failed { message: "the answer hit the token limit".into() }
                    }
                    Some("max_turn_requests") => {
                        TurnOutcome::Failed { message: "the agent hit its turn limit".into() }
                    }
                    _ => TurnOutcome::Completed,
                };
                self.end_turn(outcome)
            }
        }
    }

    fn on_update(&mut self, update: &Value) -> Step {
        match update["sessionUpdate"].as_str().unwrap_or_default() {
            "agent_message_chunk" => match update["content"]["text"].as_str() {
                Some(t) if update["content"]["type"] == "text" => {
                    self.text.push_str(t);
                    Step::events([AgentEvent::MessageDelta { text: t.to_owned() }])
                }
                _ => Step::none(),
            },
            "tool_call" => {
                let id = update["toolCallId"].as_str().unwrap_or_default().to_owned();
                let title = one_line(update["title"].as_str().unwrap_or("tool"), 80);
                self.tools.insert(id.clone(), title.clone());
                let status = tool_status(&update["status"]).unwrap_or(ToolStatus::Running);
                Step::events([AgentEvent::ToolCall { id, title, status }])
            }
            "tool_call_update" => {
                let id = update["toolCallId"].as_str().unwrap_or_default().to_owned();
                let Some(status) = tool_status(&update["status"]) else { return Step::none() };
                if let Some(t) = update["title"].as_str() {
                    self.tools.insert(id.clone(), one_line(t, 80));
                }
                let title = self.tools.get(&id).cloned().unwrap_or_else(|| "tool".into());
                Step::events([AgentEvent::ToolCall { id, title, status }])
            }
            _ => Step::none(),
        }
    }

    fn on_server_request(&mut self, frame: &Value) -> Step {
        if frame["method"] != "session/request_permission" {
            return Step::send([rpc_error(&frame["id"], -32601, "not supported by Dint Voice")]);
        }
        let p = &frame["params"];
        let options: Vec<(String, String)> = p["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|o| Some((o["optionId"].as_str()?.to_owned(), o["kind"].as_str()?.to_owned())))
            .collect();
        let tool_id = p["toolCall"]["toolCallId"].as_str().unwrap_or_default();
        let title = p["toolCall"]["title"]
            .as_str()
            .map(|t| one_line(t, 80))
            .or_else(|| self.tools.get(tool_id).cloned())
            .unwrap_or_else(|| "Use a tool".into());
        let tool = p["toolCall"]["kind"].as_str().unwrap_or("tool").to_owned();
        let id = id_key(&frame["id"]);
        self.approvals.insert(id.clone(), (frame["id"].clone(), options));
        Step::events([AgentEvent::Permission(PermissionRequest { id, tool, title, detail: None })])
    }
}

fn tool_status(v: &Value) -> Option<ToolStatus> {
    match v.as_str()? {
        "pending" | "in_progress" => Some(ToolStatus::Running),
        "completed" => Some(ToolStatus::Done),
        "failed" => Some(ToolStatus::Failed),
        _ => None,
    }
}

/// Picks the option for a decision: the matching kind, else the closest one (always → once).
fn pick_option(options: &[(String, String)], decision: Decision) -> Option<&str> {
    let order: &[&str] = match decision {
        Decision::Allow => &["allow_once", "allow_always"],
        Decision::AllowAlways => &["allow_always", "allow_once"],
        Decision::Deny => &["reject_once", "reject_always"],
    };
    order.iter().find_map(|kind| options.iter().find(|(_, k)| k == kind).map(|(id, _)| id.as_str()))
}

impl Codec for AcpCodec {
    fn kind(&self) -> AgentKind {
        self.kind
    }

    fn open(&mut self) -> Step {
        Step::send([self.call(
            Pending::Initialize,
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false },
                "clientInfo": { "name": "dint-voice", "version": env!("CARGO_PKG_VERSION") },
            }),
        )])
    }

    fn prompt(&mut self, text: &str) -> Result<Step, CodecError> {
        if self.session_id.is_some() && !self.prompting {
            return Ok(Step::send([self.send_prompt(text)]));
        }
        self.queued.push_back(text.to_owned());
        Ok(Step::none())
    }

    fn decide(&mut self, request_id: &str, decision: Decision) -> Result<Step, CodecError> {
        let (rpc_id, options) =
            self.approvals.remove(request_id).ok_or_else(|| CodecError::UnknownRequest(request_id.into()))?;
        let outcome = match pick_option(&options, decision) {
            Some(option) => json!({ "outcome": "selected", "optionId": option }),
            // No reject option offered: cancelling is the only safe "no".
            None => json!({ "outcome": "cancelled" }),
        };
        let mut step = Step::send([rpc_result(&rpc_id, json!({ "outcome": outcome }))]);
        step.events.push(AgentEvent::PermissionResolved { id: request_id.into() });
        Ok(step)
    }

    fn interrupt(&mut self) -> Step {
        self.queued.clear();
        let Some(sid) = self.session_id.clone() else { return Step::none() };
        if !self.prompting {
            return Step::none();
        }
        // ACP: the client must answer open permission requests with `cancelled`.
        let mut step = Step::none();
        for (id, (rpc_id, _)) in std::mem::take(&mut self.approvals) {
            step.send.push(rpc_result(&rpc_id, json!({ "outcome": { "outcome": "cancelled" } })));
            step.events.push(AgentEvent::PermissionResolved { id });
        }
        step.send.push(rpc_notification("session/cancel", json!({ "sessionId": sid })));
        step
    }

    fn receive(&mut self, frame: Frame) -> Step {
        let has_id = frame.get("id").is_some_and(|v| !v.is_null());
        match (has_id, frame.get("method").is_some()) {
            (true, true) => self.on_server_request(&frame),
            (true, false) => self.on_response(&frame),
            (false, true) if frame["method"] == "session/update" => {
                self.on_update(&frame["params"]["update"])
            }
            _ => Step::none(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codec() -> AcpCodec {
        AcpCodec::new(AgentKind::Gemini, SessionOptions { cwd: "/w".into(), resume: None, model: None })
    }

    fn ready() -> AcpCodec {
        let mut c = codec();
        c.open();
        c.receive(json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":false}}}));
        c.receive(json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"sess-1"}}));
        c
    }

    #[test]
    fn handshake_matches_gemini() {
        let mut c = codec();
        let open = c.open();
        assert_eq!(open.send[0]["method"], "initialize");
        assert_eq!(open.send[0]["params"]["protocolVersion"], 1);
        assert_eq!(open.send[0]["params"]["clientCapabilities"]["terminal"], false);
        c.prompt("hi").unwrap();
        // the initialize result Gemini CLI 0.23.0 sends
        let init = c.receive(json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,
            "authMethods":[{"id":"oauth-personal","name":"Log in with Google"}],
            "agentCapabilities":{"loadSession":false,"promptCapabilities":{"image":true}}}}));
        assert_eq!(init.send[0]["method"], "session/new");
        assert_eq!(init.send[0]["params"], json!({"cwd":"/w","mcpServers":[]}));
        let ready = c.receive(json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"sess-1"}}));
        assert_eq!(ready.events, [AgentEvent::Ready { agent_session_id: Some("sess-1".into()) }]);
        assert_eq!(ready.send[0]["method"], "session/prompt");
        assert_eq!(ready.send[0]["params"]["prompt"], json!([{"type":"text","text":"hi"}]));
    }

    #[test]
    fn auth_error_says_how_to_sign_in() {
        let mut c = codec();
        c.open();
        c.receive(json!({"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{}}}));
        let e = c.receive(
            json!({"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required"}}),
        );
        let [AgentEvent::Error { message }] = e.events.as_slice() else { panic!() };
        assert!(message.contains("run `gemini`"), "{message}");
    }

    #[test]
    fn resume_uses_session_load_when_supported() {
        let mut c = AcpCodec::new(
            AgentKind::Gemini,
            SessionOptions { cwd: "/w".into(), resume: Some("old".into()), model: None },
        );
        c.open();
        let init =
            c.receive(json!({"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{"loadSession":true}}}));
        assert_eq!(init.send[0]["method"], "session/load");
        assert_eq!(init.send[0]["params"]["sessionId"], "old");
    }

    #[test]
    fn maps_a_turn_with_permission() {
        let mut c = ready();
        c.prompt("make a file").unwrap();
        let d = c.receive(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-1",
            "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Sure. "}}}}));
        assert_eq!(d.events, [AgentEvent::MessageDelta { text: "Sure. ".into() }]);
        let t = c.receive(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-1",
            "update":{"sessionUpdate":"tool_call","toolCallId":"t1","title":"WriteFile y.txt","kind":"edit","status":"pending"}}}));
        assert_eq!(
            t.events,
            [AgentEvent::ToolCall {
                id: "t1".into(),
                title: "WriteFile y.txt".into(),
                status: ToolStatus::Running
            }]
        );
        let ask = c.receive(json!({"jsonrpc":"2.0","id":0,"method":"session/request_permission","params":{
            "sessionId":"sess-1","toolCall":{"toolCallId":"t1","title":"WriteFile y.txt","kind":"edit"},
            "options":[{"optionId":"proceed_always","name":"Always","kind":"allow_always"},
                       {"optionId":"proceed_once","name":"Yes","kind":"allow_once"},
                       {"optionId":"cancel","name":"No","kind":"reject_once"}]}}));
        let AgentEvent::Permission(req) = &ask.events[0] else { panic!() };
        assert_eq!((req.tool.as_str(), req.title.as_str()), ("edit", "WriteFile y.txt"));
        let ok = c.decide(&req.id, Decision::Allow).unwrap();
        assert_eq!(
            ok.send[0],
            json!({"jsonrpc":"2.0","id":0,"result":{"outcome":{"outcome":"selected","optionId":"proceed_once"}}})
        );
        let u = c.receive(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-1",
            "update":{"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed"}}}));
        assert_eq!(
            u.events,
            [AgentEvent::ToolCall {
                id: "t1".into(),
                title: "WriteFile y.txt".into(),
                status: ToolStatus::Done
            }]
        );
        c.receive(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-1",
            "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Done."}}}}));
        let end = c.receive(json!({"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}));
        assert_eq!(
            end.events,
            [
                AgentEvent::Message { text: "Sure. Done.".into() },
                AgentEvent::TurnEnded(TurnOutcome::Completed)
            ]
        );
    }

    #[test]
    fn deny_picks_reject_or_cancels() {
        assert_eq!(
            pick_option(
                &[("a".into(), "allow_once".into()), ("r".into(), "reject_once".into())],
                Decision::Deny
            ),
            Some("r")
        );
        assert_eq!(pick_option(&[("a".into(), "allow_once".into())], Decision::AllowAlways), Some("a"));
        let mut c = ready();
        c.receive(json!({"jsonrpc":"2.0","id":"p","method":"session/request_permission","params":{
            "toolCall":{"toolCallId":"x"},"options":[{"optionId":"a","name":"Yes","kind":"allow_once"}]}}));
        let s = c.decide("s:p", Decision::Deny).unwrap();
        assert_eq!(s.send[0]["result"]["outcome"], json!({"outcome":"cancelled"}));
    }

    #[test]
    fn cancel_answers_open_requests_first() {
        let mut c = ready();
        c.prompt("x").unwrap();
        c.receive(json!({"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{
            "toolCall":{"toolCallId":"x","title":"rm"},"options":[]}}));
        let s = c.interrupt();
        assert_eq!(s.send[0]["result"]["outcome"]["outcome"], "cancelled");
        assert_eq!(
            s.send[1],
            json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"sess-1"}})
        );
        let end = c.receive(json!({"jsonrpc":"2.0","id":3,"result":{"stopReason":"cancelled"}}));
        assert_eq!(end.events, [AgentEvent::TurnEnded(TurnOutcome::Cancelled)]);
    }

    #[test]
    fn client_side_fs_requests_are_refused() {
        let s = ready().receive(json!({"jsonrpc":"2.0","id":4,"method":"fs/read_text_file","params":{}}));
        assert_eq!(s.send[0]["error"]["code"], -32601);
    }
}
