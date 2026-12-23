//! Single instance, CLI control socket and deep links (plans 01, 03, 04).
//!
//! * [`acquire`] runs before Tauri: the first process becomes primary and keeps the
//!   [`IpcServer`]; later launches forward their argv and exit.
//! * [`setup`] serves [`AppControl`] (our [`ControlApi`]) on that socket, so the `dint`
//!   CLI, second launches and deep links all go through [`dint_ipc::dispatch`].
//! * Deep links (`dint://…`) from the OS arrive via `tauri-plugin-deep-link` (macOS
//!   Apple Event, cold-start argv on Windows/Linux) or as forwarded argv; all of them are
//!   parsed strictly by [`DeepLink::parse`] and handled by [`AppControl::open`].

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::Context as _;
use dint_core::Id;
use dint_ipc::{
    ControlApi, ControlError, ControlRequest, ControlResult, DeepLink, ErrorKind, ExportFormat,
    ExportOutcome, InstanceGuard, IpcServer, ItemKind, RecordMode, SearchHit, ServerHandle, SessionState,
    StatusInfo, Transcription,
};
use dint_store::DataDirs;
use serde::Serialize;
use serde_json::json;
use tauri::{AppHandle, Emitter as _, Manager as _};
use time::OffsetDateTime;

use dint_recording::{ControlSnapshot, DictationPhase, Kind, Mode, RecordingControl, ToggleTarget};

use crate::recording::control_error;
use crate::state::AppState;

module_commands!(cli_path);

/// Event with the parsed `dint://pair` link (the UI shows the pairing screen).
pub const PAIR_EVENT: &str = "pair-request";
/// Event with the `dint://oauth/callback` parameters (single use; never logged).
pub const OAUTH_EVENT: &str = "oauth-callback";

pub enum Acquired {
    /// Boxed: the server is large on Windows (named-pipe listener).
    Primary(Box<IpcServer>),
    /// Another instance runs; our argv was forwarded to it.
    Forwarded,
}

pub fn acquire(dirs: &DataDirs) -> anyhow::Result<Acquired> {
    match InstanceGuard::acquire(dirs.root()).context("single-instance lock")? {
        InstanceGuard::Primary(server) => Ok(Acquired::Primary(Box::new(server))),
        InstanceGuard::Secondary(client) => {
            let argv: Vec<String> = std::env::args().skip(1).collect();
            let cwd = std::env::current_dir().ok();
            client
                .call(ControlRequest::Forward { argv, cwd }, dint_ipc::DEFAULT_TIMEOUT)
                .context("forwarding to the running instance")?;
            Ok(Acquired::Forwarded)
        }
    }
}

/// Managed state: the running control server (stopped on [`shutdown`] or drop).
struct ControlState {
    server: Mutex<Option<ServerHandle>>,
}

pub fn setup(app: &AppHandle, server: IpcServer) -> Result<(), Box<dyn std::error::Error>> {
    let api = AppControl::new(app.clone());
    let endpoint = server.endpoint().address();
    let handle = server.serve(Arc::new(api.clone()))?;
    tracing::info!(%endpoint, "control socket listening");
    app.manage(ControlState { server: Mutex::new(Some(handle)) });

    // Deep links: live events plus whatever started this process.
    use tauri_plugin_deep_link::DeepLinkExt as _;
    #[cfg(target_os = "linux")]
    if let Err(e) = app.deep_link().register_all() {
        tracing::debug!(%e, "registering dint:// at runtime failed");
    }
    let live = api.clone();
    app.deep_link().on_open_url(move |event| {
        let urls: Vec<String> = event.urls().into_iter().map(String::from).collect();
        live.open_urls_async(urls);
    });
    let mut start_urls: Vec<String> = Vec::new();
    if let Ok(Some(urls)) = app.deep_link().get_current() {
        start_urls.extend(urls.into_iter().map(String::from));
    }
    let argv: Vec<String> = std::env::args().skip(1).collect();
    start_urls.extend(links_in_argv(&argv).into_iter().map(str::to_owned));
    let mut seen = HashSet::new();
    start_urls.retain(|u| seen.insert(u.to_ascii_lowercase()));
    api.open_urls_async(start_urls);
    Ok(())
}

