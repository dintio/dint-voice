//! Agent voice (docs/plan/09-agents.md): coding agents speak, you answer by voice.
//!
//! ```text
//! Claude Code Stop hook ─┐                                   ┌─► say / spd-say / System.Speech
//! Codex notify ──────────┼─► <app exe> --agent-hook <agent> ─┤   (tts.voice, tts.rate)
//! pi extension ──────────┘   (hook mode: no UI, exits fast)  │
//! dint speak "…" [--listen] ──────── control socket `speak` ─┴─► listen: hands-free dictation
//!                                                                 (auto-stop on silence) typed
//!                                                                 into the agent's window,
//!                                                                 then Return (agents.voice.submit)
//! ```
//!
//! * [`hook_main`] runs before anything else in `main`: the agents start the app binary itself as
//!   their hook, so no extra program has to be installed. It turns the hook input into one short
//!   line ([`dint_agents::harness::hook_speech`]) and forwards it to the running app; it never
//!   fails the agent (always exit 0) and never starts the UI.
//! * [`speak`] (control API) queues the line; one worker thread speaks lines in order.
//! * Listening (off by default) only starts when the agent's app is still frontmost with an
//!   identifiable window, nothing records, and the person allowed it (`agents.voice.listen`).
//!   The reply is a normal dictation (voice mode, history) started with per-session
//!   [`dint_dictation::StartOptions`]: an [`dint_dictation::AutoStop`] so it ends by itself, and
//!   an `on_done` that presses Return (`agents.voice.submit`, off by default) only for that
//!   session, only after its text was typed, and only in the same window (app + title).

use std::io::Read as _;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dint_agents::harness::{self, Harness, HookStatus};
use dint_agents::voice::{Speaker as _, SystemSpeaker};
use dint_ipc::{ControlError, ControlResult, ErrorKind, SpeakRequest};
use dint_plugin::TargetApp;
use dint_store::keys;
use serde::Serialize;
use tauri::{AppHandle, Manager as _};

use crate::commands::{CmdError, CmdResult};
use crate::state::AppState;

module_commands!(agent_voice_state, agent_hook_install, agent_hook_uninstall, agent_voice_test);

/// Most lines waiting to be spoken; further lines are refused with `busy` (an agent that talks a
/// lot must not build a backlog of minutes).
const MAX_QUEUE: usize = 3;
/// How long a line waits for a running dictation to finish before it is dropped.
const WAIT_FOR_IDLE: Duration = Duration::from_secs(30);
/// Longest time the hook process waits for the app.
const HOOK_TIMEOUT: Duration = Duration::from_secs(3);

// ---------------------------------------------------------------- hook mode

/// When the process was started as an agent hook (`--agent-hook <agent> [payload]`), handle it
/// and return the exit code; `None` for a normal start.
pub fn hook_main() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (harness, payload) = parse_hook_args(&args)?;
    // Codex passes its event as an argument and may leave stdin open: never read it then.
    let mut stdin = String::new();
    if harness != Harness::Codex {
        let _ = std::io::stdin().take(1 << 20).read_to_string(&mut stdin);
    }
    let Some(speech) = harness::hook_speech(harness, &stdin, payload.as_deref()) else { return Some(0) };
    let target = std::env::var("__CFBundleIdentifier").ok();
    let req = speak_request(harness, speech, target);
    if let Ok(dirs) = dint_store::DataDirs::from_env_or_platform() {
        let client = dint_ipc::IpcClient::for_data_dir(dirs.root());
        // Not running, disabled or an old app: stay silent, never fail the agent.
        if let Err(e) = client.call(dint_ipc::ControlRequest::Speak(req), HOOK_TIMEOUT) {
            eprintln!("dint voice: {e}");
        }
    }
    Some(0)
}

/// `--agent-hook <agent> [payload]` anywhere in `args`; `None` when absent or the agent is unknown.
fn parse_hook_args(args: &[String]) -> Option<(Harness, Option<String>)> {
    let pos = args.iter().position(|a| a == harness::HOOK_FLAG)?;
    let harness = Harness::from_arg(args.get(pos + 1)?)?;
    Some((harness, args.get(pos + 2).cloned()))
}

