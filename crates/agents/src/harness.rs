//! Agent voice for the desktop app: when a coding agent finishes a turn, its own hook runs
//! `<app> --agent-hook <claude|codex|pi>`. That process turns the hook input into a short line
//! ([`hook_speech`]) and hands it to the running app, which speaks it and, when the agent now
//! waits for the next prompt ([`HookSpeech::listen`]), may listen for a spoken reply.
//!
//! Installing the hooks ([`install`], [`uninstall`], [`status`]) works on the files below
//! `home` only, so it is testable with a temporary directory:
//!
//! | Agent | File | Hook |
//! |---|---|---|
//! | Claude Code | `<home>/.claude/settings.json` | `Notification` + `Stop` command hooks |
//! | Codex | `<home>/.codex/config.toml` | top-level `notify = [exe, "--agent-hook", "codex"]` |
//! | pi (also Sevi Desktop's) | `<home>/.pi/agent/extensions/dint-voice.ts` | an extension that runs the app on `agent_settled` |
//!
//! `CODEX_HOME` and pi's agent-dir override are deliberately not read: the caller decides
//! which `home` to use. The first change to an existing file keeps a `.bak` copy of the user's
//! original (later changes never replace it), files are replaced atomically, nothing that is
//! not ours is overwritten, and running an install twice changes nothing.

use std::path::{Path, PathBuf};

use serde_json::Value;

#[cfg(test)]
use crate::files::with_suffix;
use crate::files::{read_optional, write_with_backup};
use crate::{hooks, voice};

/// A coding agent whose hooks the desktop app can install.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Harness {
    ClaudeCode,
    Codex,
    Pi,
}

impl Harness {
    pub const ALL: [Harness; 3] = [Harness::ClaudeCode, Harness::Codex, Harness::Pi];

    /// The argument after [`HOOK_FLAG`]: `claude`, `codex` or `pi`.
    pub fn arg(self) -> &'static str {
        match self {
            Harness::ClaudeCode => "claude",
            Harness::Codex => "codex",
            Harness::Pi => "pi",
        }
    }

    /// Name to show and speak: `Claude Code`, `Codex`, `pi`.
    pub fn label(self) -> &'static str {
        match self {
            Harness::ClaudeCode => "Claude Code",
            Harness::Codex => "Codex",
            Harness::Pi => "pi",
        }
    }

    /// Stable id for settings and the UI: `claude-code`, `codex`, `pi`.
    pub fn id(self) -> &'static str {
        match self {
            Harness::ClaudeCode => "claude-code",
            Harness::Codex => "codex",
            Harness::Pi => "pi",
        }
    }

    /// Parses [`Harness::arg`] or [`Harness::id`].
    pub fn from_arg(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|h| h.arg() == s || h.id() == s)
    }
}

/// What the app should do for one hook call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookSpeech {
    /// The line to speak.
    pub text: String,
    /// The agent now waits for the next prompt, so a spoken reply can be sent to it.
    /// `false` for notifications (permission prompts, idle reminders).
    pub listen: bool,
}

/// The line to speak for a hook call, or `None` to stay silent. `stdin` is what the agent wrote
/// to the hook's stdin (Claude Code, pi); `payload` is the last command-line argument (Codex
/// passes its JSON event there). Input that is not the expected JSON is ignored (never panics).
pub fn hook_speech(h: Harness, stdin: &str, payload: Option<&str>) -> Option<HookSpeech> {
    match h {
        Harness::ClaudeCode => {
            let input: Value = serde_json::from_str(stdin).ok()?;
            let text = hooks::claude_line(&input)?;
            Some(HookSpeech { text, listen: input["hook_event_name"] == "Stop" })
        }
        Harness::Codex => {
            let event: Value = serde_json::from_str(payload?).ok()?;
            let text = hooks::codex_line(&event)?;
            Some(HookSpeech { text, listen: event["type"] == "agent-turn-complete" })
        }
        Harness::Pi => {
            let event: Value = serde_json::from_str(stdin).ok()?;
            if event["event"] != "agent_settled" || event["aborted"].as_bool() == Some(true) {
                return None;
            }
            let last = event["last_assistant_message"].as_str();
            Some(HookSpeech { text: voice::turn_end_line(h.label(), last), listen: true })
        }
    }
}

