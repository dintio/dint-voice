//! Voice in both directions, without a model:
//!
//! * [`speakable`]: which agent events are worth saying out loud, and how (one or two short
//!   sentences). Raw agent output is never read out: only approvals, questions, the end of a turn
//!   and errors.
//! * [`parse_command`]: a short spoken utterance → a bridge command ("approve", "stop",
//!   "switch to Codex"); anything else is a prompt for the agent.
//! * [`Speaker`]: text-to-speech on the computer (`say` on macOS, `spd-say` on Linux), for the
//!   hooks and the CLI. The phone speaks the same lines with its own TTS.

use std::ffi::OsString;

use crate::model::{AgentEvent, AgentKind, Decision, TurnOutcome};

/// Longest spoken summary of an answer, in words.
pub const MAX_SPOKEN_WORDS: usize = 30;

/// The line to speak for an event, or `None` for events that stay silent.
/// `last_message` is the agent's last complete message in this turn (for [`AgentEvent::TurnEnded`]).
pub fn speakable(agent: AgentKind, event: &AgentEvent, last_message: Option<&str>) -> Option<String> {
    let name = agent.label();
    match event {
        AgentEvent::Permission(req) => {
            let what = spoken_title(&req.title);
            Some(match req.tool.as_str() {
                "Bash" | "bash" | "commandExecution" | "execute" => {
                    format!("{name} wants to run {what}. Approve?")
                }
                _ if what.is_empty() => format!("{name} asks for permission. Approve?"),
                _ => format!("{name} wants to {}. Approve?", lower_first(&what)),
            })
        }
        AgentEvent::TurnEnded(TurnOutcome::Completed) => {
            match last_message.map(summary).filter(|s| !s.is_empty()) {
                Some(s) if ends_with_question(last_message.unwrap_or_default()) => {
                    Some(format!("{name} asks: {s}"))
                }
                Some(s) => Some(format!("{name} is done. {s}")),
                None => Some(format!("{name} is done.")),
            }
        }
        AgentEvent::TurnEnded(TurnOutcome::Failed { message }) => {
            Some(format!("{name} stopped with an error: {}", summary(message)))
        }
        AgentEvent::Error { message } | AgentEvent::Exited { message } => {
            Some(format!("{name}: {}", summary(message)))
        }
        _ => None,
    }
}

/// The first sentence (or two short ones) of `text`, without Markdown, at most
/// [`MAX_SPOKEN_WORDS`] words.
pub fn summary(text: &str) -> String {
    let stripped = strip_markdown(text);
    // only the first paragraph: what follows ("Details:", lists) is for reading, not hearing
    let plain = stripped.split("\n\n").next().unwrap_or_default();
    let mut out = String::new();
    let mut words = 0;
    for sentence in sentences(plain) {
        let n = sentence.split_whitespace().count();
        if !out.is_empty() && (words + n > MAX_SPOKEN_WORDS || words >= 12) {
            break;
        }
        if out.is_empty() && n > MAX_SPOKEN_WORDS {
            let cut: Vec<&str> = sentence.split_whitespace().take(MAX_SPOKEN_WORDS).collect();
            return format!("{}…", cut.join(" "));
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(sentence);
        words += n;
    }
    out
}

fn ends_with_question(text: &str) -> bool {
    strip_markdown(text).trim_end().ends_with('?')
}

fn sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let bytes = text.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        let end = matches!(b, b'.' | b'!' | b'?' | b'\n')
            && bytes.get(i + 1).is_none_or(|n| n.is_ascii_whitespace());
        if end {
            let s = text[start..=i].trim();
            if s.chars().any(char::is_alphanumeric) {
                out.push(s);
            }
            start = i + 1;
        }
    }
    let rest = text[start..].trim();
    if rest.chars().any(char::is_alphanumeric) {
        out.push(rest);
    }
    out
}

/// Drops code blocks, inline code markers, headings, list bullets, emphasis and link targets.
pub fn strip_markdown(text: &str) -> String {
    let mut out = String::new();
    let mut in_fence = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || t.starts_with('|') {
            continue;
        }
        if t.is_empty() {
            // keep paragraph breaks (one blank line), so callers can take the first paragraph
            if !out.is_empty() && !out.ends_with("\n\n") {
                out.push('\n');
            }
            continue;
        }
        let t = t.trim_start_matches('#').trim_start_matches(['-', '*', '>']).trim();
        let t = t.strip_prefix(|c: char| c.is_ascii_digit()).map_or(t, |r| r.trim_start_matches(['.', ')']));
        if t.is_empty() {
            continue;
        }
        let mut line = String::new();
        let mut chars = t.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '`' | '*' | '_' => {}
                ']' if chars.peek() == Some(&'(') => {
                    for c in chars.by_ref() {
                        if c == ')' {
                            break;
                        }
                    }
                }
                '[' => {}
                c => line.push(c),
            }
        }
        out.push_str(line.trim());
        out.push('\n');
    }
    out.trim().to_owned()
}