/// The control request for one hook call. The target only counts when it looks like a bundle id.
fn speak_request(h: Harness, speech: harness::HookSpeech, target: Option<String>) -> SpeakRequest {
    let target_app =
        target.filter(|t| !t.is_empty() && t.len() <= 255 && !t.chars().any(char::is_whitespace));
    let mut text: String = speech.text.chars().take(dint_ipc::MAX_SPEAK_CHARS).collect();
    if text.trim().is_empty() {
        text = format!("{} is done.", h.label());
    }
    SpeakRequest { text, agent: Some(h.id().to_owned()), listen: speech.listen, target_app }
}

// ---------------------------------------------------------------- speaking

/// One line to speak.
#[derive(Debug, Clone, PartialEq)]
struct Line {
    text: String,
    agent: Option<String>,
    listen: bool,
    target_app: Option<String>,
}

/// Managed state: the speaking queue.
pub struct AgentVoice {
    tx: Mutex<Option<Sender<Line>>>,
    queued: Arc<Mutex<usize>>,
}

impl AgentVoice {
    fn new() -> Self {
        Self { tx: Mutex::new(None), queued: Arc::new(Mutex::new(0)) }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let voice = AgentVoice::new();
    let (tx, rx) = std::sync::mpsc::channel::<Line>();
    *lock(&voice.tx) = Some(tx);
    let queued = voice.queued.clone();
    app.manage(voice);
    let handle = app.clone();
    std::thread::Builder::new()
        .name("dint-agent-voice".into())
        .spawn(move || worker(&handle, &rx, &queued))?;
    Ok(())
}

/// The control API's `speak`.
pub fn speak(app: &AppHandle, req: SpeakRequest) -> ControlResult<()> {
    let state = app.state::<AppState>();
    if !state.store().get_or_default(&keys::AGENTS_VOICE_ENABLED) {
        return Err(ControlError::new(ErrorKind::Disabled, "agent voice is turned off (Settings → Agents)"));
    }
    let voice = app
        .try_state::<AgentVoice>()
        .ok_or_else(|| ControlError::new(ErrorKind::Internal, "app is starting"))?;
    {
        let mut n = lock(&voice.queued);
        if *n >= MAX_QUEUE {
            return Err(ControlError::busy("too many lines waiting to be spoken"));
        }
        *n += 1;
    }
    let line = Line { text: req.text, agent: req.agent, listen: req.listen, target_app: req.target_app };
    tracing::info!(agent = ?line.agent, listen = line.listen, chars = line.text.chars().count(), "agent line");
    let sent = lock(&voice.tx).as_ref().is_some_and(|tx| tx.send(line).is_ok());
    if !sent {
        *lock(&voice.queued) -= 1;
        return Err(ControlError::new(ErrorKind::Internal, "speech is not available"));
    }
    Ok(())
}

fn worker(app: &AppHandle, rx: &Receiver<Line>, queued: &Mutex<usize>) {
    while let Ok(line) = rx.recv() {
        let waiting = {
            let mut n = lock(queued);
            *n = n.saturating_sub(1);
            *n
        };
        // A newer line is waiting: only the last one may listen (its agent waits for us).
        let line = Line { listen: line.listen && waiting == 0, ..line };
        if let Err(e) = say_line(app, &line) {
            tracing::warn!(error = %e, "agent line not spoken");
        }
    }
}

/// What to do with a line given the app's state (pure; tested).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gate {
    Speak,
    /// A dictation runs: wait for it, then speak.
    Wait,
    /// A meeting / screen recording runs: the line would end up in the recording.
    Skip,
}

fn gate(snap: &dint_recording::ControlSnapshot) -> Gate {
    use dint_recording::DictationPhase as P;
    if snap.recording.is_some() {
        Gate::Skip
    } else if snap.dictation == P::Idle {
        Gate::Speak
    } else {
        Gate::Wait
    }
}

fn say_line(app: &AppHandle, line: &Line) -> Result<(), String> {
    let control = crate::recording::control(app);
    let started = Instant::now();
    loop {
        match gate(&control.snapshot()) {
            Gate::Speak => break,
            Gate::Skip => return Err("a recording is running".into()),
            Gate::Wait if started.elapsed() > WAIT_FOR_IDLE => return Err("dictation still running".into()),
            Gate::Wait => std::thread::sleep(Duration::from_millis(200)),
        }
    }
    speaker(&app.state::<AppState>())?.speak(&line.text)?;
    if line.listen {
        listen_for_reply(app, line);
    }
    Ok(())
}

