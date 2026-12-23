//! Command-line interface that controls the running app (docs/plan/04-tauri-ops.md, CLI).
//!
//! ```text
//! dint toggle | start [--meeting] | stop | cancel | show | quit
//! dint status [--json]
//! dint open <dint://…>
//! dint transcribe <file> [--language nl] [--headless]
//! dint export <id> [--format md|txt|srt|vtt|json] [--out FILE]
//! dint search <query> [--limit 20] [--json]
//! dint speak [TEXT]... [--stdin] [--listen] [--agent NAME] [--target-app ID]
//! ```
//!
//! `speak` is meant for coding-agent hooks: it asks the app to read a line aloud and, with
//! `--listen`, to record a spoken reply and type it into the terminal (`--target-app`, by
//! default the app that started the hook, from `__CFBundleIdentifier` on macOS).
//!
//! Exit codes: 0 ok · 1 other error · 2 usage error · 3 Dint Voice is not running ·
//! 4 permission missing · 5 busy · 6 disabled in settings.
//! Errors go to stderr and never contain transcript text.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use serde_json::json;
use uuid::Uuid;

use crate::client::{DEFAULT_TIMEOUT, IpcClient, IpcError};
use crate::protocol::{
    ControlRequest, ControlResponse, DEFAULT_SEARCH_LIMIT, ErrorKind, ExportFormat, ItemKind,
    MAX_SEARCH_LIMIT, MAX_SPEAK_CHARS, RecordMode, SpeakRequest, is_app_id,
};

/// Version of the `--json` output format (`"v"` field).
pub const JSON_OUTPUT_VERSION: u32 = 1;
/// Most bytes `dint speak --stdin` reads; the text is then cut to [`MAX_SPEAK_CHARS`].
pub const MAX_STDIN_BYTES: usize = 64 * 1024;
/// Environment variable macOS sets to the bundle id of the app that started the process.
const BUNDLE_ID_ENV: &str = "__CFBundleIdentifier";

/// Process exit codes.
pub mod exit {
    /// Success.
    pub const OK: i32 = 0;
    /// Any other failure.
    pub const ERROR: i32 = 1;
    /// Invalid arguments.
    pub const USAGE: i32 = 2;
    /// No running instance.
    pub const NOT_RUNNING: i32 = 3;
    /// An OS permission is missing.
    pub const PERMISSION: i32 = 4;
    /// Busy (a recording is already running).
    pub const BUSY: i32 = 5;
    /// Disabled in the settings.
    pub const DISABLED: i32 = 6;
}

/// `dint`: control the running Dint Voice app.
#[derive(Debug, Clone, PartialEq, Eq, Parser)]
#[command(name = "dint", version, about = "Control the running Dint Voice app", propagate_version = true)]
pub struct Cli {
    /// Data directory of the instance to talk to.
    #[arg(long, global = true, env = "DINT_VOICE_DATA_DIR", value_name = "DIR")]
    pub data_dir: Option<PathBuf>,
    /// Command.
    #[command(subcommand)]
    pub command: Command,
}