/// Stop the control server (socket removed, lock released). Call during shutdown.
pub fn shutdown(app: &AppHandle) {
    if let Some(state) = app.try_state::<ControlState>() {
        let handle = state.server.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(h) = handle {
            h.shutdown();
        }
    }
}

/// `dint://` arguments in a command line (case-insensitive scheme).
pub fn links_in_argv(argv: &[String]) -> Vec<&str> {
    argv.iter()
        .map(String::as_str)
        .filter(|a| a.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("dint://")))
        .collect()
}

/// What a deep link does in the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkAction {
    /// Open the main window on this page.
    OpenPage(String),
    /// Ask the user, then start a recording.
    ConfirmRecord(RecordMode),
    /// Stop the running recording (no confirmation needed).
    Stop,
    /// Emit [`PAIR_EVENT`] and open settings.
    Pair,
    /// Emit [`OAUTH_EVENT`].
    OAuth,
}

pub fn link_action(link: &DeepLink) -> LinkAction {
    match link {
        DeepLink::Open { kind: ItemKind::Meeting, id } => LinkAction::OpenPage(format!("meetings/{id}")),
        DeepLink::Open { kind: ItemKind::Dictation, id } => LinkAction::OpenPage(format!("dictations/{id}")),
        DeepLink::RecordStart { mode } => LinkAction::ConfirmRecord(*mode),
        DeepLink::RecordStop => LinkAction::Stop,
        DeepLink::Pair(_) => LinkAction::Pair,
        DeepLink::OAuthCallback { .. } => LinkAction::OAuth,
    }
}

/// Control-socket view of the app state. Recordings come first (they block
/// dictation); screen and camera recordings have no `RecordMode` and are
/// reported without a mode.
pub fn status_info(snap: &ControlSnapshot) -> StatusInfo {
    if let Some(kind) = snap.recording {
        let state = if snap.paused { SessionState::Paused } else { SessionState::Recording };
        let mode = (kind == Kind::Meeting).then_some(RecordMode::Meeting);
        return StatusInfo { state, mode, ..StatusInfo::idle() };
    }
    let state = match snap.dictation {
        DictationPhase::Starting | DictationPhase::Recording => SessionState::Recording,
        DictationPhase::Processing => SessionState::Processing,
        DictationPhase::Idle => return StatusInfo::idle(),
    };
    StatusInfo { state, mode: Some(RecordMode::Dictation), ..StatusInfo::idle() }
}

fn mode_of(mode: RecordMode) -> Mode {
    match mode {
        RecordMode::Dictation => Mode::Dictation,
        RecordMode::Meeting => Mode::Recording(Kind::Meeting),
    }
}

fn internal(e: impl std::fmt::Display) -> ControlError {
    ControlError::new(ErrorKind::Internal, e.to_string())
}

fn ms(t: OffsetDateTime) -> i64 {
    i64::try_from(t.unix_timestamp_nanos() / 1_000_000).unwrap_or_default()
}

fn format_str(f: ExportFormat) -> &'static str {
    match f {
        ExportFormat::Md => "md",
        ExportFormat::Txt => "txt",
        ExportFormat::Srt => "srt",
        ExportFormat::Vtt => "vtt",
        ExportFormat::Json => "json",
    }
}

/// [`ControlApi`] for the Tauri app. Cheap to clone.
#[derive(Clone)]
pub struct AppControl {
    app: AppHandle,
    /// One link confirmation dialog at a time (spam protection).
    confirming: Arc<AtomicBool>,
}

impl AppControl {
    pub fn new(app: AppHandle) -> Self {
        Self { app, confirming: Arc::new(AtomicBool::new(false)) }
    }