fn speaker(state: &AppState) -> Result<SystemSpeaker, String> {
    let (voice, rate) = {
        let store = state.store();
        (store.get_or_default(&keys::TTS_VOICE), store.get_or_default(&keys::TTS_RATE))
    };
    let s = SystemSpeaker::find(voice.filter(|v| !v.trim().is_empty()))
        .ok_or("no system voice (say / spd-say / PowerShell)")?;
    Ok(s.with_rate(rate))
}

// ---------------------------------------------------------------- listening

/// Why a reply is not listened for (pure; tested).
fn listen_refusal(
    listen_setting: bool,
    target_app: Option<&str>,
    focused: Option<&TargetApp>,
    snap: &dint_recording::ControlSnapshot,
) -> Option<&'static str> {
    if !listen_setting {
        return Some("listening is turned off");
    }
    let Some(target) = target_app else { return Some("unknown agent window") };
    let Some(focused) = focused.filter(|f| f.id == target) else {
        return Some("the agent's app is not in front");
    };
    // Without a window title, Return could land in another window of the same app.
    if focused.window_title.as_deref().is_none_or(|t| t.trim().is_empty()) {
        return Some("the agent's window cannot be identified");
    }
    if crate::dictation::is_own_app(target) {
        return Some("Dint Voice itself is in front");
    }
    if gate(snap) != Gate::Speak {
        return Some("something else is recording");
    }
    None
}

fn listen_for_reply(app: &AppHandle, line: &Line) {
    let state = app.state::<AppState>();
    let (listen, submit, silence_ms, wait_ms) = {
        let store = state.store();
        (
            store.get_or_default(&keys::AGENTS_VOICE_LISTEN),
            store.get_or_default(&keys::AGENTS_VOICE_SUBMIT),
            store.get_or_default(&keys::AGENTS_VOICE_REPLY_SILENCE_MS),
            store.get_or_default(&keys::AGENTS_VOICE_REPLY_WAIT_MS),
        )
    };
    let focused = dint_insertion::focused_target();
    let control = crate::recording::control(app);
    if let Some(why) =
        listen_refusal(listen, line.target_app.as_deref(), focused.as_ref(), &control.snapshot())
    {
        tracing::info!(reason = why, "not listening for an agent reply");
        return;
    }
    let Some(target) = focused else { return };
    let Some(runtime) = app.try_state::<crate::dictation::Runtime>() else { return };
    let dictator = runtime.dictator.clone();
    // The options travel with this one session: a manual dictation never gets them.
    let opts = dint_dictation::StartOptions {
        auto_stop: Some(reply_auto_stop(silence_ms, wait_ms)),
        on_done: Some(Box::new(move |status: &dint_dictation::Status| {
            if let dint_dictation::Status::Inserted { dictation } = status
                && should_submit(submit, dictation)
            {
                submit_reply(target);
            }
        })),
    };
    let started =
        control.start_dictation_with(|| dictator.start_with(opts).map_err(crate::recording::dictation_error));
    if let Err(e) = started {
        tracing::info!(error = %e.message, "agent reply not started");
    }
}

/// Auto-stop for a spoken reply from the settings, within sane bounds (pure; tested).
fn reply_auto_stop(silence_ms: u32, wait_ms: u32) -> dint_dictation::AutoStop {
    dint_dictation::AutoStop {
        silence_ms: silence_ms.clamp(500, 10_000),
        no_speech_ms: wait_ms.clamp(2_000, 60_000),
        max_ms: 60_000,
        ..Default::default()
    }
}

/// Presses Return in the agent's window (same app and window title as when listening began),
/// off the dictation thread.
fn submit_reply(target: TargetApp) {
    let spawned = std::thread::Builder::new().name("dint-agent-submit".into()).spawn(move || {
        // The insertion just finished; give the terminal a moment to draw it.
        std::thread::sleep(Duration::from_millis(120));
        if let Err(e) = dint_insertion::press_enter(&target) {
            tracing::warn!(error = %e, "agent reply typed but not sent");
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(%e, "agent reply typed but not sent");
    }
}

/// Return only after text really went into the agent's window (pure; tested).
fn should_submit(setting: bool, dictation: &dint_core::Dictation) -> bool {
    setting
        && !dictation.final_text.trim().is_empty()
        && dictation.insert_method.is_some_and(|m| m != dint_core::InsertMethod::None)
}

// ---------------------------------------------------------------- settings page

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct AgentHookDto {
    /// `claude-code`, `codex` or `pi`.
    pub harness: String,
    pub label: String,
    pub installed: bool,
    /// The settings file the hook lives in.
    pub path: String,
    /// Why it is not installed (another notify command, unreadable file, …).
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct AgentVoiceDto {
    pub hooks: Vec<AgentHookDto>,
    /// A system voice was found.
    pub speech_available: bool,
    /// The program the hooks run (this app).
    pub exe: String,
    /// A development build: hooks point into the build folder and break when it moves.
    pub dev_build: bool,
}

fn home() -> Result<PathBuf, String> {
    directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf()).ok_or_else(|| "no home folder".into())
}

fn exe() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| e.to_string())
}