/// CLI subcommands.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum Command {
    /// Start dictation, or stop the running session.
    Toggle,
    /// Start a recording.
    Start {
        /// Record a meeting instead of a dictation.
        #[arg(long)]
        meeting: bool,
    },
    /// Stop the running session.
    Stop,
    /// Discard the running session.
    Cancel,
    /// Show the current state.
    Status(JsonFlag),
    /// Bring the main window to the front.
    Show,
    /// Quit the app.
    Quit,
    /// Open a dint:// link in the app.
    Open {
        /// The link.
        url: String,
    },
    /// Transcribe an audio file.
    Transcribe {
        /// Audio file.
        file: PathBuf,
        /// Language (e.g. `nl`, `en`).
        #[arg(long, short)]
        language: Option<String>,
        /// Do not show the app or store the result in the history.
        #[arg(long)]
        headless: bool,
    },
    /// Export a meeting or dictation.
    Export {
        /// Meeting or dictation id.
        id: Uuid,
        /// Output format.
        #[arg(long, short, value_enum, default_value = "md")]
        format: ExportFormat,
        /// Write to this file instead of stdout.
        #[arg(long, short)]
        out: Option<PathBuf>,
    },
    /// Search dictations and meetings.
    Search {
        /// Search query.
        query: String,
        /// Maximum number of results.
        #[arg(long, default_value_t = DEFAULT_SEARCH_LIMIT,
              value_parser = clap::value_parser!(u32).range(1..=i64::from(MAX_SEARCH_LIMIT)))]
        limit: u32,
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
    },
    /// Read a line aloud (for coding-agent hooks), optionally listening for a spoken reply.
    Speak {
        /// Text to speak (joined with spaces).
        #[arg(conflicts_with = "stdin")]
        text: Vec<String>,
        /// Read the text from stdin instead.
        #[arg(long)]
        stdin: bool,
        /// Afterwards, record a reply and type it into the target app.
        #[arg(long)]
        listen: bool,
        /// Name of the agent harness (`claude-code`, `codex`, `pi`, ...).
        #[arg(long, value_name = "NAME")]
        agent: Option<String>,
        /// Bundle id of the app to type the reply into (default with --listen: the app that
        /// started this process, from `__CFBundleIdentifier`).
        #[arg(long, value_name = "ID")]
        target_app: Option<String>,
    },
}

/// `--json` flag.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct JsonFlag {
    /// Machine-readable output.
    #[arg(long)]
    pub json: bool,
}

impl Command {
    /// Reads what the command needs from outside the arguments and checks it, so that
    /// [`Command::to_request`] stays pure: for `speak`, the text from `stdin` (with
    /// `--stdin`) and the target app from `env` (with `--listen`). Other commands are
    /// returned unchanged. An error is a usage error (message without the text).
    pub fn resolve(self, stdin: impl Read, env: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let Self::Speak { text, stdin: from_stdin, listen, agent, target_app } = self else {
            return Ok(self);
        };
        let text = if from_stdin {
            let mut buf = Vec::new();
            stdin
                .take(MAX_STDIN_BYTES as u64)
                .read_to_end(&mut buf)
                .map_err(|e| format!("could not read stdin: {e}"))?;
            truncate_chars(String::from_utf8_lossy(&buf).trim(), MAX_SPEAK_CHARS).to_owned()
        } else {
            text.join(" ").trim().to_owned()
        };
        if text.is_empty() {
            return Err("nothing to speak: pass the text as arguments or use --stdin".into());
        }
        let target_app =
            target_app.or_else(|| listen.then(|| env(BUNDLE_ID_ENV)).flatten().filter(|id| is_app_id(id)));
        let req = SpeakRequest { text, agent, listen, target_app };
        req.validate().map_err(|e| e.message)?;
        let SpeakRequest { text, agent, listen, target_app } = req;
        Ok(Self::Speak { text: vec![text], stdin: false, listen, agent, target_app })
    }

    /// The request for this command. Relative paths are resolved against `cwd`.
    pub fn to_request(&self, cwd: &Path) -> ControlRequest {
        let abs = |p: &Path| if p.is_absolute() { p.to_path_buf() } else { cwd.join(p) };
        match self {
            Self::Toggle => ControlRequest::Toggle,
            Self::Start { meeting } => ControlRequest::Start {
                mode: if *meeting { RecordMode::Meeting } else { RecordMode::Dictation },
            },
            Self::Stop => ControlRequest::Stop,
            Self::Cancel => ControlRequest::Cancel,
            Self::Status(_) => ControlRequest::Status,
            Self::Show => ControlRequest::Show,
            Self::Quit => ControlRequest::Quit,
            Self::Open { url } => ControlRequest::Open { url: url.clone() },
            Self::Transcribe { file, language, headless } => ControlRequest::Transcribe {
                path: abs(file),
                language: language.clone(),
                headless: *headless,
            },
            Self::Export { id, format, out } => {
                ControlRequest::Export { id: *id, format: *format, out: out.as_deref().map(abs) }
            }
            Self::Search { query, limit, .. } => {
                ControlRequest::Search { query: query.clone(), limit: *limit }
            }
            Self::Speak { text, listen, agent, target_app, .. } => ControlRequest::Speak(SpeakRequest {
                text: text.join(" "),
                agent: agent.clone(),
                listen: *listen,
                target_app: target_app.clone(),
            }),
        }
    }

