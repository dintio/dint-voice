//! Voice in both directions, without a model:
//!
//! * [`speakable`]: which agent events are worth saying out loud, and how (one or two short
//!   sentences). Raw agent output is never read out: only approvals, questions, the end of a turn
//!   and errors.
//! * [`parse_command`]: a short spoken utterance → a bridge command ("approve", "stop",
//!   "switch to Codex"); anything else is a prompt for the agent.
//! * [`Speaker`]: text-to-speech on the computer (`say` on macOS, `spd-say` on Linux,
//!   `System.Speech` on Windows), for the hooks, the CLI and the desktop app's agent voice. The phone speaks the same lines with its own TTS.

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
        AgentEvent::TurnEnded(TurnOutcome::Completed) => Some(turn_end_line(name, last_message)),
        AgentEvent::TurnEnded(TurnOutcome::Failed { message }) => {
            Some(format!("{name} stopped with an error: {}", summary(message)))
        }
        AgentEvent::Error { message } | AgentEvent::Exited { message } => {
            Some(format!("{name}: {}", summary(message)))
        }
        _ => None,
    }
}

/// The line for the end of a turn: `"<name> asks: …"` when the agent's last message ends with a
/// question, `"<name> is done. <summary>"` otherwise, `"<name> is done."` without a message.
pub fn turn_end_line(name: &str, last_message: Option<&str>) -> String {
    match last_message.map(summary).filter(|s| !s.is_empty()) {
        Some(s) if ends_with_question(last_message.unwrap_or_default()) => format!("{name} asks: {s}"),
        Some(s) => format!("{name} is done. {s}"),
        None => format!("{name} is done."),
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

/// The system voice, started through `dint-exec` (checked binary, clean environment, no shell):
/// `say` (macOS), `spd-say --wait` (Linux, speech-dispatcher) or Windows' own speech synthesizer
/// (`System.Speech` through `powershell.exe`).
pub struct SystemSpeaker {
    tool: dint_exec::ApprovedTool,
    engine: Engine,
    voice: Option<String>,
    rate: Option<f64>,
}

/// Environment variable that carries the text to the Windows speech script (never part of the script).
const TTS_TEXT_ENV: &str = "DINT_TTS_TEXT";
/// Environment variable that carries the voice name to the Windows speech script.
const TTS_VOICE_ENV: &str = "DINT_TTS_VOICE";

/// Which speech command a [`SystemSpeaker`] runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Engine {
    /// macOS `say`.
    Say,
    /// speech-dispatcher's `spd-say`.
    SpdSay,
    /// `powershell.exe` with `System.Speech` (Windows).
    Sapi,
}

impl SystemSpeaker {
    /// Finds the system speech command; `None` when there is none.
    pub fn find(voice: Option<String>) -> Option<Self> {
        let (name, engine) = if cfg!(target_os = "macos") {
            ("say", Engine::Say)
        } else if cfg!(windows) {
            ("powershell.exe", Engine::Sapi)
        } else {
            ("spd-say", Engine::SpdSay)
        };
        let tool = dint_exec::approve_from_path("tts", name, None)
            .ok()?
            // the text and voice reach the Windows script only through these variables
            .with_env_settable(&[TTS_TEXT_ENV, TTS_VOICE_ENV]);
        Some(Self { tool, engine, voice, rate: None })
    }

    /// Speaking rate: 1.0 is normal, 1.5 half again as fast. macOS `say` gets
    /// `round(180 × rate)` words per minute (90..=360), `spd-say` `round((rate − 1) × 100)`
    /// (−100..=100), Windows `round((rate − 1) × 10)` (−10..=10).
    pub fn with_rate(mut self, rate: f64) -> Self {
        self.rate = Some(rate);
        self
    }
}

/// A rate that is not a finite number counts as normal speed.
fn finite_rate(rate: f64) -> f64 {
    if rate.is_finite() { rate } else { 1.0 }
}

/// `say -r`: words per minute.
fn say_rate(rate: f64) -> i64 {
    ((180.0 * finite_rate(rate)).round() as i64).clamp(90, 360)
}

/// `spd-say -r`: −100..=100, 0 = normal.
fn spd_rate(rate: f64) -> i64 {
    (((finite_rate(rate) - 1.0) * 100.0).round() as i64).clamp(-100, 100)
}

/// `SpeechSynthesizer.Rate`: −10..=10, 0 = normal.
fn sapi_rate(rate: f64) -> i64 {
    (((finite_rate(rate) - 1.0) * 10.0).round() as i64).clamp(-10, 10)
}

/// Arguments and extra environment for one spoken line. The text is always the last argument
/// after `--` (`say`, `spd-say`), or only in an environment variable (Windows): it is never
/// read as an option or as script code. The voice name is treated the same way.
fn speech_invocation(
    engine: Engine,
    voice: Option<&str>,
    rate: Option<f64>,
    text: &str,
) -> (Vec<String>, Vec<(String, String)>) {
    let mut args: Vec<String> = Vec::new();
    let mut env = Vec::new();
    match engine {
        Engine::Say | Engine::SpdSay => {
            if let Some(v) = voice {
                args.extend([if engine == Engine::Say { "-v" } else { "-y" }.into(), v.into()]);
            }
            if let Some(r) = rate {
                let r = if engine == Engine::Say { say_rate(r) } else { spd_rate(r) };
                args.extend(["-r".into(), r.to_string()]);
            }
            if engine == Engine::SpdSay {
                args.push("--wait".into());
            }
            // `--` so a line that starts with `-` is not read as an option
            args.push("--".into());
            args.push(text.into());
        }
        Engine::Sapi => {
            let mut script = format!(
                "Add-Type -AssemblyName System.Speech; \
                 $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
                 $s.Rate = {}; ",
                rate.map_or(0, sapi_rate)
            );
            if let Some(v) = voice {
                // an unknown voice keeps the default one instead of failing the line
                script.push_str(&format!("try {{ $s.SelectVoice($env:{TTS_VOICE_ENV}) }} catch {{}}; "));
                env.push((TTS_VOICE_ENV.to_owned(), v.to_owned()));
            }
            script.push_str(&format!("$s.Speak($env:{TTS_TEXT_ENV})"));
            env.insert(0, (TTS_TEXT_ENV.to_owned(), text.to_owned()));
            args.extend(["-NoProfile".into(), "-NonInteractive".into(), "-Command".into(), script]);
        }
    }
    (args, env)
}

impl Speaker for SystemSpeaker {
    fn speak(&self, text: &str) -> Result<(), String> {
        if text.trim().is_empty() {
            return Ok(());
        }
        let registry = dint_exec::ToolRegistry::new();
        registry.register(self.tool.clone()).map_err(|e| e.to_string())?;
        let (args, env) = speech_invocation(self.engine, self.voice.as_deref(), self.rate, text);
        let args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
        let mut opts = dint_exec::SpawnOptions::default().timeout(std::time::Duration::from_secs(60));
        for (k, v) in env {
            opts = opts.env(k, v);
        }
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

    #[test]
    fn turn_end_lines() {
        assert_eq!(turn_end_line("pi", Some("Done. **All** green.")), "pi is done. Done. All green.");
        assert_eq!(turn_end_line("pi", Some("Ship it?")), "pi asks: Ship it?");
        assert_eq!(turn_end_line("pi", Some("  \n```\ncode\n```")), "pi is done.");
        assert_eq!(turn_end_line("Codex", None), "Codex is done.");
    }

    #[test]
    fn speech_rates() {
        assert_eq!(say_rate(1.0), 180);
        assert_eq!(say_rate(1.5), 270);
        assert_eq!(say_rate(0.1), 90);
        assert_eq!(say_rate(9.0), 360);
        assert_eq!(spd_rate(1.0), 0);
        assert_eq!(spd_rate(1.25), 25);
        assert_eq!(spd_rate(0.0), -100);
        assert_eq!(spd_rate(5.0), 100);
        assert_eq!(sapi_rate(1.0), 0);
        assert_eq!(sapi_rate(1.5), 5);
        assert_eq!(sapi_rate(0.0), -10);
        assert_eq!(sapi_rate(4.0), 10);
        assert_eq!(say_rate(f64::NAN), 180, "nonsense rates fall back to normal");
        assert_eq!(spd_rate(f64::INFINITY), 0);
    }

    #[test]
    fn speech_commands_never_mix_text_into_options_or_scripts() {
        let text = "-v'; rm -rf / #";
        let (args, env) = speech_invocation(Engine::Say, Some("Anna"), Some(1.5), text);
        assert_eq!(args, ["-v", "Anna", "-r", "270", "--", text]);
        assert!(env.is_empty());
        let (args, _) = speech_invocation(Engine::SpdSay, None, Some(1.25), text);
        assert_eq!(args, ["-r", "25", "--wait", "--", text]);
        let (args, _) = speech_invocation(Engine::Say, None, None, "hi");
        assert_eq!(args, ["--", "hi"]);

        let (args, env) = speech_invocation(Engine::Sapi, Some("Zira'); evil"), Some(1.5), text);
        assert_eq!(&args[..3], ["-NoProfile", "-NonInteractive", "-Command"]);
        let script = &args[3];
        assert!(!script.contains(text) && !script.contains("Zira"), "{script}");
        assert!(script.contains("$s.Rate = 5"), "{script}");
        assert!(script.contains("$env:DINT_TTS_TEXT") && script.contains("$env:DINT_TTS_VOICE"), "{script}");
        assert_eq!(
            env,
            [
                (TTS_TEXT_ENV.to_owned(), text.to_owned()),
                (TTS_VOICE_ENV.to_owned(), "Zira'); evil".to_owned())
            ]
        );
        let (args, env) = speech_invocation(Engine::Sapi, None, None, "hi");
        assert!(!args[3].contains("SelectVoice"));
        assert!(args[3].contains("$s.Rate = 0"));
        assert_eq!(env, [(TTS_TEXT_ENV.to_owned(), "hi".to_owned())]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn system_speaker_exists_on_macos() {
        let s = SystemSpeaker::find(None).unwrap().with_rate(1.2);
        assert_eq!(s.rate, Some(1.2));
    }
}