fn hook_dto(h: Harness, s: HookStatus) -> AgentHookDto {
    AgentHookDto {
        harness: h.id().into(),
        label: h.label().into(),
        installed: s.installed,
        path: s.path.display().to_string(),
        detail: s.detail,
    }
}

fn harness_of(id: &str) -> Result<Harness, CmdError> {
    Harness::from_arg(id).ok_or_else(|| CmdError::from(format!("unknown agent {id:?}")))
}

#[tauri::command]
pub fn agent_voice_state() -> CmdResult<AgentVoiceDto> {
    let home = home()?;
    let exe = exe()?;
    Ok(AgentVoiceDto {
        hooks: Harness::ALL.into_iter().map(|h| hook_dto(h, harness::status(h, &home))).collect(),
        speech_available: dint_agents::voice::SystemSpeaker::find(None).is_some(),
        dev_build: is_dev_build(&exe),
        exe: exe.display().to_string(),
    })
}

/// A binary inside a cargo build folder (`target`, `target-dev`, `target-…`).
fn is_dev_build(exe: &std::path::Path) -> bool {
    exe.components()
        .any(|c| c.as_os_str().to_str().is_some_and(|s| s == "target" || s.starts_with("target-")))
}

#[tauri::command]
pub async fn agent_hook_install(harness: String) -> CmdResult<AgentHookDto> {
    let h = harness_of(&harness)?;
    let home = home()?;
    harness::install(h, &home, &exe()?)?;
    Ok(hook_dto(h, harness::status(h, &home)))
}

#[tauri::command]
pub async fn agent_hook_uninstall(harness: String) -> CmdResult<AgentHookDto> {
    let h = harness_of(&harness)?;
    let home = home()?;
    harness::uninstall(h, &home)?;
    Ok(hook_dto(h, harness::status(h, &home)))
}