    /// How long to wait for the app.
    pub fn timeout(&self) -> Duration {
        match self {
            Self::Transcribe { .. } => Duration::from_secs(6 * 3600),
            Self::Export { .. } | Self::Search { .. } => Duration::from_secs(120),
            _ => DEFAULT_TIMEOUT,
        }
    }

    fn json(&self) -> bool {
        matches!(self, Self::Status(JsonFlag { json: true }) | Self::Search { json: true, .. })
    }
}

/// Something that can send a request to the app; implemented by [`IpcClient`] and by fakes.
pub trait ControlClient {
    /// Sends one request.
    fn call(&self, req: ControlRequest, timeout: Duration) -> Result<ControlResponse, IpcError>;
}

impl ControlClient for IpcClient {
    fn call(&self, req: ControlRequest, timeout: Duration) -> Result<ControlResponse, IpcError> {
        IpcClient::call(self, req, timeout)
    }
}

/// The first `max` characters of `s` (cut at a char boundary).
fn truncate_chars(s: &str, max: usize) -> &str {
    s.char_indices().nth(max).map_or(s, |(i, _)| &s[..i])
}

/// Exit code for an error.
pub fn exit_code(err: &IpcError) -> i32 {
    match err {
        IpcError::NotRunning => exit::NOT_RUNNING,
        IpcError::Remote(e) => match e.kind {
            ErrorKind::PermissionDenied | ErrorKind::Unauthorized => exit::PERMISSION,
            ErrorKind::Busy => exit::BUSY,
            ErrorKind::Disabled => exit::DISABLED,
            ErrorKind::InvalidParams => exit::USAGE,
            _ => exit::ERROR,
        },
        _ => exit::ERROR,
    }
}

/// Parses `args` (including the program name), sends the request with `client` and prints
/// the result to stdout / stderr. Returns the process exit code.
pub fn run_cli<I, T>(args: I, client: &dyn ControlClient) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let stdout = io::stdout();
    let stderr = io::stderr();
    run_cli_with(args, client, &mut stdout.lock(), &mut stderr.lock())
}

/// [`run_cli`] with explicit output streams (for tests and embedding).
pub fn run_cli_with<I, T>(
    args: I,
    client: &dyn ControlClient,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let env = |k: &str| std::env::var(k).ok();
    run_cli_with_io(args, client, &mut io::stdin().lock(), &env, out, err)
}

/// [`run_cli_with`] with explicit stdin and environment (read by [`Command::resolve`]).
pub fn run_cli_with_io<I, T>(
    args: I,
    client: &dyn ControlClient,
    stdin: &mut dyn Read,
    env: &dyn Fn(&str) -> Option<String>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let cli = match parse(args, out, err) {
        Ok(cli) => cli,
        Err(code) => return code,
    };
    match resolve(cli.command, stdin, env, err) {
        Ok(command) => execute(&command, client, out, err),
        Err(code) => code,
    }
}

/// [`Command::resolve`], printing a usage error.
fn resolve(
    command: Command,
    stdin: &mut dyn Read,
    env: &dyn Fn(&str) -> Option<String>,
    err: &mut dyn Write,
) -> Result<Command, i32> {
    command.resolve(stdin, env).map_err(|e| {
        let _ = writeln!(err, "error: {e}");
        exit::USAGE
    })
}

