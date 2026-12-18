//! Claude Code over its stream-json control protocol (what the Claude Agent SDK speaks):
//!
//! ```text
//! claude -p --input-format stream-json --output-format stream-json --verbose
//!        --permission-prompt-tool stdio [--resume <id>] [--model <m>]
//! → {"type":"control_request","request_id":"dint-init","request":{"subtype":"initialize"}}
//! → {"type":"user","message":{"role":"user","content":"..."}}
//! ← {"type":"system","subtype":"init","session_id":"..."}
//! ← {"type":"assistant","message":{"content":[{"type":"text"|"tool_use",...}]}}
//! ← {"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{...}}}
//! → {"type":"control_response","response":{"subtype":"success","request_id":"r1","response":{"behavior":"allow","updatedInput":{...}}}}
//! ← {"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"...","is_error":false}]}}
//! ← {"type":"result","subtype":"success"|"error_*",...}
//! ```
//!
//! Verified against Claude Code 2.1.340: without the `initialize` control request, permission
//! prompts are denied instead of sent to the host.

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::codec::{Codec, CodecError, Frame, LaunchSpec, Step, one_line};
use crate::model::{
    AgentEvent, AgentKind, Decision, PermissionRequest, SessionOptions, ToolStatus, TurnOutcome,
};

/// Request id of the `initialize` control request.
const INIT_ID: &str = "dint-init";
/// Request id prefix of `interrupt` control requests.
const INTERRUPT_PREFIX: &str = "dint-interrupt-";

/// The command line for a session.
pub fn launch(opts: &SessionOptions) -> LaunchSpec {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--permission-prompt-tool",
        "stdio",
    ]
    .map(String::from)
    .into();
    if let Some(id) = &opts.resume {
        args.extend(["--resume".into(), id.clone()]);
    }
    if let Some(model) = &opts.model {
        args.extend(["--model".into(), model.clone()]);
    }
    LaunchSpec {
        program: "claude".into(),
        args,
        env_passthrough: ["ANTHROPIC_API_KEY", "CLAUDE_CONFIG_DIR", "USER", "SHELL", "TERM"]
            .map(String::from)
            .into(),
    }
}

/// Claude Code codec.
#[derive(Debug, Default)]
pub struct ClaudeCodec {
    /// Pending `can_use_tool` requests: request id → (tool input sent back as `updatedInput`,
    /// the agent's `permission_suggestions` sent back as `updatedPermissions` for "always").
    pending: HashMap<String, (Value, Value)>,
    /// Tool-use id → title, to report results with the same title.
    tools: HashMap<String, String>,
    interrupts: u64,
    ready_sent: bool,
}

impl ClaudeCodec {
    /// A new codec.
    pub fn new() -> Self {
        Self::default()
    }

    fn on_assistant(&mut self, msg: &Value) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        let mut text = String::new();
        for block in msg["message"]["content"].as_array().into_iter().flatten() {
            match block["type"].as_str() {
                Some("text") => text.push_str(block["text"].as_str().unwrap_or_default()),
                Some("tool_use") => {
                    let id = block["id"].as_str().unwrap_or_default().to_owned();
                    let name = block["name"].as_str().unwrap_or("tool");
                    let title = tool_title(name, &block["input"]);
                    self.tools.insert(id.clone(), title.clone());
                    events.push(AgentEvent::ToolCall { id, title, status: ToolStatus::Running });
                }
                _ => {}
            }
        }
        if !text.trim().is_empty() {
            events.insert(0, AgentEvent::Message { text });
        }
        events
    }

    fn on_user(&mut self, msg: &Value) -> Vec<AgentEvent> {
        let blocks = msg["message"]["content"].as_array().into_iter().flatten();
        blocks
            .filter(|b| b["type"] == "tool_result")
            .filter_map(|b| {
                let id = b["tool_use_id"].as_str()?.to_owned();
                let title = self.tools.remove(&id).unwrap_or_else(|| "tool".into());
                let status =
                    if b["is_error"].as_bool() == Some(true) { ToolStatus::Failed } else { ToolStatus::Done };
                Some(AgentEvent::ToolCall { id, title, status })
            })
            .collect()
    }

    fn on_control_request(&mut self, msg: &Value) -> Step {
        let request_id = msg["request_id"].as_str().unwrap_or_default().to_owned();
        let req = &msg["request"];
        if req["subtype"] != "can_use_tool" {
            // Hooks, MCP messages, ...: we registered none, so refuse rather than hang the agent.
            return Step::send([control_error(&request_id, "not supported by Dint Voice")]);
        }
        let tool = req["tool_name"].as_str().unwrap_or("tool").to_owned();
        let input = req["input"].clone();
        let title = tool_title(&tool, &input);
        let detail = req["description"].as_str().or(req["decision_reason"].as_str()).map(str::to_owned);
        self.pending.insert(request_id.clone(), (input, req["permission_suggestions"].clone()));
        Step::events([AgentEvent::Permission(PermissionRequest { id: request_id, tool, title, detail })])
    }
}