    fn state(&self) -> tauri::State<'_, AppState> {
        self.app.state::<AppState>()
    }

    fn setting_bool(&self, key: &dint_store::SettingKey<bool>) -> bool {
        self.state().store().get(key).unwrap_or_else(|_| key.default_value())
    }

    fn require_control(&self) -> ControlResult<()> {
        if self.setting_bool(&dint_store::keys::IPC_CONTROL_ENABLED) {
            Ok(())
        } else {
            Err(ControlError::new(ErrorKind::Disabled, "control from scripts is turned off in Settings"))
        }
    }

    fn require_content(&self) -> ControlResult<()> {
        if self.setting_bool(&dint_store::keys::IPC_CONTENT_ACCESS_ENABLED) {
            Ok(())
        } else {
            Err(ControlError::new(
                ErrorKind::Disabled,
                "content access for scripts is turned off (Settings → Diagnostics)",
            ))
        }
    }

    fn control(&self) -> ControlResult<RecordingControl> {
        self.app
            .try_state::<crate::recording::Control>()
            .map(|c| c.0.clone())
            .ok_or_else(|| ControlError::new(ErrorKind::Internal, "app is starting"))
    }

    fn snapshot(&self) -> StatusInfo {
        self.control().map(|c| status_info(&c.snapshot())).unwrap_or_else(|_| StatusInfo::idle())
    }

    /// Handle URLs off the calling thread (the deep-link callback may run on the main thread).
    fn open_urls_async(&self, urls: Vec<String>) {
        if urls.is_empty() {
            return;
        }
        let this = self.clone();
        std::thread::spawn(move || {
            for url in urls {
                match DeepLink::parse(&url) {
                    Ok(link) => {
                        if let Err(e) = this.open(link) {
                            tracing::warn!(error = %e, "deep link failed");
                        }
                    }
                    Err(e) => tracing::warn!(error = %e, "rejected deep link"),
                }
            }
        });
    }

    /// Start after the checks (scripts switch, and for links the user's confirmation).
    fn start_confirmed(&self, mode: RecordMode) -> ControlResult<StatusInfo> {
        self.control()?.start(mode_of(mode)).map_err(control_error)?;
        Ok(self.snapshot())
    }

    fn confirm_record(&self, mode: RecordMode) -> ControlResult<()> {
        // Links obey the scripts switch like the CLI (checked again after the dialog).
        self.require_control()?;
        if self.confirming.swap(true, Ordering::SeqCst) {
            return Err(ControlError::busy("a confirmation is already open"));
        }
        let this = self.clone();
        std::thread::spawn(move || {
            use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons, MessageDialogKind};
            crate::windows::show_main(&this.app);
            let what = if mode == RecordMode::Meeting { "a meeting recording" } else { "a dictation" };
            let yes = this
                .app
                .dialog()
                .message(format!("A link asks Dint Voice to start {what}. Start recording now?"))
                .title("Start recording?")
                .kind(MessageDialogKind::Warning)
                .buttons(MessageDialogButtons::OkCancelCustom("Start recording".into(), "Cancel".into()))
                .blocking_show();
            this.confirming.store(false, Ordering::SeqCst);
            if yes {
                if let Err(e) = this.require_control().and_then(|()| this.start_confirmed(mode)) {
                    tracing::warn!(error = %e, "link recording start failed");
                }
            } else {
                tracing::info!(%mode, "link recording declined");
            }
        });
        Ok(())
    }

    fn confirm_stop(&self) -> ControlResult<()> {
        self.require_control()?;
        if self.confirming.swap(true, Ordering::SeqCst) {
            return Err(ControlError::busy("a confirmation is already open"));
        }
        let this = self.clone();
        std::thread::spawn(move || {
            use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons, MessageDialogKind};
            let yes = this
                .app
                .dialog()
                .message("A link asks Dint Voice to stop the current recording. Stop now?")
                .title("Stop recording?")
                .kind(MessageDialogKind::Warning)
                .buttons(MessageDialogButtons::OkCancelCustom(
                    "Stop recording".into(),
                    "Keep recording".into(),
                ))
                .blocking_show();
            this.confirming.store(false, Ordering::SeqCst);
            if yes && let Err(e) = this.stop() {
                tracing::warn!(error = %e, "link recording stop failed");
            }
        });
        Ok(())
    }

    fn item_exists(&self, kind: ItemKind, id: uuid::Uuid) -> ControlResult<bool> {
        let state = self.state();
        let store = state.store();
        Ok(match kind {
            ItemKind::Meeting => store.meeting(Id::from_uuid(id)).map_err(internal)?.is_some(),
            ItemKind::Dictation => store.dictation(Id::from_uuid(id)).map_err(internal)?.is_some(),
        })
    }
}