/// Makes a tool title easier to hear: `src/main.rs` → `src slash main.rs` is worse than the file
/// name alone, so only the last path component is kept; long commands are cut to 8 words.
fn spoken_title(title: &str) -> String {
    let words: Vec<String> = title
        .split_whitespace()
        .map(|w| if w.contains('/') { w.rsplit('/').next().unwrap_or(w).to_owned() } else { w.to_owned() })
        .collect();
    if words.len() > 8 { format!("{}…", words[..8].join(" ")) } else { words.join(" ") }
}

fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_lowercase().chain(c).collect(),
        None => String::new(),
    }
}

/// What a spoken utterance means to the bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceCommand {
    /// Answer the oldest pending permission request.
    Decide(Decision),
    /// Stop the running turn.
    Stop,
    /// Make another agent the current one.
    Switch(AgentKind),
    /// Say the last spoken line again.
    Repeat,
    /// Say what the current agent is doing.
    Status,
    /// Send the text to the current agent.
    Prompt(String),
}

/// Parses an utterance. Only short, whole-utterance matches are commands ("no" is a denial, but
/// "no, use the other file" is a prompt), so a prompt is never swallowed by accident.
/// English and Dutch.
pub fn parse_command(utterance: &str) -> VoiceCommand {
    let norm: String = utterance
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() || c == ' ' { c } else { ' ' })
        .collect();
    let words: Vec<&str> = norm
        .split_whitespace()
        .filter(|w| !matches!(*w, "please" | "graag" | "alsjeblieft" | "ok" | "okay"))
        .collect();
    let phrase = words.join(" ");
    let is = |list: &[&str]| list.contains(&phrase.as_str());

    if is(&[
        "approve",
        "yes",
        "allow",
        "allow it",
        "approve it",
        "go ahead",
        "do it",
        "yes go ahead",
        "ja",
        "goedkeuren",
        "toestaan",
        "doe maar",
        "ja doe maar",
    ]) {
        return VoiceCommand::Decide(Decision::Allow);
    }
    if is(&["always allow", "allow always", "always", "approve always", "altijd", "altijd toestaan"]) {
        return VoiceCommand::Decide(Decision::AllowAlways);
    }
    if is(&["deny", "no", "reject", "deny it", "don t", "do not", "nee", "weigeren", "niet doen"]) {
        return VoiceCommand::Decide(Decision::Deny);
    }
    if is(&["stop", "cancel", "abort", "stop it", "interrupt", "stoppen", "annuleren", "hou op"]) {
        return VoiceCommand::Stop;
    }
    if is(&[
        "repeat",
        "read that again",
        "say that again",
        "again",
        "what did you say",
        "herhaal",
        "nog een keer",
    ]) {
        return VoiceCommand::Repeat;
    }
    if is(&[
        "status",
        "what is it doing",
        "what are you doing",
        "what s happening",
        "wat doe je",
        "wat gebeurt er",
    ]) {
        return VoiceCommand::Status;
    }
    if let Some(rest) = phrase
        .strip_prefix("switch to ")
        .or_else(|| phrase.strip_prefix("talk to "))
        .or_else(|| phrase.strip_prefix("wissel naar "))
        .or_else(|| phrase.strip_prefix("ga naar "))
        && let Some(kind) = agent_by_name(rest)
    {
        return VoiceCommand::Switch(kind);
    }
    VoiceCommand::Prompt(utterance.trim().to_owned())
}

/// An agent by its spoken name.
pub fn agent_by_name(name: &str) -> Option<AgentKind> {
    match name.trim() {
        "claude" | "claude code" | "cloud" | "cloud code" => Some(AgentKind::ClaudeCode),
        "codex" | "code x" | "codecs" => Some(AgentKind::Codex),
        "gemini" | "antigravity" | "anti gravity" => Some(AgentKind::Gemini),
        "sevi" | "sevi desktop" | "sevvy" | "savvy" | "desktop" => Some(AgentKind::SeviDesktop),
        _ => None,
    }
}

/// Text-to-speech on this computer.
pub trait Speaker: Send + Sync {
    /// Speaks `text` (blocking until it is said or failed).
    fn speak(&self, text: &str) -> Result<(), String>;
}

/// The system voice: `say` (macOS) or `spd-say --wait` (Linux, speech-dispatcher), started through
/// `dint-exec` (checked binary, clean environment, no shell).
pub struct SystemSpeaker {
    tool: dint_exec::ApprovedTool,
    voice: Option<String>,
}

impl SystemSpeaker {
    /// Finds the system speech command; `None` when there is none.
    pub fn find(voice: Option<String>) -> Option<Self> {
        let name = if cfg!(target_os = "macos") { "say" } else { "spd-say" };
        let tool = dint_exec::approve_from_path("tts", name, None).ok()?;
        Some(Self { tool, voice })
    }
}