/// Parses arguments; on `--help` / `--version` / usage errors prints and returns the exit code.
pub fn parse<I, T>(args: I, out: &mut dyn Write, err: &mut dyn Write) -> Result<Cli, i32>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    Cli::try_parse_from(args).map_err(|e| {
        let text = e.render().ansi().to_string();
        if e.use_stderr() {
            let _ = write!(err, "{text}");
            exit::USAGE
        } else {
            let _ = write!(out, "{text}");
            exit::OK
        }
    })
}

/// Sends the command and prints the result. Returns the exit code.
pub fn execute(
    command: &Command,
    client: &dyn ControlClient,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let cwd = std::env::current_dir().unwrap_or_default();
    let request = command.to_request(&cwd);
    let method = request.method();
    let response = match client.call(request, command.timeout()) {
        Ok(r) => r,
        Err(e) => {
            let code = exit_code(&e);
            // An older app does not know a newer method.
            let e = match e {
                IpcError::Remote(r) if r.kind == ErrorKind::MethodNotFound => {
                    IpcError::Remote(crate::protocol::ControlError::new(
                        r.kind,
                        format!("this Dint Voice version does not support `{method}`; update the app"),
                    ))
                }
                e => e,
            };
            if command.json() {
                let kind = e.remote_kind();
                let _ = writeln!(
                    err,
                    "{}",
                    json!({ "v": JSON_OUTPUT_VERSION, "ok": false, "error": e.to_string(), "kind": kind })
                );
            } else {
                let _ = writeln!(err, "{e}");
            }
            return code;
        }
    };
    match print_response(command, &response, out) {
        Ok(()) => exit::OK,
        Err(e) => {
            let _ = writeln!(err, "could not write output: {e}");
            exit::ERROR
        }
    }
}

fn print_response(command: &Command, response: &ControlResponse, out: &mut dyn Write) -> io::Result<()> {
    let json = command.json();
    match response {
        ControlResponse::Status(status) if json => {
            let mut v = serde_json::to_value(status).unwrap_or_default();
            v["v"] = json!(JSON_OUTPUT_VERSION);
            writeln!(out, "{v}")
        }
        ControlResponse::Status(status) => writeln!(out, "{}", status.human()),
        ControlResponse::Ok | ControlResponse::Hello { .. } => Ok(()),
        ControlResponse::Transcript(t) => {
            write!(out, "{}", t.text)?;
            if !t.text.ends_with('\n') {
                writeln!(out)?;
            }
            Ok(())
        }
        ControlResponse::Exported(e) => {
            if let Some(content) = &e.content {
                write!(out, "{content}")?;
            }
            if let Some(path) = &e.path {
                writeln!(out, "Exported to {}", path.display())?;
            }
            Ok(())
        }
        ControlResponse::SearchResults { hits } if json => {
            writeln!(out, "{}", json!({ "v": JSON_OUTPUT_VERSION, "hits": hits }))
        }
        ControlResponse::SearchResults { hits } => {
            if hits.is_empty() {
                return writeln!(out, "No results");
            }
            for hit in hits {
                let kind = match hit.kind {
                    ItemKind::Meeting => "meeting",
                    ItemKind::Dictation => "dictation",
                };
                let title = hit.title.as_deref().unwrap_or("");
                let snippet = hit.snippet.replace(['\n', '\r'], " ");
                writeln!(out, "{}  {kind:<9}  {title}  {snippet}", hit.id)?;
            }
            Ok(())
        }
    }
}