impl Codec for ClaudeCodec {
    fn kind(&self) -> AgentKind {
        AgentKind::ClaudeCode
    }

    fn open(&mut self) -> Step {
        Step::send([json!({
            "type": "control_request",
            "request_id": INIT_ID,
            "request": { "subtype": "initialize" },
        })])
    }

    fn prompt(&mut self, text: &str) -> Result<Step, CodecError> {
        // Claude Code queues user messages sent during a turn and answers them in order.
        Ok(Step::send([json!({ "type": "user", "message": { "role": "user", "content": text } })]))
    }

    fn decide(&mut self, request_id: &str, decision: Decision) -> Result<Step, CodecError> {
        let (input, suggestions) =
            self.pending.remove(request_id).ok_or_else(|| CodecError::UnknownRequest(request_id.into()))?;
        let response = match decision {
            Decision::Allow => json!({ "behavior": "allow", "updatedInput": input }),
            // "always": apply the rules Claude Code itself proposed (e.g. allow `Bash(pnpm test:*)`)
            Decision::AllowAlways if suggestions.as_array().is_some_and(|a| !a.is_empty()) => {
                json!({ "behavior": "allow", "updatedInput": input, "updatedPermissions": suggestions })
            }
            Decision::AllowAlways => json!({ "behavior": "allow", "updatedInput": input }),
            Decision::Deny => json!({ "behavior": "deny", "message": "Denied by the user from Dint Voice." }),
        };
        let mut step = Step::send([json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": request_id, "response": response },
        })]);
        step.events.push(AgentEvent::PermissionResolved { id: request_id.into() });
        Ok(step)
    }

    fn interrupt(&mut self) -> Step {
        self.interrupts += 1;
        let mut step = Step::send([json!({
            "type": "control_request",
            "request_id": format!("{INTERRUPT_PREFIX}{}", self.interrupts),
            "request": { "subtype": "interrupt" },
        })]);
        // Pending prompts die with the turn.
        for id in std::mem::take(&mut self.pending).into_keys() {
            step.events.push(AgentEvent::PermissionResolved { id });
        }
        step
    }

    fn receive(&mut self, frame: Frame) -> Step {
        match frame["type"].as_str() {
            Some("system") if frame["subtype"] == "init" => {
                if self.ready_sent {
                    return Step::none();
                }
                self.ready_sent = true;
                let id = frame["session_id"].as_str().map(str::to_owned);
                Step::events([AgentEvent::Ready { agent_session_id: id }])
            }
            Some("assistant") => Step::events(self.on_assistant(&frame)),
            Some("user") => Step::events(self.on_user(&frame)),
            Some("control_request") => self.on_control_request(&frame),
            Some("control_cancel_request") => {
                let id = frame["request_id"].as_str().unwrap_or_default().to_owned();
                if self.pending.remove(&id).is_some() {
                    Step::events([AgentEvent::PermissionResolved { id }])
                } else {
                    Step::none()
                }
            }
            Some("control_response") => {
                let r = &frame["response"];
                if r["subtype"] == "error" && r["request_id"] == INIT_ID {
                    let message = r["error"].as_str().unwrap_or("initialize failed").to_owned();
                    return Step::events([AgentEvent::Error { message }]);
                }
                Step::none()
            }
            Some("result") => {
                for id in std::mem::take(&mut self.pending).into_keys() {
                    tracing::debug!(id, "permission request still pending at turn end");
                }
                let outcome = match frame["subtype"].as_str() {
                    Some("success") if frame["is_error"].as_bool() != Some(true) => TurnOutcome::Completed,
                    Some(s) if s.contains("interrupt") => TurnOutcome::Cancelled,
                    Some(s) => TurnOutcome::Failed { message: failure_message(s, &frame) },
                    None => TurnOutcome::Failed { message: "unknown result".into() },
                };
                Step::events([AgentEvent::TurnEnded(outcome)])
            }
            _ => Step::none(),
        }
    }
}

