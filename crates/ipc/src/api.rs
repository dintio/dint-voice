//! The control API the app implements, and the request dispatcher.

use std::path::{Path, PathBuf};

use uuid::Uuid;

use crate::links::DeepLink;
use crate::protocol::{
    ControlError, ControlRequest, ControlResponse, ControlResult, ErrorKind, ExportFormat, ExportOutcome,
    PROTOCOL_VERSION, RecordMode, SearchHit, SpeakRequest, StatusInfo, Transcription,
};

/// What the running app offers to the CLI, second instances and (later) MCP.
///
/// Implemented by the app (Tauri today) and called from IPC worker threads, so methods must
/// not block for long: start work and return. `quit` should schedule the exit (the response
/// is written after `quit` returns). Errors must never contain transcript text or secrets.
pub trait ControlApi: Send + Sync + 'static {
    /// Start dictation when idle, stop the running session otherwise.
    fn toggle(&self) -> ControlResult<StatusInfo>;
    /// Start a session; [`crate::ErrorKind::Busy`] if one is already running.
    fn start(&self, mode: RecordMode) -> ControlResult<StatusInfo>;
    /// Stop (and process) the running session.
    fn stop(&self) -> ControlResult<StatusInfo>;
    /// Discard the running session.
    fn cancel(&self) -> ControlResult<StatusInfo>;
    /// Current state.
    fn status(&self) -> ControlResult<StatusInfo>;
    /// Bring the main window to the front.
    fn show(&self) -> ControlResult<()>;
    /// Quit the app (asynchronously).
    fn quit(&self) -> ControlResult<()>;
    /// Handle a validated deep link. Links with [`DeepLink::requires_confirmation`] must
    /// show a confirmation in the UI before acting.
    fn open(&self, link: DeepLink) -> ControlResult<()>;

    /// Transcribe an audio file.
    fn transcribe(
        &self,
        path: &Path,
        language: Option<&str>,
        headless: bool,
    ) -> ControlResult<Transcription> {
        let _ = (path, language, headless);
        Err(ControlError::unsupported("transcribe"))
    }

    /// Export a meeting or dictation.
    fn export(&self, id: Uuid, format: ExportFormat, out: Option<&Path>) -> ControlResult<ExportOutcome> {
        let _ = (id, format, out);
        Err(ControlError::unsupported("export"))
    }

    /// Full-text search.
    fn search(&self, query: &str, limit: u32) -> ControlResult<Vec<SearchHit>> {
        let _ = (query, limit);
        Err(ControlError::unsupported("search"))
    }

    /// A second instance forwarded its command line. The default opens the first `dint:`
    /// argument as a deep link, or shows the main window when there is none.
    fn forward(&self, argv: Vec<String>, cwd: Option<PathBuf>) -> ControlResult<()> {
        let _ = cwd;
        match argv.iter().find(|a| a.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("dint:"))) {
            Some(url) => self.open(parse_link(url)?),
            None => self.show(),
        }
    }

    /// Read `req.text` aloud; with `req.listen`, afterwards record a hands-free reply and
    /// type it into `req.target_app` (only while that app is frontmost). Should return once
    /// the line is queued, not after speaking. The request is already validated.
    fn speak(&self, req: SpeakRequest) -> ControlResult<()> {
        let _ = req;
        Err(ControlError::unsupported("speak"))
    }

    /// App version reported in the `ipc.hello` handshake.
    fn app_version(&self) -> String {
        String::from("unknown")
    }
}

fn parse_link(url: &str) -> ControlResult<DeepLink> {
    DeepLink::parse(url).map_err(|e| ControlError::new(ErrorKind::InvalidParams, e.to_string()))
}