/// Speaks a sample line with the current voice settings.
#[tauri::command]
pub async fn agent_voice_test(app: AppHandle) -> CmdResult<()> {
    let state = app.state::<AppState>();
    let s = speaker(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        s.speak("Claude Code is done. I fixed the login bug and the tests pass.")
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use dint_recording::{ControlSnapshot, DictationPhase, Kind};

    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn hook_args() {
        assert_eq!(parse_hook_args(&args(&["--agent-hook", "claude"])), Some((Harness::ClaudeCode, None)));
        assert_eq!(
            parse_hook_args(&args(&["--agent-hook", "codex", "{\"type\":\"x\"}"])),
            Some((Harness::Codex, Some("{\"type\":\"x\"}".into())))
        );
        assert_eq!(parse_hook_args(&args(&["--agent-hook", "vim"])), None);
        assert_eq!(parse_hook_args(&args(&["--agent-hook"])), None);
        assert_eq!(parse_hook_args(&args(&["--start-hidden"])), None);
        assert_eq!(parse_hook_args(&[]), None);
    }

    #[test]
    fn hook_requests_are_valid_control_requests() {
        let speech = harness::HookSpeech { text: "Codex asks: push?".into(), listen: true };
        let req = speak_request(Harness::Codex, speech, Some("com.apple.Terminal".into()));
        assert_eq!(req.agent.as_deref(), Some("codex"));
        assert_eq!(req.target_app.as_deref(), Some("com.apple.Terminal"));
        assert!(req.listen);
        dint_ipc::ControlRequest::Speak(req).validate().unwrap();

        // A long answer is cut to what the protocol allows; a bad target is dropped.
        let long = harness::HookSpeech { text: "a".repeat(10_000), listen: false };
        let req = speak_request(Harness::Pi, long, Some("bad id".into()));
        assert_eq!(req.text.chars().count(), dint_ipc::MAX_SPEAK_CHARS);
        assert_eq!(req.target_app, None);
        dint_ipc::ControlRequest::Speak(req).validate().unwrap();

        let empty = harness::HookSpeech { text: "  ".into(), listen: true };
        assert_eq!(speak_request(Harness::Pi, empty, None).text, "pi is done.");
    }

    fn snap(dictation: DictationPhase, recording: Option<Kind>) -> ControlSnapshot {
        ControlSnapshot { dictation, recording, ..ControlSnapshot::default() }
    }

    #[test]
    fn gating() {
        assert_eq!(gate(&snap(DictationPhase::Idle, None)), Gate::Speak);
        assert_eq!(gate(&snap(DictationPhase::Recording, None)), Gate::Wait);
        assert_eq!(gate(&snap(DictationPhase::Processing, None)), Gate::Wait);
        assert_eq!(gate(&snap(DictationPhase::Idle, Some(Kind::Meeting))), Gate::Skip);
    }

    fn app(id: &str, title: Option<&str>) -> TargetApp {
        TargetApp { id: id.into(), window_title: title.map(str::to_owned), ..Default::default() }
    }

    #[test]
    fn listens_only_in_front_of_the_agent() {
        let idle = snap(DictationPhase::Idle, None);
        let t = Some("com.apple.Terminal");
        let term = app("com.apple.Terminal", Some("claude — ~/repo"));
        assert_eq!(listen_refusal(true, t, Some(&term), &idle), None);
        assert!(listen_refusal(false, t, Some(&term), &idle).is_some());
        assert!(listen_refusal(true, None, Some(&term), &idle).is_some());
        assert!(listen_refusal(true, t, Some(&app("com.google.Chrome", Some("x"))), &idle).is_some());
        assert!(listen_refusal(true, t, None, &idle).is_some());
        // No window title: Return could land in another window of the same app.
        assert!(listen_refusal(true, t, Some(&app("com.apple.Terminal", None)), &idle).is_some());
        assert!(listen_refusal(true, t, Some(&app("com.apple.Terminal", Some(" "))), &idle).is_some());
        let own = app("io.dint.voice", Some("Dint Voice"));
        assert!(listen_refusal(true, Some("io.dint.voice"), Some(&own), &idle).is_some());
        assert!(listen_refusal(true, t, Some(&term), &snap(DictationPhase::Recording, None)).is_some());
        assert!(
            listen_refusal(true, t, Some(&term), &snap(DictationPhase::Idle, Some(Kind::Meeting))).is_some()
        );
    }

    #[test]
    fn reply_auto_stop_is_bounded() {
        let a = reply_auto_stop(0, 0);
        assert_eq!((a.silence_ms, a.no_speech_ms, a.max_ms), (500, 2_000, 60_000));
        let a = reply_auto_stop(1500, 8000);
        assert_eq!((a.silence_ms, a.no_speech_ms), (1500, 8000));
        let a = reply_auto_stop(u32::MAX, u32::MAX);
        assert_eq!((a.silence_ms, a.no_speech_ms), (10_000, 60_000));
    }

    fn dictation(text: &str, method: Option<dint_core::InsertMethod>) -> dint_core::Dictation {
        dint_core::Dictation {
            id: dint_core::Id::new(),
            created_at: dint_core::now(),
            raw_text: text.into(),
            final_text: text.into(),
            language: None,
            target_app: None,
            insert_method: method,
            duration_ms: 0,
            model: None,
            audio: None,
            voice_mode: None,
            engine: None,
        }
    }

    #[test]
    fn submits_only_typed_replies() {
        use dint_core::InsertMethod as M;
        assert!(should_submit(true, &dictation("yes, push it", Some(M::Keystrokes))));
        assert!(!should_submit(false, &dictation("yes, push it", Some(M::Keystrokes))));
        assert!(!should_submit(true, &dictation("yes", Some(M::None))));
        assert!(!should_submit(true, &dictation("yes", None)));
        assert!(!should_submit(true, &dictation("  ", Some(M::Paste))));
    }

    #[test]
    fn dev_builds_are_recognised() {
        assert!(is_dev_build(std::path::Path::new("/x/dint-voice/target-dev/debug/dint-voice")));
        assert!(!is_dev_build(std::path::Path::new(
            "/Applications/Dint Voice.app/Contents/MacOS/dint-voice"
        )));
    }
}