fn failure_message(subtype: &str, frame: &Value) -> String {
    match subtype {
        "error_max_turns" => "the agent hit its turn limit".into(),
        "error_during_execution" => "the agent stopped with an error".into(),
        _ => frame["result"].as_str().map(|r| one_line(r, 120)).unwrap_or_else(|| subtype.replace('_', " ")),
    }
}

fn control_error(request_id: &str, message: &str) -> Frame {
    json!({
        "type": "control_response",
        "response": { "subtype": "error", "request_id": request_id, "error": message },
    })
}

/// Short title for a Claude Code tool call: the command, the file, or the tool name.
pub fn tool_title(tool: &str, input: &Value) -> String {
    let field = |k: &str| input.get(k).and_then(Value::as_str);
    match tool {
        "Bash" => field("command").map(|c| one_line(c, 80)).unwrap_or_else(|| "Bash".into()),
        "Edit" | "MultiEdit" | "Write" | "Read" | "NotebookEdit" => match field("file_path") {
            Some(p) => format!("{tool} {}", short_path(p)),
            None => tool.into(),
        },
        "WebFetch" => field("url").map(|u| format!("Fetch {u}")).unwrap_or_else(|| tool.into()),
        "Grep" | "Glob" => field("pattern").map(|p| format!("{tool} {p}")).unwrap_or_else(|| tool.into()),
        _ => tool.into(),
    }
}