/// Validates a request and calls the matching [`ControlApi`] method.
///
/// Used by [`crate::IpcServer`]; the app can also call it for requests that arrive through
/// another channel (e.g. Tauri's single-instance plugin), so all paths share one behaviour.
pub fn dispatch(api: &dyn ControlApi, req: ControlRequest) -> Result<ControlResponse, ControlError> {
    req.validate()?;
    let status = ControlResponse::Status;
    let ok = |()| ControlResponse::Ok;
    match req {
        ControlRequest::Hello { version } if version == PROTOCOL_VERSION => {
            Ok(ControlResponse::Hello { version: PROTOCOL_VERSION, app_version: api.app_version() })
        }
        ControlRequest::Hello { version } => Err(ControlError::new(
            ErrorKind::VersionMismatch,
            format!("protocol version {version} is not supported (app speaks {PROTOCOL_VERSION})"),
        )),
        ControlRequest::Toggle => api.toggle().map(status),
        ControlRequest::Start { mode } => api.start(mode).map(status),
        ControlRequest::Stop => api.stop().map(status),
        ControlRequest::Cancel => api.cancel().map(status),
        ControlRequest::Status => api.status().map(status),
        ControlRequest::Show => api.show().map(ok),
        ControlRequest::Quit => api.quit().map(ok),
        ControlRequest::Open { url } => api.open(parse_link(&url)?).map(ok),
        ControlRequest::Transcribe { path, language, headless } => {
            api.transcribe(&path, language.as_deref(), headless).map(ControlResponse::Transcript)
        }
        ControlRequest::Export { id, format, out } => {
            api.export(id, format, out.as_deref()).map(ControlResponse::Exported)
        }
        ControlRequest::Search { query, limit } => {
            api.search(&query, limit).map(|hits| ControlResponse::SearchResults { hits })
        }
        ControlRequest::Forward { argv, cwd } => api.forward(argv, cwd).map(ok),
        ControlRequest::Speak(req) => api.speak(req).map(ok),
    }
}

/// Test double for [`ControlApi`]: records calls and keeps a tiny session state.
#[cfg(any(test, feature = "fake"))]
pub mod fake {
    use std::sync::Mutex;

    use super::*;
    use crate::protocol::{ItemKind, SessionState};

    /// Fake app. `calls` lists the method names (and link routes) in call order.
    #[derive(Default)]
    pub struct FakeApi {
        /// Recorded calls.
        pub calls: Mutex<Vec<String>>,
        /// Current session mode (`None` = idle).
        pub session: Mutex<Option<RecordMode>>,
    }

    impl FakeApi {
        fn log(&self, s: impl Into<String>) {
            self.calls.lock().unwrap().push(s.into());
        }

        fn snapshot(&self) -> StatusInfo {
            match *self.session.lock().unwrap() {
                None => StatusInfo::idle(),
                Some(mode) => StatusInfo {
                    state: SessionState::Recording,
                    mode: Some(mode),
                    session_id: None,
                    elapsed_ms: Some(0),
                },
            }
        }

        /// Copy of the recorded calls.
        pub fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl ControlApi for FakeApi {
        fn toggle(&self) -> ControlResult<StatusInfo> {
            self.log("toggle");
            {
                let mut s = self.session.lock().unwrap();
                *s = if s.is_some() { None } else { Some(RecordMode::Dictation) };
            }
            Ok(self.snapshot())
        }
        fn start(&self, mode: RecordMode) -> ControlResult<StatusInfo> {
            self.log(format!("start:{mode}"));
            {
                let mut s = self.session.lock().unwrap();
                if s.is_some() {
                    return Err(ControlError::busy("a recording is already running"));
                }
                *s = Some(mode);
            }
            Ok(self.snapshot())
        }
        fn stop(&self) -> ControlResult<StatusInfo> {
            self.log("stop");
            *self.session.lock().unwrap() = None;
            Ok(self.snapshot())
        }
        fn cancel(&self) -> ControlResult<StatusInfo> {
            self.log("cancel");
            *self.session.lock().unwrap() = None;
            Ok(self.snapshot())
        }
        fn status(&self) -> ControlResult<StatusInfo> {
            self.log("status");
            Ok(self.snapshot())
        }
        fn show(&self) -> ControlResult<()> {
            self.log("show");
            Ok(())
        }
        fn quit(&self) -> ControlResult<()> {
            self.log("quit");
            Ok(())
        }
        fn open(&self, link: DeepLink) -> ControlResult<()> {
            self.log(format!("open:{}", link.route()));
            Ok(())
        }
        fn transcribe(
            &self,
            path: &Path,
            language: Option<&str>,
            _headless: bool,
        ) -> ControlResult<Transcription> {
            self.log("transcribe");
            if path.file_name().is_some_and(|n| n == "panic.wav") {
                panic!("engine crashed");
            }
            Ok(Transcription {
                text: format!("text of {}", path.file_name().unwrap_or_default().to_string_lossy()),
                language: language.map(str::to_owned),
            })
        }
        fn search(&self, query: &str, limit: u32) -> ControlResult<Vec<SearchHit>> {
            self.log("search");
            if query == "secret" {
                return Err(ControlError::new(ErrorKind::Disabled, "content access is off"));
            }
            Ok((0..limit.min(2))
                .map(|i| SearchHit {
                    id: Uuid::from_u128(u128::from(i) + 1),
                    kind: ItemKind::Meeting,
                    title: Some(format!("Meeting {i}")),
                    snippet: format!("…{query}…"),
                    created_at_ms: 0,
                })
                .collect())
        }
        fn speak(&self, req: SpeakRequest) -> ControlResult<()> {
            self.log(format!("speak:{}:{}", req.agent.as_deref().unwrap_or("-"), req.listen));
            Ok(())
        }
        fn app_version(&self) -> String {
            "9.9.9".into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeApi;
    use super::*;

    #[test]
    fn dispatch_maps_requests() {
        let api = FakeApi::default();
        let r = dispatch(&api, ControlRequest::Start { mode: RecordMode::Meeting }).unwrap();
        assert!(matches!(r, ControlResponse::Status(s) if s.mode == Some(RecordMode::Meeting)));
        let e = dispatch(&api, ControlRequest::Start { mode: RecordMode::Dictation }).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Busy);
        assert_eq!(dispatch(&api, ControlRequest::Show).unwrap(), ControlResponse::Ok);
        let e =
            dispatch(&api, ControlRequest::Export { id: Uuid::nil(), format: ExportFormat::Md, out: None })
                .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Unsupported);
        assert_eq!(api.calls(), ["start:meeting", "start:dictation", "show"]);
    }