/// Command-line flag that starts the desktop app as a hook.
pub const HOOK_FLAG: &str = "--agent-hook";

/// Marker in the pi extension that identifies it as ours.
pub const PI_MARKER: &str = "dint-voice-agent-hook";

/// Shell command line for a hook: the quoted `exe` + ` --agent-hook <arg>`. POSIX single quotes
/// on Unix (Claude Code runs hook commands through `sh`), double quotes on Windows (paths there
/// cannot contain `"`).
pub fn hook_command(exe: &Path, h: Harness) -> String {
    let exe = exe.to_string_lossy();
    let quoted =
        if cfg!(windows) { format!("\"{exe}\"") } else { format!("'{}'", exe.replace('\'', r"'\''")) };
    format!("{quoted} {HOOK_FLAG} {}", h.arg())
}

/// Whether a harness' hook is installed, for the Settings page.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct HookStatus {
    /// [`Harness::id`].
    pub harness: &'static str,
    pub installed: bool,
    /// The file the hook lives in.
    pub path: PathBuf,
    /// Why it is not (fully) ours, e.g. another `notify` command or an unreadable file.
    pub detail: Option<String>,
}

/// The file that holds the hook for `h` below `home`.
pub fn config_path(h: Harness, home: &Path) -> PathBuf {
    match h {
        Harness::ClaudeCode => home.join(".claude").join("settings.json"),
        Harness::Codex => home.join(".codex").join("config.toml"),
        Harness::Pi => home.join(".pi").join("agent").join("extensions").join("dint-voice.ts"),
    }
}

/// Reads whether our hook is installed for `h` (never fails: problems end up in `detail`).
pub fn status(h: Harness, home: &Path) -> HookStatus {
    let path = config_path(h, home);
    let (installed, detail) = match read_optional(&path) {
        Err(e) => (false, Some(e)),
        Ok(None) => (false, None),
        Ok(Some(text)) => match h {
            Harness::ClaudeCode => claude_status(&path, &text),
            Harness::Codex => match codex_notify(&path, &text) {
                Err(e) => (false, Some(e)),
                Ok((_, Notify::Absent)) => (false, None),
                Ok((_, Notify::Ours)) => (true, None),
                Ok((_, Notify::Other(cmd))) => {
                    (false, Some(format!("Codex already has a notify command: {cmd}")))
                }
            },
            Harness::Pi if text.contains(PI_MARKER) => (true, None),
            Harness::Pi => {
                (false, Some(format!("{} exists and was not written by Dint Voice", path.display())))
            }
        },
    };
    HookStatus { harness: h.id(), installed, path, detail }
}

/// Installs (or updates) the hook that runs `exe` for `h`. `Ok(true)` when a file changed.
pub fn install(h: Harness, home: &Path, exe: &Path) -> Result<bool, String> {
    let path = config_path(h, home);
    match h {
        Harness::ClaudeCode => hooks::install_claude(&path, &hook_command(exe, h), false),
        Harness::Codex => install_codex(&path, exe),
        Harness::Pi => {
            let source = pi_extension_source(exe);
            match read_optional(&path)? {
                Some(text) if text == source => Ok(false),
                Some(text) if !text.contains(PI_MARKER) => Err(format!(
                    "{} exists and was not written by Dint Voice. Rename or remove it first.",
                    path.display()
                )),
                _ => write_with_backup(&path, &source).map(|()| true),
            }
        }
    }
}

/// Removes our hook for `h`, leaving everything else. `Ok(false)` when there was none.
pub fn uninstall(h: Harness, home: &Path) -> Result<bool, String> {
    let path = config_path(h, home);
    match h {
        Harness::ClaudeCode => hooks::install_claude(&path, "", true),
        Harness::Codex => uninstall_codex(&path),
        Harness::Pi => match read_optional(&path)? {
            Some(text) if text.contains(PI_MARKER) => {
                std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                Ok(true)
            }
            _ => Ok(false),
        },
    }
}

// ---------------------------------------------------------------- Claude Code