/// Last two path components (`crates/agents/src/x.rs` → `src/x.rs`), enough to speak.
pub fn short_path(p: &str) -> String {
    let parts: Vec<&str> = p.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    match parts.len() {
        0 => p.into(),
        1 => parts[0].into(),
        n => format!("{}/{}", parts[n - 2], parts[n - 1]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codec() -> ClaudeCodec {
        ClaudeCodec::new()
    }

    #[test]
    fn launch_resumes_and_sets_model() {
        let spec = launch(&SessionOptions {
            cwd: "/tmp".into(),
            resume: Some("abc".into()),
            model: Some("haiku".into()),
        });
        assert_eq!(spec.program, "claude");
        let args = spec.args.join(" ");
        assert!(args.contains("--input-format stream-json --output-format stream-json --verbose"));
        assert!(args.contains("--permission-prompt-tool stdio"));
        assert!(args.ends_with("--resume abc --model haiku"));
    }

    #[test]
    fn open_registers_as_permission_host() {
        let step = codec().open();
        assert_eq!(step.send.len(), 1);
        assert_eq!(step.send[0]["request"]["subtype"], "initialize");
    }

    #[test]
    fn prompt_is_a_user_message() {
        let step = codec().prompt("fix the build").unwrap();
        assert_eq!(step.send[0], json!({"type":"user","message":{"role":"user","content":"fix the build"}}));
    }

    /// Frames recorded from Claude Code 2.1.340 (trimmed).
    #[test]
    fn maps_a_recorded_turn_with_an_approval() {
        let mut c = codec();
        let init = c.receive(json!({"type":"system","subtype":"init","cwd":"/tmp","session_id":"s-1"}));
        assert_eq!(init.events, [AgentEvent::Ready { agent_session_id: Some("s-1".into()) }]);
        // a second init (after --resume) does not report again
        assert!(c.receive(json!({"type":"system","subtype":"init","session_id":"s-1"})).events.is_empty());

        let tool = c.receive(json!({"type":"assistant","message":{"content":[
            {"type":"thinking","thinking":"..."},
            {"type":"tool_use","id":"tu1","name":"Bash","input":{"command":"echo hi > x.txt","description":"Write"}}
        ]}}));
        assert_eq!(
            tool.events,
            [AgentEvent::ToolCall {
                id: "tu1".into(),
                title: "echo hi > x.txt".into(),
                status: ToolStatus::Running
            }]
        );

        let ask = c.receive(json!({"type":"control_request","request_id":"r1","request":{
            "subtype":"can_use_tool","tool_name":"Bash",
            "input":{"command":"echo hi > x.txt","description":"Write"},
            "description":"Write \"hi\" to x.txt"}}));
        assert!(ask.send.is_empty());
        assert_eq!(
            ask.events,
            [AgentEvent::Permission(PermissionRequest {
                id: "r1".into(),
                tool: "Bash".into(),
                title: "echo hi > x.txt".into(),
                detail: Some("Write \"hi\" to x.txt".into()),
            })]
        );

        let ok = c.decide("r1", Decision::Allow).unwrap();
        assert_eq!(
            ok.send[0],
            json!({"type":"control_response","response":{"subtype":"success","request_id":"r1",
                "response":{"behavior":"allow","updatedInput":{"command":"echo hi > x.txt","description":"Write"}}}})
        );
        assert_eq!(ok.events, [AgentEvent::PermissionResolved { id: "r1".into() }]);
        assert_eq!(c.decide("r1", Decision::Allow).unwrap_err(), CodecError::UnknownRequest("r1".into()));

        let done = c.receive(json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":"tu1","content":"","is_error":false}]}}));
        assert_eq!(
            done.events,
            [AgentEvent::ToolCall {
                id: "tu1".into(),
                title: "echo hi > x.txt".into(),
                status: ToolStatus::Done
            }]
        );

        let msg =
            c.receive(json!({"type":"assistant","message":{"content":[{"type":"text","text":"Done."}]}}));
        assert_eq!(msg.events, [AgentEvent::Message { text: "Done.".into() }]);
        let end = c.receive(json!({"type":"result","subtype":"success","is_error":false,"result":"Done."}));
        assert_eq!(end.events, [AgentEvent::TurnEnded(TurnOutcome::Completed)]);
    }

    #[test]
    fn always_returns_the_agents_suggested_rules() {
        let mut c = codec();
        let rules = json!([{"type":"addRules","rules":[{"toolName":"Bash","ruleContent":"pnpm test:*"}],
            "behavior":"allow","destination":"session"}]);
        c.receive(json!({"type":"control_request","request_id":"r9","request":{
            "subtype":"can_use_tool","tool_name":"Bash","input":{"command":"pnpm test"},
            "permission_suggestions":rules}}));
        let step = c.decide("r9", Decision::AllowAlways).unwrap();
        assert_eq!(step.send[0]["response"]["response"]["updatedPermissions"], rules);
        c.receive(json!({"type":"control_request","request_id":"r10","request":{
            "subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"}}}));
        let once = c.decide("r10", Decision::Allow).unwrap();
        assert!(once.send[0]["response"]["response"].get("updatedPermissions").is_none());
    }

    #[test]
    fn deny_sends_a_deny_behaviour() {
        let mut c = codec();
        c.receive(json!({"type":"control_request","request_id":"r2","request":{
            "subtype":"can_use_tool","tool_name":"Write","input":{"file_path":"/a/b/c.rs"}}}));
        let step = c.decide("r2", Decision::Deny).unwrap();
        assert_eq!(step.send[0]["response"]["response"]["behavior"], "deny");
    }

    #[test]
    fn unsupported_control_requests_get_an_error_not_silence() {
        let step = codec().receive(
            json!({"type":"control_request","request_id":"h1","request":{"subtype":"hook_callback"}}),
        );
        assert_eq!(step.send[0]["response"]["subtype"], "error");
        assert_eq!(step.send[0]["response"]["request_id"], "h1");
    }

    #[test]
    fn interrupt_withdraws_pending_prompts() {
        let mut c = codec();
        c.receive(json!({"type":"control_request","request_id":"r3","request":{
            "subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"}}}));
        let step = c.interrupt();
        assert_eq!(step.send[0]["request"]["subtype"], "interrupt");
        assert_eq!(step.events, [AgentEvent::PermissionResolved { id: "r3".into() }]);
        assert!(c.decide("r3", Decision::Allow).is_err());
    }

    #[test]
    fn failed_results_map_to_failed_turns() {
        let mut c = codec();
        let e = c.receive(json!({"type":"result","subtype":"error_max_turns"}));
        assert_eq!(
            e.events,
            [AgentEvent::TurnEnded(TurnOutcome::Failed { message: "the agent hit its turn limit".into() })]
        );
        let init_err = c.receive(json!({"type":"control_response","response":{
            "subtype":"error","request_id":"dint-init","error":"bad"}}));
        assert_eq!(init_err.events, [AgentEvent::Error { message: "bad".into() }]);
    }

    #[test]
    fn titles_are_short_and_speakable() {
        assert_eq!(
            tool_title("Edit", &json!({"file_path":"/x/crates/agents/src/lib.rs"})),
            "Edit src/lib.rs"
        );
        assert_eq!(tool_title("Bash", &json!({"command":"pnpm test\n&& more"})), "pnpm test…");
        assert_eq!(tool_title("mcp__x__y", &json!({})), "mcp__x__y");
    }
}