impl ControlApi for AppControl {
    fn toggle(&self) -> ControlResult<StatusInfo> {
        self.require_control()?;
        self.control()?.toggle(ToggleTarget::Any).map_err(control_error)?;
        Ok(self.snapshot())
    }

    fn start(&self, mode: RecordMode) -> ControlResult<StatusInfo> {
        self.require_control()?;
        self.start_confirmed(mode)
    }

    fn stop(&self) -> ControlResult<StatusInfo> {
        self.require_control()?;
        self.control()?.stop(None).map_err(control_error)?;
        Ok(self.snapshot())
    }

    fn cancel(&self) -> ControlResult<StatusInfo> {
        self.require_control()?;
        let control = self.control()?;
        control.cancel().map_err(control_error)?;
        // The cancel finishes on a background thread (closing the audio device); wait briefly so
        // the reply shows the end state instead of the state from just before the cancel.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while control.snapshot().dictation != DictationPhase::Idle && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        Ok(self.snapshot())
    }

    fn status(&self) -> ControlResult<StatusInfo> {
        Ok(self.snapshot())
    }

    fn show(&self) -> ControlResult<()> {
        crate::windows::show_main(&self.app);
        Ok(())
    }

    fn quit(&self) -> ControlResult<()> {
        let app = self.app.clone();
        std::thread::spawn(move || {
            // Let the response reach the client first.
            std::thread::sleep(std::time::Duration::from_millis(200));
            app.exit(0);
        });
        Ok(())
    }

    fn open(&self, link: DeepLink) -> ControlResult<()> {
        tracing::info!(route = link.route(), "deep link");
        match (link_action(&link), link) {
            (LinkAction::OpenPage(page), DeepLink::Open { kind, id }) => {
                if !self.item_exists(kind, id)? {
                    return Err(ControlError::new(ErrorKind::NotFound, "no such item on this device"));
                }
                crate::windows::open_page(&self.app, &page);
                Ok(())
            }
            (LinkAction::ConfirmRecord(mode), _) => self.confirm_record(mode),
            // A web page must not end a recording silently: ask first.
            (LinkAction::Stop, _) => self.confirm_stop(),
            (LinkAction::Pair, DeepLink::Pair(p)) => {
                let payload = json!({
                    "node": p.node,
                    "relay": p.relay.map(|r| r.to_string()),
                    "addrs": p.addrs.iter().map(ToString::to_string).collect::<Vec<_>>(),
                    "code": p.code.expose(),
                    "name": p.name,
                });
                crate::windows::open_page(&self.app, "settings");
                self.app.emit_to("main", PAIR_EVENT, payload).map_err(internal)
            }
            (LinkAction::OAuth, DeepLink::OAuthCallback { state, code }) => {
                let payload = json!({ "state": state.expose(), "code": code.expose() });
                self.app.emit_to("main", OAUTH_EVENT, payload).map_err(internal)
            }
            _ => Err(ControlError::new(ErrorKind::Internal, "unhandled link")),
        }
    }