/// The platform data directory (same rules as `dint-store`): `DINT_VOICE_DATA_DIR`, else
/// macOS `~/Library/Application Support/io.dint.voice`, Windows `%APPDATA%\Dint\Voice`,
/// Linux `$XDG_DATA_HOME/dint-voice`.
pub fn default_data_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("DINT_VOICE_DATA_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let base = directories::BaseDirs::new()?;
    Some(if cfg!(target_os = "macos") {
        base.data_dir().join(dint_core::variant::APP_ID)
    } else if cfg!(windows) {
        base.data_dir().join("Dint").join(if dint_core::variant::IS_DEV { "Voice Dev" } else { "Voice" })
    } else {
        base.data_dir().join(dint_core::variant::SLUG)
    })
}

/// Entry point of the `dint` binary: parse, connect to the instance of the data directory,
/// run. Returns the exit code.
pub fn main_with_args<I, T>(args: I) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let stdout = io::stdout();
    let stderr = io::stderr();
    let (mut out, mut err) = (stdout.lock(), stderr.lock());
    let cli = match parse(args, &mut out, &mut err) {
        Ok(cli) => cli,
        Err(code) => return code,
    };
    let Some(data_dir) = cli.data_dir.clone().or_else(default_data_dir) else {
        let _ = writeln!(err, "could not determine the data directory; use --data-dir");
        return exit::ERROR;
    };
    let env = |k: &str| std::env::var(k).ok();
    let command = match resolve(cli.command, &mut io::stdin().lock(), &env, &mut err) {
        Ok(command) => command,
        Err(code) => return code,
    };
    let client = IpcClient::for_data_dir(&data_dir);
    execute(&command, &client, &mut out, &mut err)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::protocol::{
        ControlError, ExportOutcome, MAX_SPEAK_CHARS, SearchHit, SessionState, SpeakRequest, StatusInfo,
        Transcription,
    };

    /// Records requests and replays a canned answer.
    struct FakeClient {
        answer: RefCell<Option<Result<ControlResponse, IpcError>>>,
        seen: RefCell<Vec<(ControlRequest, Duration)>>,
    }

    impl FakeClient {
        fn new(answer: Result<ControlResponse, IpcError>) -> Self {
            Self { answer: RefCell::new(Some(answer)), seen: RefCell::default() }
        }
    }

    impl ControlClient for FakeClient {
        fn call(&self, req: ControlRequest, timeout: Duration) -> Result<ControlResponse, IpcError> {
            self.seen.borrow_mut().push((req, timeout));
            self.answer.borrow_mut().take().expect("one call")
        }
    }

    fn run(
        args: &[&str],
        answer: Result<ControlResponse, IpcError>,
    ) -> (i32, String, String, Vec<ControlRequest>) {
        let client = FakeClient::new(answer);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut argv = vec!["dint"];
        argv.extend_from_slice(args);
        let code = run_cli_with(argv, &client, &mut out, &mut err);
        let seen = client.seen.into_inner().into_iter().map(|(r, _)| r).collect();
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap(), seen)
    }

    fn req(args: &[&str]) -> ControlRequest {
        let mut argv = vec!["dint"];
        argv.extend_from_slice(args);
        Cli::try_parse_from(argv).unwrap().command.to_request(Path::new("/work"))
    }

    fn recording() -> ControlResponse {
        ControlResponse::Status(StatusInfo {
            state: SessionState::Recording,
            mode: Some(RecordMode::Meeting),
            session_id: None,
            elapsed_ms: Some(5_000),
        })
    }

    #[test]
    fn argument_mapping() {
        assert_eq!(req(&["toggle"]), ControlRequest::Toggle);
        assert_eq!(req(&["start"]), ControlRequest::Start { mode: RecordMode::Dictation });
        assert_eq!(req(&["start", "--meeting"]), ControlRequest::Start { mode: RecordMode::Meeting });
        assert_eq!(req(&["stop"]), ControlRequest::Stop);
        assert_eq!(req(&["cancel"]), ControlRequest::Cancel);
        assert_eq!(req(&["status", "--json"]), ControlRequest::Status);
        assert_eq!(req(&["show"]), ControlRequest::Show);
        assert_eq!(req(&["quit"]), ControlRequest::Quit);
        assert_eq!(
            req(&["open", "dint://record/stop"]),
            ControlRequest::Open { url: "dint://record/stop".into() }
        );
        assert_eq!(
            req(&["transcribe", "a.m4a", "--language", "nl", "--headless"]),
            ControlRequest::Transcribe {
                path: Path::new("/work").join("a.m4a"),
                language: Some("nl".into()),
                headless: true
            }
        );
        let id = Uuid::now_v7();
        assert_eq!(
            req(&["export", &id.to_string()]),
            ControlRequest::Export { id, format: ExportFormat::Md, out: None }
        );
        assert_eq!(
            req(&["export", &id.to_string(), "--format", "srt", "--out", "x.srt"]),
            ControlRequest::Export {
                id,
                format: ExportFormat::Srt,
                out: Some(Path::new("/work").join("x.srt"))
            }
        );
        assert_eq!(
            req(&["search", "standup notes"]),
            ControlRequest::Search { query: "standup notes".into(), limit: DEFAULT_SEARCH_LIMIT }
        );
        assert_eq!(
            req(&["search", "x", "--limit", "3", "--json"]),
            ControlRequest::Search { query: "x".into(), limit: 3 }
        );
    }

    #[test]
    fn data_dir_flag() {
        let cli = Cli::try_parse_from(["dint", "status", "--data-dir", "/tmp/dv"]).unwrap();
        assert_eq!(cli.data_dir.as_deref(), Some(Path::new("/tmp/dv")));
    }

    #[test]
    fn usage_errors_exit_2_without_calling() {
        for args in [
            &[][..],
            &["frobnicate"],
            &["start", "--mode"],
            &["export", "not-a-uuid"],
            &["export", "0190a5a0-0000-7000-8000-000000000000", "--format", "docx"],
            &["search", "x", "--limit", "0"],
            &["search", "x", "--limit", "100000"],
            &["transcribe"],
        ] {
            let (code, _, err, seen) = run(args, Ok(ControlResponse::Ok));
            assert_eq!(code, exit::USAGE, "{args:?}");
            assert!(!err.is_empty());
            assert!(seen.is_empty());
        }
    }

    #[test]
    fn help_goes_to_stdout_with_exit_0() {
        let (code, out, _, seen) = run(&["--help"], Ok(ControlResponse::Ok));
        assert_eq!(code, exit::OK);
        assert!(out.contains("toggle"));
        assert!(seen.is_empty());
    }

    #[test]
    fn not_running() {
        let (code, out, err, _) = run(&["toggle"], Err(IpcError::NotRunning));
        assert_eq!(code, exit::NOT_RUNNING);
        assert!(out.is_empty());
        assert_eq!(err.trim(), "Dint Voice is not running");
    }

    #[test]
    fn remote_errors_map_to_exit_codes() {
        let cases = [
            (ErrorKind::Busy, exit::BUSY),
            (ErrorKind::Disabled, exit::DISABLED),
            (ErrorKind::PermissionDenied, exit::PERMISSION),
            (ErrorKind::InvalidParams, exit::USAGE),
            (ErrorKind::Internal, exit::ERROR),
        ];
        for (kind, want) in cases {
            let (code, _, err, _) = run(&["start"], Err(ControlError::new(kind, "nope").into()));
            assert_eq!(code, want, "{kind:?}");
            assert_eq!(err.trim(), "nope");
        }
        assert_eq!(exit_code(&IpcError::Timeout), exit::ERROR);
    }

    #[test]
    fn status_output() {
        let (code, out, _, _) = run(&["status"], Ok(recording()));
        assert_eq!(code, 0);
        assert_eq!(out, "Recording meeting (00:05)\n");
        let (_, out, _, _) = run(&["status", "--json"], Ok(recording()));
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["v"], 1);
        assert_eq!(v["state"], "recording");
        assert_eq!(v["mode"], "meeting");
        let (_, _, err, _) = run(&["status", "--json"], Err(IpcError::NotRunning));
        let v: serde_json::Value = serde_json::from_str(&err).unwrap();
        assert_eq!(v["ok"], false);
    }

    #[test]
    fn content_outputs() {
        let (_, out, _, _) = run(
            &["transcribe", "/a.wav"],
            Ok(ControlResponse::Transcript(Transcription { text: "hallo".into(), language: None })),
        );
        assert_eq!(out, "hallo\n");
        let id = Uuid::now_v7().to_string();
        let (_, out, _, _) = run(
            &["export", &id],
            Ok(ControlResponse::Exported(ExportOutcome { path: None, content: Some("# T\n".into()) })),
        );
        assert_eq!(out, "# T\n");
        let (_, out, _, _) = run(
            &["export", &id, "--out", "/x.md"],
            Ok(ControlResponse::Exported(ExportOutcome { path: Some("/x.md".into()), content: None })),
        );
        assert_eq!(out, "Exported to /x.md\n");
        let hit = SearchHit {
            id: Uuid::nil(),
            kind: ItemKind::Dictation,
            title: None,
            snippet: "a\nb".into(),
            created_at_ms: 0,
        };
        let (_, out, _, _) =
            run(&["search", "a"], Ok(ControlResponse::SearchResults { hits: vec![hit.clone()] }));
        assert!(out.contains("dictation") && out.contains("a b"), "{out}");
        let (_, out, _, _) = run(&["search", "a"], Ok(ControlResponse::SearchResults { hits: vec![] }));
        assert_eq!(out, "No results\n");
        let (_, out, _, _) =
            run(&["search", "a", "--json"], Ok(ControlResponse::SearchResults { hits: vec![hit] }));
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["v"], 1);
        assert_eq!(v["hits"][0]["kind"], "dictation");
    }

    #[test]
    fn quiet_commands_print_nothing() {
        for cmd in ["show", "quit", "stop"] {
            let answer =
                if cmd == "stop" { ControlResponse::Status(StatusInfo::idle()) } else { ControlResponse::Ok };
            let (code, out, err, _) = run(&[cmd], Ok(answer));
            assert_eq!(code, 0);
            assert!(err.is_empty());
            if cmd != "stop" {
                assert!(out.is_empty());
            }
        }
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    /// Parses and resolves `dint speak …` with the given stdin and environment.
    fn speak_req(
        args: &[&str],
        stdin: &[u8],
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<ControlRequest, String> {
        let mut argv = vec!["dint", "speak"];
        argv.extend_from_slice(args);
        let cmd = Cli::try_parse_from(argv).unwrap().command.resolve(stdin, env)?;
        Ok(cmd.to_request(Path::new("/work")))
    }

    fn spoken(text: &str) -> SpeakRequest {
        SpeakRequest { text: text.into(), agent: None, listen: false, target_app: None }
    }

    #[test]
    fn speak_arguments() {
        assert_eq!(
            speak_req(&["hello", "world", "--listen", "--agent", "codex"], b"", no_env).unwrap(),
            ControlRequest::Speak(SpeakRequest {
                agent: Some("codex".into()),
                listen: true,
                ..spoken("hello world")
            })
        );
        assert_eq!(
            speak_req(&["Klaar.", "--target-app", "com.googlecode.iterm2"], b"", no_env).unwrap(),
            ControlRequest::Speak(SpeakRequest {
                target_app: Some("com.googlecode.iterm2".into()),
                ..spoken("Klaar.")
            })
        );
        // Arguments alone never read stdin.
        assert_eq!(speak_req(&["hi"], b"ignored", no_env).unwrap(), ControlRequest::Speak(spoken("hi")));
    }

    #[test]
    fn speak_reads_stdin() {
        assert_eq!(
            speak_req(&["--stdin", "--agent", "claude-code"], b"  Tests are green.\n", no_env).unwrap(),
            ControlRequest::Speak(SpeakRequest {
                agent: Some("claude-code".into()),
                ..spoken("Tests are green.")
            })
        );
        // Long input is cut to MAX_SPEAK_CHARS characters at a char boundary.
        let long = "é".repeat(MAX_STDIN_BYTES);
        let ControlRequest::Speak(req) = speak_req(&["--stdin"], long.as_bytes(), no_env).unwrap() else {
            panic!()
        };
        assert_eq!(req.text.chars().count(), MAX_SPEAK_CHARS);
        assert!(req.text.chars().all(|c| c == 'é'));
        assert!(req.validate().is_ok());
    }

    #[test]
    fn speak_listen_fills_target_app_from_env() {
        let env = |k: &str| (k == "__CFBundleIdentifier").then(|| "com.apple.Terminal".to_owned());
        let target = |args: &[&str], env: &dyn Fn(&str) -> Option<String>| match speak_req(args, b"", env) {
            Ok(ControlRequest::Speak(r)) => r.target_app,
            other => panic!("{other:?}"),
        };
        assert_eq!(target(&["x", "--listen"], &env).as_deref(), Some("com.apple.Terminal"));
        // Not without --listen, and an explicit --target-app wins.
        assert_eq!(target(&["x"], &env), None);
        assert_eq!(
            target(&["x", "--listen", "--target-app", "dev.zed.Zed"], &env).as_deref(),
            Some("dev.zed.Zed")
        );
        // Invalid or missing values are ignored.
        assert_eq!(target(&["x", "--listen"], &|_| Some("bad value".into())), None);
        assert_eq!(target(&["x", "--listen"], &|_| Some(String::new())), None);
        assert_eq!(target(&["x", "--listen"], &no_env), None);
    }

    #[test]
    fn speak_usage_errors_exit_2_without_calling() {
        for (args, stdin) in [
            (&["speak"][..], &b""[..]),
            (&["speak", "  "], b""),
            (&["speak", "--stdin"], b" \n "),
            (&["speak", "--stdin", "text"], b"x"),
            (&["speak", "x", "--agent", "Bad Agent"], b""),
            (&["speak", "x", "--target-app", "a b"], b""),
            (&["speak", &"x".repeat(MAX_SPEAK_CHARS + 1)], b""),
        ] {
            let client = FakeClient::new(Ok(ControlResponse::Ok));
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let mut argv = vec!["dint"];
            argv.extend_from_slice(args);
            let code = run_cli_with_io(argv, &client, &mut &stdin[..], &no_env, &mut out, &mut err);
            assert_eq!(code, exit::USAGE, "{args:?}");
            assert!(!err.is_empty(), "{args:?}");
            assert!(client.seen.borrow().is_empty(), "{args:?}");
        }
    }

    #[test]
    fn speak_runs_quietly() {
        let (code, out, err, seen) = run(&["speak", "hi"], Ok(ControlResponse::Ok));
        assert_eq!((code, out.as_str(), err.as_str()), (0, "", ""));
        assert_eq!(seen, [ControlRequest::Speak(spoken("hi"))]);
    }

    #[test]
    fn speak_on_an_older_app_says_update() {
        let old = ControlError::new(ErrorKind::MethodNotFound, "unknown method");
        let (code, _, err, _) = run(&["speak", "hi"], Err(old.into()));
        assert_eq!(code, exit::ERROR);
        assert_eq!(err.trim(), "this Dint Voice version does not support `speak`; update the app");
    }

    #[test]
    fn timeouts_depend_on_the_command() {
        assert_eq!(Command::Toggle.timeout(), DEFAULT_TIMEOUT);
        assert!(
            Command::Transcribe { file: "a".into(), language: None, headless: false }.timeout()
                > Duration::from_secs(600)
        );
    }
}
