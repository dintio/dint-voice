//! Step 1 of the plan, no phone needed: the agents' own notification hooks call
//! `dint-agents hook <agent>`, which speaks a short line on this computer.
//!
//! * Claude Code: `Notification` and `Stop` hooks in `~/.claude/settings.json` (hook input is
//!   JSON on stdin: `hook_event_name`, `message`, `transcript_path`, ...).
//! * Codex: `notify = ["dint-agents", "hook", "codex"]` in `~/.codex/config.toml` (the event is
//!   JSON in the last argument: `type: "agent-turn-complete"`, `last-assistant-message`, ...).
//!
//! [`install_claude`] merges our hooks into the settings without touching anything else and
//! is idempotent.

use std::path::Path;

use serde_json::{Value, json};

use crate::model::{AgentKind, TurnOutcome};
use crate::voice;

/// Marker that identifies our hook commands in settings files.
pub const MARKER: &str = "dint-agents hook";

/// Marker of the desktop app's hook command (`<app> --agent-hook <agent>`, see
/// [`crate::harness`]).
pub const APP_MARKER: &str = "--agent-hook";

/// Whether a hook command line is ours: the CLI's `dint-agents hook …` or the desktop app's
/// `… --agent-hook …` (as a whole word, so `--agent-hooks` is not).
pub fn is_our_command(command: &str) -> bool {
    command.contains(MARKER) || command.split_whitespace().any(|w| w == APP_MARKER)
}

fn is_our_hook(hook: &Value) -> bool {
    hook["command"].as_str().is_some_and(is_our_command)
}

/// The line to speak for a Claude Code hook input (`None` = stay silent).
pub fn claude_line(input: &Value) -> Option<String> {
    match input["hook_event_name"].as_str()? {
        "Notification" => {
            let msg = input["message"].as_str().unwrap_or("Claude Code needs your attention");
            // "Claude needs your permission to use Bash" → keep it, it is short and clear
            Some(voice::summary(msg))
        }
        "Stop" | "SubagentStop" if input["stop_hook_active"].as_bool() == Some(true) => None,
        "Stop" => {
            let last = input["last_assistant_message"].as_str().map(str::to_owned).or_else(|| {
                input["transcript_path"].as_str().and_then(|p| last_assistant_text(Path::new(p)))
            });
            voice::speakable(
                AgentKind::ClaudeCode,
                &crate::model::AgentEvent::TurnEnded(TurnOutcome::Completed),
                last.as_deref(),
            )
        }
        _ => None,
    }
}

/// The line to speak for a Codex `notify` event.
pub fn codex_line(event: &Value) -> Option<String> {
    match event["type"].as_str()? {
        "agent-turn-complete" => voice::speakable(
            AgentKind::Codex,
            &crate::model::AgentEvent::TurnEnded(TurnOutcome::Completed),
            event["last-assistant-message"].as_str(),
        ),
        "approval-requested" => Some("Codex needs your approval.".into()),
        _ => None,
    }
}

/// Last assistant text in a Claude Code transcript (JSONL), reading only the file's tail.
pub fn last_assistant_text(path: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(256 * 1024);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    text.lines().rev().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find_map(|v| {
        if v["type"] != "assistant" {
            return None;
        }
        let t: String = v["message"]["content"]
            .as_array()?
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        (!t.trim().is_empty()).then_some(t)
    })
}

/// Adds our `Notification` and `Stop` hooks to Claude Code settings JSON. Returns `false` when
/// they were already there. `command` is the full command to run (e.g. `/path/dint-agents hook claude`).
///
/// A hook of ours with another command (the CLI's `dint-agents hook` when the desktop app
/// installs, or an older app path) is updated in place instead of adding a second one, so the
/// agent never speaks twice; further duplicates of ours are dropped.
pub fn merge_claude_hooks(settings: &mut Value, command: &str) -> Result<bool, String> {
    if !settings.is_object() {
        return Err("settings.json is not a JSON object".into());
    }
    let hooks = settings.as_object_mut().unwrap().entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks.as_object_mut().ok_or("`hooks` is not an object")?;
    let mut changed = false;
    for event in ["Notification", "Stop"] {
        let list = hooks.entry(event).or_insert_with(|| json!([]));
        let list = list.as_array_mut().ok_or_else(|| format!("`hooks.{event}` is not a list"))?;
        let mut present = false;
        list.retain_mut(|matcher| {
            let Some(hs) = matcher.get_mut("hooks").and_then(Value::as_array_mut) else { return true };
            let before = hs.len();
            hs.retain_mut(|h| {
                if !is_our_hook(h) {
                    return true;
                }
                if present {
                    return false; // a duplicate of ours
                }
                present = true;
                if h["command"] != command {
                    h["command"] = command.into();
                    changed = true;
                }
                true
            });
            if hs.len() == before {
                return true;
            }
            changed = true;
            // a matcher that only held a dropped duplicate is dropped too
            !hs.is_empty()
        });
        if !present {
            list.push(json!({ "hooks": [{ "type": "command", "command": command, "timeout": 30 }] }));
            changed = true;
        }
    }
    Ok(changed)
}

/// Removes our hooks again. Returns `false` when there were none.
pub fn remove_claude_hooks(settings: &mut Value) -> bool {
    let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) else { return false };
    let mut changed = false;
    for list in hooks.values_mut().filter_map(Value::as_array_mut) {
        let before = list.len();
        list.retain(|m| !m["hooks"].as_array().is_some_and(|hs| hs.iter().any(is_our_hook)));
        changed |= list.len() != before;
    }
    hooks.retain(|_, v| v.as_array().is_none_or(|l| !l.is_empty()));
    changed
}