    #[test]
    fn dispatch_validates_links_before_calling_the_app() {
        let api = FakeApi::default();
        let e = dispatch(&api, ControlRequest::Open { url: "file:///etc/passwd".into() }).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidParams);
        assert!(!e.message.contains("passwd"));
        dispatch(&api, ControlRequest::Open { url: "dint://record/start?mode=meeting".into() }).unwrap();
        assert_eq!(api.calls(), ["open:record/start"]);
    }

    #[test]
    fn hello_checks_version() {
        let api = FakeApi::default();
        assert_eq!(
            dispatch(&api, ControlRequest::Hello { version: PROTOCOL_VERSION }).unwrap(),
            ControlResponse::Hello { version: PROTOCOL_VERSION, app_version: "9.9.9".into() }
        );
        let e = dispatch(&api, ControlRequest::Hello { version: 99 }).unwrap_err();
        assert_eq!(e.kind, ErrorKind::VersionMismatch);
    }

    #[test]
    fn forward_default_routes_links_or_shows() {
        let api = FakeApi::default();
        dispatch(&api, ControlRequest::Forward { argv: vec!["--flag".into()], cwd: None }).unwrap();
        dispatch(
            &api,
            ControlRequest::Forward { argv: vec!["--x".into(), "DINT://record/stop".into()], cwd: None },
        )
        .unwrap();
        let e = dispatch(&api, ControlRequest::Forward { argv: vec!["dint://nope".into()], cwd: None })
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidParams);
        assert_eq!(api.calls(), ["show", "open:record/stop"]);
    }

    #[test]
    fn dispatch_speak() {
        let api = FakeApi::default();
        let req = |agent: Option<&str>, listen: bool| {
            ControlRequest::Speak(SpeakRequest {
                text: "Done.".into(),
                agent: agent.map(str::to_owned),
                listen,
                target_app: None,
            })
        };
        assert_eq!(dispatch(&api, req(Some("codex"), true)).unwrap(), ControlResponse::Ok);
        assert_eq!(dispatch(&api, req(None, false)).unwrap(), ControlResponse::Ok);
        let e = dispatch(&api, req(Some("Bad Agent"), false)).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidParams);
        assert_eq!(api.calls(), ["speak:codex:true", "speak:-:false"]);
    }

    #[test]
    fn speak_is_unsupported_by_default() {
        struct Minimal;
        impl ControlApi for Minimal {
            fn toggle(&self) -> ControlResult<StatusInfo> {
                unreachable!()
            }
            fn start(&self, _: RecordMode) -> ControlResult<StatusInfo> {
                unreachable!()
            }
            fn stop(&self) -> ControlResult<StatusInfo> {
                unreachable!()
            }
            fn cancel(&self) -> ControlResult<StatusInfo> {
                unreachable!()
            }
            fn status(&self) -> ControlResult<StatusInfo> {
                unreachable!()
            }
            fn show(&self) -> ControlResult<()> {
                unreachable!()
            }
            fn quit(&self) -> ControlResult<()> {
                unreachable!()
            }
            fn open(&self, _: DeepLink) -> ControlResult<()> {
                unreachable!()
            }
        }
        let req = SpeakRequest { text: "x".into(), agent: None, listen: false, target_app: None };
        let e = dispatch(&Minimal, ControlRequest::Speak(req)).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Unsupported);
    }

    #[test]
    fn invalid_params_do_not_reach_the_app() {
        let api = FakeApi::default();
        let e = dispatch(&api, ControlRequest::Search { query: String::new(), limit: 1 }).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidParams);
        assert!(api.calls().is_empty());
    }
}