impl Speaker for SystemSpeaker {
    fn speak(&self, text: &str) -> Result<(), String> {
        let registry = dint_exec::ToolRegistry::new();
        registry.register(self.tool.clone()).map_err(|e| e.to_string())?;
        let mut args: Vec<OsString> = Vec::new();
        let mac = self.tool.path.file_name().is_some_and(|n| n == "say");
        if let Some(v) = &self.voice {
            args.extend([if mac { "-v" } else { "-y" }.into(), v.into()]);
        }
        if !mac {
            args.push("--wait".into());
        }
        // `--` so a line that starts with `-` is not read as an option
        args.push("--".into());
        args.push(text.into());
        let opts = dint_exec::SpawnOptions::default().timeout(std::time::Duration::from_secs(60));
        let child = registry.spawn(&self.tool.id, &args, opts).map_err(|e| e.to_string())?;
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        if out.status.success() { Ok(()) } else { Err(format!("speech exited with {}", out.status)) }
    }
}

/// Records lines instead of speaking (tests, `--quiet`).
#[derive(Default)]
pub struct MemorySpeaker(pub std::sync::Mutex<Vec<String>>);

impl Speaker for MemorySpeaker {
    fn speak(&self, text: &str) -> Result<(), String> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).push(text.to_owned());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PermissionRequest;

    fn perm(tool: &str, title: &str) -> AgentEvent {
        AgentEvent::Permission(PermissionRequest {
            id: "1".into(),
            tool: tool.into(),
            title: title.into(),
            detail: None,
        })
    }

    #[test]
    fn approvals_are_questions() {
        assert_eq!(
            speakable(AgentKind::Codex, &perm("commandExecution", "pnpm test"), None).unwrap(),
            "Codex wants to run pnpm test. Approve?"
        );
        assert_eq!(
            speakable(AgentKind::ClaudeCode, &perm("Edit", "Edit crates/agents/src/lib.rs"), None).unwrap(),
            "Claude Code wants to edit lib.rs. Approve?"
        );
    }

    #[test]
    fn only_the_important_events_speak() {
        assert!(speakable(AgentKind::Codex, &AgentEvent::MessageDelta { text: "x".into() }, None).is_none());
        assert!(speakable(AgentKind::Codex, &AgentEvent::Message { text: "x".into() }, None).is_none());
        assert!(
            speakable(AgentKind::Codex, &AgentEvent::TurnEnded(TurnOutcome::Cancelled), None).is_none(),
            "the person stopped it; no need to say so"
        );
        assert_eq!(
            speakable(
                AgentKind::Gemini,
                &AgentEvent::Error { message: "Authentication required.".into() },
                None
            )
            .unwrap(),
            "Gemini: Authentication required."
        );
    }

    #[test]
    fn turn_end_speaks_a_short_summary() {
        let msg = "I fixed the **login** bug in `auth.rs`. The tests pass now.\n\n```diff\n- a\n+ b\n```\n\nDetails:\n- one\n- two";
        assert_eq!(
            speakable(AgentKind::ClaudeCode, &AgentEvent::TurnEnded(TurnOutcome::Completed), Some(msg))
                .unwrap(),
            "Claude Code is done. I fixed the login bug in auth.rs. The tests pass now."
        );
        assert_eq!(
            speakable(
                AgentKind::Codex,
                &AgentEvent::TurnEnded(TurnOutcome::Completed),
                Some("Should I also update the README?")
            )
            .unwrap(),
            "Codex asks: Should I also update the README?"
        );
        let long = "word ".repeat(80);
        let s = summary(&long);
        assert_eq!(s.split_whitespace().count(), MAX_SPOKEN_WORDS);
        assert!(s.ends_with('…'));
    }

    #[test]
    fn markdown_links_keep_their_text() {
        assert_eq!(strip_markdown("See [the PR](https://x/1) now"), "See the PR now");
        assert_eq!(strip_markdown("1. First\n2) Second"), "First\nSecond");
        assert_eq!(strip_markdown("A\n\n\n```\ncode\n```\n\nB"), "A\n\nB");
    }

    #[test]
    fn commands_are_whole_utterances() {
        assert_eq!(parse_command("Yes, please."), VoiceCommand::Decide(Decision::Allow));
        assert_eq!(parse_command("Always allow"), VoiceCommand::Decide(Decision::AllowAlways));
        assert_eq!(parse_command("nee"), VoiceCommand::Decide(Decision::Deny));
        assert_eq!(parse_command("Stop!"), VoiceCommand::Stop);
        assert_eq!(parse_command("Switch to Codex."), VoiceCommand::Switch(AgentKind::Codex));
        assert_eq!(parse_command("ga naar sevi desktop"), VoiceCommand::Switch(AgentKind::SeviDesktop));
        assert_eq!(parse_command("read that again"), VoiceCommand::Repeat);
        assert_eq!(parse_command("What is it doing?"), VoiceCommand::Status);
        assert_eq!(
            parse_command("No, use the other file"),
            VoiceCommand::Prompt("No, use the other file".into())
        );
        assert_eq!(parse_command("switch to vim mode"), VoiceCommand::Prompt("switch to vim mode".into()));
        assert_eq!(parse_command("stop the dev server"), VoiceCommand::Prompt("stop the dev server".into()));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn system_speaker_exists_on_macos() {
        assert!(SystemSpeaker::find(None).is_some());
    }
}