fn claude_status(path: &Path, text: &str) -> (bool, Option<String>) {
    let settings: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => return (false, Some(format!("{}: {e}", path.display()))),
    };
    let ours = |event: &str| -> Vec<String> {
        settings["hooks"][event]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m["hooks"].as_array())
            .flatten()
            .filter_map(|h| h["command"].as_str())
            .filter(|c| hooks::is_our_command(c))
            .map(str::to_owned)
            .collect()
    };
    let (notification, stop) = (ours("Notification"), ours("Stop"));
    match (notification.is_empty(), stop.is_empty()) {
        (true, true) => (false, None),
        (false, true) => (false, Some("only the Notification hook is installed".into())),
        (true, false) => (false, Some("only the Stop hook is installed".into())),
        (false, false) if notification.iter().chain(&stop).any(|c| !c.contains(HOOK_FLAG)) => {
            (true, Some("installed by the dint-agents command line; install again to use the app".into()))
        }
        (false, false) => (true, None),
    }
}

// ---------------------------------------------------------------- Codex

/// The top-level `notify` of a Codex config.
enum Notify {
    Absent,
    Ours,
    /// Someone else's command, as written in the file.
    Other(String),
}

fn codex_notify(path: &Path, text: &str) -> Result<(toml_edit::DocumentMut, Notify), String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("{}: {e}", path.display()))?;
    let notify = match doc.get("notify") {
        None => Notify::Absent,
        Some(item) if is_our_notify(item) => Notify::Ours,
        Some(item) => Notify::Other(item.to_string().trim().to_owned()),
    };
    Ok((doc, notify))
}

/// File stems (lowercase) of programs whose `notify` is ours: the app (release and dev builds,
/// both bundle and binary names) and the old CLI.
const OUR_PROGRAMS: [&str; 5] =
    ["dint-voice", "dint voice", "dint-voice-dev", "dint voice dev", "dint-agents"];

/// Ours: an array whose program (first element) is one of [`OUR_PROGRAMS`] (file stem,
/// case-insensitive) and that has the element `--agent-hook` (the app) or is `dint-agents hook
/// ...` (the old CLI form). Another tool that happens to take `--agent-hook` is not ours.
fn is_our_notify(item: &toml_edit::Item) -> bool {
    let Some(array) = item.as_array() else { return false };
    let words: Vec<&str> = array.iter().filter_map(|v| v.as_str()).collect();
    let Some((program, args)) = words.split_first() else { return false };
    let Some(stem) = Path::new(program).file_stem().map(|s| s.to_string_lossy().to_lowercase()) else {
        return false;
    };
    if !OUR_PROGRAMS.contains(&stem.as_str()) {
        return false;
    }
    args.contains(&HOOK_FLAG) || (stem == "dint-agents" && args.first() == Some(&"hook"))
}

fn install_codex(path: &Path, exe: &Path) -> Result<bool, String> {
    let text = read_optional(path)?.unwrap_or_default();
    let (mut doc, notify) = codex_notify(path, &text)?;
    if let Notify::Other(cmd) = notify {
        return Err(format!("Codex already has a notify command: {cmd}. Remove it first or chain it."));
    }
    let mut array = toml_edit::Array::new();
    array.push(exe.to_string_lossy().as_ref());
    array.push(HOOK_FLAG);
    array.push(Harness::Codex.arg());
    match doc.get_mut("notify").and_then(toml_edit::Item::as_value_mut) {
        // replace in place: the key keeps its position, comments and trailing comment
        Some(value) => {
            let decor = value.decor().clone();
            *value = toml_edit::Value::Array(array);
            *value.decor_mut() = decor;
        }
        None => {
            doc.insert("notify", toml_edit::value(array));
        }
    }
    let out = doc.to_string();
    if out == text {
        return Ok(false);
    }
    write_with_backup(path, &out).map(|()| true)
}

fn uninstall_codex(path: &Path) -> Result<bool, String> {
    let Some(text) = read_optional(path)? else { return Ok(false) };
    let (mut doc, notify) = codex_notify(path, &text)?;
    if !matches!(notify, Notify::Ours) {
        return Ok(false);
    }
    // comments above `notify` (e.g. the file's header) stay: they move to what follows it
    let prefix = doc
        .key("notify")
        .and_then(|k| k.leaf_decor().prefix())
        .and_then(|p| p.as_str())
        .map(str::to_owned)
        .unwrap_or_default();
    let index = doc.as_table().iter().position(|(k, _)| k == "notify").unwrap_or(0);
    doc.remove("notify");
    if prefix.contains('#') {
        keep_comment(&mut doc, index, &prefix);
    }
    write_with_backup(path, &doc.to_string()).map(|()| true)
}