    /// Runs the meeting pipeline (`dint_meetings`) through the app: the
    /// `dint` CLI has no speech engines, model files, AI keys or registry of
    /// its own, so `--headless` is still not honoured (the result is a meeting
    /// in the history, like a UI import).
    fn transcribe(
        &self,
        path: &Path,
        language: Option<&str>,
        _headless: bool,
    ) -> ControlResult<Transcription> {
        if !path.is_file() {
            return Err(ControlError::new(ErrorKind::NotFound, "file not found"));
        }
        let id = crate::meetings::transcribe_file(&self.app, path, language.map(str::to_owned))
            .map_err(internal)?;
        let text =
            dint_meetings::export(&self.app.state::<AppState>().store(), &id, dint_meetings::Format::Txt)
                .unwrap_or_else(|_| format!("meeting {id}"));
        Ok(Transcription { text, language: language.map(str::to_owned) })
    }

    fn export(
        &self,
        id: uuid::Uuid,
        format: ExportFormat,
        out: Option<&Path>,
    ) -> ControlResult<ExportOutcome> {
        self.require_content()?;
        let format = dint_meetings::Format::parse(format_str(format)).map_err(internal)?;
        let content = dint_meetings::export(&self.app.state::<AppState>().store(), &id.to_string(), format)
            .map_err(internal)?;
        match out {
            Some(out) => {
                std::fs::write(out, content.as_bytes())
                    .map_err(|e| internal(format!("writing output: {e}")))?;
                Ok(ExportOutcome { path: Some(out.to_path_buf()), content: None })
            }
            None => Ok(ExportOutcome { path: None, content: Some(content) }),
        }
    }

    fn search(&self, query: &str, limit: u32) -> ControlResult<Vec<SearchHit>> {
        self.require_content()?;
        let state = self.state();
        let store = state.store();
        let hits = store.search(query, limit).map_err(internal)?;
        Ok(hits
            .into_iter()
            .map(|h| match h {
                dint_core::SearchHit::Dictation { id, snippet } => {
                    let created =
                        store.dictation(id).ok().flatten().map(|d| ms(d.created_at)).unwrap_or_default();
                    SearchHit {
                        id: id.uuid(),
                        kind: ItemKind::Dictation,
                        title: None,
                        snippet,
                        created_at_ms: created,
                    }
                }
                dint_core::SearchHit::Segment { meeting, snippet, .. } => {
                    let m = store.meeting(meeting).ok().flatten();
                    SearchHit {
                        id: meeting.uuid(),
                        kind: ItemKind::Meeting,
                        title: m.as_ref().map(|m| m.title.clone()),
                        snippet,
                        created_at_ms: m.map(|m| ms(m.started_at)).unwrap_or_default(),
                    }
                }
            })
            .collect())
    }

    fn forward(&self, argv: Vec<String>, _cwd: Option<PathBuf>) -> ControlResult<()> {
        crate::windows::show_main(&self.app);
        let mut first_err = None;
        for url in links_in_argv(&argv) {
            let res = DeepLink::parse(url)
                .map_err(|e| ControlError::new(ErrorKind::InvalidParams, e.to_string()))
                .and_then(|link| self.open(link));
            if let Err(e) = res {
                tracing::warn!(error = %e, "forwarded link failed");
                first_err.get_or_insert(e);
            }
        }
        first_err.map_or(Ok(()), Err)
    }

    /// A coding agent (hook) or script asks to read a line aloud (and listen for a reply).
    fn speak(&self, req: dint_ipc::SpeakRequest) -> ControlResult<()> {
        self.require_control()?;
        crate::agents::speak(&self.app, req)
    }