/// Installs (or removes) the hooks in a Claude Code settings file. The first change keeps the
/// user's original as `settings.json.bak` (never replaced later); the file is replaced atomically.
pub fn install_claude(settings_path: &Path, command: &str, remove: bool) -> Result<bool, String> {
    let text = crate::files::read_optional(settings_path)?.unwrap_or_else(|| "{}".into());
    let mut v: Value =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", settings_path.display()))?;
    let changed = if remove { remove_claude_hooks(&mut v) } else { merge_claude_hooks(&mut v, command)? };
    if changed {
        let out = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())? + "\n";
        crate::files::write_with_backup(settings_path, &out)?;
    }
    Ok(changed)
}

/// The `notify` line for `~/.codex/config.toml` (printed for the person to add; TOML is not
/// rewritten automatically because Codex allows only one `notify` command).
pub fn codex_notify_line(program: &str) -> String {
    format!("notify = [{}, \"hook\", \"codex\"]", serde_json::Value::from(program))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_lines() {
        assert_eq!(
            claude_line(&json!({"hook_event_name":"Notification","message":"Claude needs your permission to use Bash"}))
                .unwrap(),
            "Claude needs your permission to use Bash"
        );
        assert_eq!(
            claude_line(&json!({"hook_event_name":"Stop","last_assistant_message":"Fixed it. Tests pass."}))
                .unwrap(),
            "Claude Code is done. Fixed it. Tests pass."
        );
        assert!(claude_line(&json!({"hook_event_name":"Stop","stop_hook_active":true})).is_none());
        assert!(claude_line(&json!({"hook_event_name":"PreToolUse"})).is_none());
    }

    #[test]
    fn reads_the_transcript_tail() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.jsonl");
        std::fs::write(
            &p,
            [
                json!({"type":"assistant","message":{"content":[{"type":"text","text":"old"}]}}).to_string(),
                json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash"}]}})
                    .to_string(),
                json!({"type":"assistant","message":{"content":[{"type":"text","text":"Merged the PR."}]}})
                    .to_string(),
                json!({"type":"user","message":{"content":"thanks"}}).to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        assert_eq!(last_assistant_text(&p).as_deref(), Some("Merged the PR."));
        let line = claude_line(&json!({"hook_event_name":"Stop","transcript_path":p})).unwrap();
        assert_eq!(line, "Claude Code is done. Merged the PR.");
    }

    #[test]
    fn codex_lines() {
        let e = json!({"type":"agent-turn-complete","last-assistant-message":"Should I push?"});
        assert_eq!(codex_line(&e).unwrap(), "Codex asks: Should I push?");
        assert!(codex_line(&json!({"type":"other"})).is_none());
        assert_eq!(
            codex_notify_line("/usr/local/bin/dint-agents"),
            r#"notify = ["/usr/local/bin/dint-agents", "hook", "codex"]"#
        );
    }

    #[test]
    fn hooks_merge_idempotently_and_keep_other_settings() {
        let mut s =
            json!({"model":"opus","hooks":{"Stop":[{"hooks":[{"type":"command","command":"other"}]}]}});
        assert!(merge_claude_hooks(&mut s, "/x/dint-agents hook claude").unwrap());
        assert!(!merge_claude_hooks(&mut s, "/x/dint-agents hook claude").unwrap());
        assert_eq!(s["model"], "opus");
        assert_eq!(s["hooks"]["Stop"].as_array().unwrap().len(), 2);
        assert_eq!(s["hooks"]["Notification"][0]["hooks"][0]["command"], "/x/dint-agents hook claude");
        assert!(remove_claude_hooks(&mut s));
        assert_eq!(s["hooks"], json!({"Stop":[{"hooks":[{"type":"command","command":"other"}]}]}));
        assert!(!remove_claude_hooks(&mut s));
        assert!(merge_claude_hooks(&mut json!([]), "x").is_err());
    }

    #[test]
    fn agent_hook_commands_are_ours_and_replace_the_old_cli_hook() {
        assert!(is_our_command("/x/dint-agents hook claude"));
        assert!(is_our_command(
            "'/Applications/Dint Voice.app/Contents/MacOS/dint-voice' --agent-hook claude"
        ));
        assert!(!is_our_command("say done"));
        assert!(!is_our_command("my-tool --agent-hooks"));

        let app = "'/A/dint-voice' --agent-hook claude";
        let mut s = json!({"hooks":{
            "Stop":[{"hooks":[{"type":"command","command":"other"}]},
                    {"hooks":[{"type":"command","command":"/x/dint-agents hook claude","timeout":30}]}],
            "Notification":[{"hooks":[{"type":"command","command":"/x/dint-agents hook claude","timeout":30}]}]}});
        assert!(merge_claude_hooks(&mut s, app).unwrap(), "old command replaced");
        assert_eq!(s["hooks"]["Stop"].as_array().unwrap().len(), 2, "no duplicate");
        assert_eq!(s["hooks"]["Stop"][1]["hooks"][0]["command"], app);
        assert_eq!(s["hooks"]["Stop"][1]["hooks"][0]["timeout"], 30);
        assert_eq!(s["hooks"]["Notification"][0]["hooks"][0]["command"], app);
        assert!(!merge_claude_hooks(&mut s, app).unwrap());
        assert!(remove_claude_hooks(&mut s));
        assert_eq!(s["hooks"], json!({"Stop":[{"hooks":[{"type":"command","command":"other"}]}]}));
    }

    #[test]
    fn install_writes_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        std::fs::write(&p, r#"{"env":{"A":"1"}}"#).unwrap();
        assert!(install_claude(&p, "dint-agents hook claude", false).unwrap());
        assert!(dir.path().join("settings.json.bak").exists());
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["env"]["A"], "1");
        assert!(!install_claude(&p, "dint-agents hook claude", false).unwrap());
        assert!(install_claude(&p, "", true).unwrap());
    }
}