/// Prepends `comment` to the root key at `index` (the one after the removed key), else to the
/// first table, else to the end of the document.
fn keep_comment(doc: &mut toml_edit::DocumentMut, index: usize, comment: &str) {
    let prepend = |decor: &mut toml_edit::Decor| {
        let old = decor.prefix().and_then(|p| p.as_str()).unwrap_or_default().to_owned();
        decor.set_prefix(format!("{comment}{old}"));
    };
    let root = doc.as_table_mut();
    let next_value = root.iter().skip(index).find(|(_, v)| v.is_value()).map(|(k, _)| k.to_owned());
    if let Some(key) = next_value
        && let Some(mut k) = root.key_mut(&key)
    {
        prepend(k.leaf_decor_mut());
        return;
    }
    let first_table = root
        .iter()
        .filter_map(|(k, v)| v.as_table().map(|t| (k.to_owned(), t.position())))
        .min_by_key(|(_, pos)| pos.unwrap_or(isize::MAX))
        .map(|(k, _)| k);
    if let Some(key) = first_table
        && let Some(table) = root.get_mut(&key).and_then(toml_edit::Item::as_table_mut)
    {
        prepend(table.decor_mut());
        return;
    }
    let trailing = doc.trailing().as_str().unwrap_or_default().to_owned();
    doc.set_trailing(format!("{comment}{trailing}"));
}

// ---------------------------------------------------------------- pi

const PI_TEMPLATE: &str = r#"// Installed by Dint Voice (Settings → Agents). Remove it there, or delete this file.
// dint-voice-agent-hook: when a pi run has settled, Dint Voice says how it ended and can
// listen for your spoken reply. Subagents and print/json runs stay silent.
import { spawn } from "node:child_process";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

const DINT_VOICE_EXE = __DINT_VOICE_EXE__;

/** Text of the last assistant message: a string, or the "text" parts of a content array. */
function lastAssistantText(messages: readonly unknown[] | undefined): string | undefined {
  if (!Array.isArray(messages)) return undefined;
  for (let i = messages.length - 1; i >= 0; i--) {
    const message = messages[i] as { role?: unknown; content?: unknown } | null | undefined;
    if (!message || message.role !== "assistant") continue;
    const content = message.content;
    if (typeof content === "string") return content;
    if (!Array.isArray(content)) return undefined;
    return content
      .map((part: unknown) => {
        const p = part as { type?: unknown; text?: unknown } | null | undefined;
        return p && p.type === "text" && typeof p.text === "string" ? p.text : "";
      })
      .filter((text: string) => text.length > 0)
      .join("\n");
  }
  return undefined;
}

function isSubagent(): boolean {
  const depth = Number(process.env.PI_SUBAGENT_DEPTH);
  return Number.isFinite(depth) && depth > 0;
}

export default function (pi: ExtensionAPI) {
  if (isSubagent()) return;
  let lastMessage: string | undefined;

  pi.on("agent_end", (event) => {
    lastMessage = lastAssistantText(event.messages) ?? lastMessage;
  });

  pi.on("agent_settled", (event, ctx) => {
    const message = lastMessage;
    lastMessage = undefined;
    if (event.aborted || ctx.mode === "print" || ctx.mode === "json") return;
    try {
      const child = spawn(DINT_VOICE_EXE, ["--agent-hook", "pi"], {
        stdio: ["pipe", "ignore", "ignore"],
        detached: true,
        windowsHide: true,
      });
      child.on("error", () => {});
      child.stdin?.on("error", () => {});
      child.stdin?.end(
        JSON.stringify({ event: "agent_settled", aborted: event.aborted, last_assistant_message: message ?? null }),
      );
      child.unref();
    } catch {
      // never disturb pi: no app, no voice
    }
  });
}
"#;

/// The pi extension that runs `exe --agent-hook pi` when a run has settled (TypeScript, loaded
/// by pi from `~/.pi/agent/extensions`). The path is embedded as a JSON string literal, so no
/// character in it can end the string; a non-UTF-8 path is converted lossily.
pub fn pi_extension_source(exe: &Path) -> String {
    let literal = Value::from(exe.to_string_lossy().as_ref()).to_string();
    PI_TEMPLATE.replace("__DINT_VOICE_EXE__", &literal)
}

#[cfg(test)]
mod tests;