    fn app_version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_owned()
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[derive(ts_rs::TS)]
pub struct CliInfo {
    /// The `dint` binary next to the app, when present.
    pub path: Option<String>,
    /// Data directory the CLI must use (`--data-dir` / `DINT_VOICE_DATA_DIR`).
    pub data_dir: String,
}

fn cli_binary(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    let name = if cfg!(windows) { "dint.exe" } else { "dint" };
    let p = dir.join(name);
    p.is_file().then_some(p)
}

/// Where the `dint` command-line tool is.
#[tauri::command]
pub fn cli_path(state: tauri::State<'_, AppState>) -> CliInfo {
    let path = std::env::current_exe().ok().and_then(|e| cli_binary(&e)).map(|p| p.display().to_string());
    CliInfo { path, data_dir: state.dirs.root().display().to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_links_map_to_actions() {
        let id = uuid::Uuid::now_v7();
        let act = |s: &str| link_action(&DeepLink::parse(s).unwrap());
        assert_eq!(act(&format!("dint://open/meeting/{id}")), LinkAction::OpenPage(format!("meetings/{id}")));
        assert_eq!(
            act(&format!("dint://open/dictation/{id}")),
            LinkAction::OpenPage(format!("dictations/{id}"))
        );
        assert_eq!(act("dint://record/start?mode=meeting"), LinkAction::ConfirmRecord(RecordMode::Meeting));
        assert_eq!(
            act("dint://record/start?mode=dictation"),
            LinkAction::ConfirmRecord(RecordMode::Dictation)
        );
        assert_eq!(act("dint://record/stop"), LinkAction::Stop);
        assert_eq!(act("dint://oauth/callback?state=abcdefgh12&code=xyz"), LinkAction::OAuth);
        let node = "k51qzi5uqu5dlvj2baxnqndepeb86cbk3ng7n3i46uzyxzyqj2xjonzllnv0v8";
        assert_eq!(act(&format!("dint://pair?node={node}&code=abcdef")), LinkAction::Pair);
        // Record start always needs a confirmation.
        assert!(DeepLink::parse("dint://record/start?mode=meeting").unwrap().requires_confirmation());
    }

    #[test]
    fn argv_forwarding_finds_links() {
        let argv: Vec<String> =
            ["--start-hidden", "DINT://record/stop", "file:///etc/passwd", "dint://open/x", "dint:"]
                .map(String::from)
                .to_vec();
        assert_eq!(links_in_argv(&argv), ["DINT://record/stop", "dint://open/x"]);
        assert!(links_in_argv(&[]).is_empty());
    }

    #[test]
    fn status_mapping() {
        let snap = |dictation, recording: Option<Kind>, paused| ControlSnapshot {
            dictation,
            recording,
            phase: None,
            paused,
        };
        assert_eq!(status_info(&snap(DictationPhase::Idle, None, false)), StatusInfo::idle());
        let s = status_info(&snap(DictationPhase::Recording, None, false));
        assert_eq!((s.state, s.mode), (SessionState::Recording, Some(RecordMode::Dictation)));
        let s = status_info(&snap(DictationPhase::Processing, None, false));
        assert_eq!((s.state, s.mode), (SessionState::Processing, Some(RecordMode::Dictation)));
        let s = status_info(&snap(DictationPhase::Idle, Some(Kind::Meeting), false));
        assert_eq!((s.state, s.mode), (SessionState::Recording, Some(RecordMode::Meeting)));
        let s = status_info(&snap(DictationPhase::Idle, Some(Kind::Meeting), true));
        assert_eq!((s.state, s.mode), (SessionState::Paused, Some(RecordMode::Meeting)));
        let s = status_info(&snap(DictationPhase::Idle, Some(Kind::Screen), false));
        assert_eq!((s.state, s.mode), (SessionState::Recording, None));
        assert_eq!(mode_of(RecordMode::Meeting), Mode::Recording(Kind::Meeting));
        assert_eq!(mode_of(RecordMode::Dictation), Mode::Dictation);
    }

    #[test]
    fn cli_binary_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("dint-voice");
        assert_eq!(cli_binary(&exe), None);
        let name = if cfg!(windows) { "dint.exe" } else { "dint" };
        std::fs::write(dir.path().join(name), b"").unwrap();
        assert_eq!(cli_binary(&exe), Some(dir.path().join(name)));
        assert_eq!(format_str(ExportFormat::Srt), "srt");
    }
}
