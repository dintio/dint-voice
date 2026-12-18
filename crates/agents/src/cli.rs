//! `dint-agents`: the Agent Bridge from the command line.
//!
//! ```text
//! dint-agents doctor                          which agents can run here
//! dint-agents run <agent> [--cwd DIR] [--speak]   chat with an agent in the terminal
//! dint-agents serve [--listen ADDR] [--root DIR]… the API + web client for the phone
//! dint-agents pair <name> [--url URL]         pair a phone (prints a link with its token)
//! dint-agents devices | revoke <name>
//! dint-agents hook claude|codex               called by the agents' hooks: speaks a line
//! dint-agents install-hooks [--remove]        add the Claude Code hooks; print the Codex line
//! dint-agents say <text>                      speak a line with the system voice
//! ```

use std::io::{BufRead, Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use clap::{Parser, Subcommand};

use crate::bridge::{Bridge, BridgeConfig, RealStarter, SessionState};
use crate::devices::Devices;
use crate::model::{AgentEvent, AgentKind, Decision, SessionOptions};
use crate::server::{Exposure, Server, exposure};
use crate::voice::{self, Speaker, SystemSpeaker};

/// Default listen address: loopback (use a VPN address such as NetBird/Tailscale for the phone).
pub const DEFAULT_LISTEN: &str = "127.0.0.1:8737";

#[derive(Debug, Parser)]
#[command(
    name = "dint-agents",
    version,
    about = "Work with coding agents on this computer, also by voice from your phone"
)]
pub struct Cli {
    /// Folder for devices.json and the audit log (default: <Dint Voice data dir>/agents).
    #[arg(long, global = true, env = "DINT_AGENTS_DIR", value_name = "DIR")]
    pub dir: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Show which agents can run here.
    Doctor,
    /// Chat with an agent in this terminal (approve with y / a / n).
    Run {
        agent: AgentKind,
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Agent session to resume.
        #[arg(long)]
        resume: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// Speak approvals and turn ends with the system voice.
        #[arg(long)]
        speak: bool,
    },
    /// Serve the API and the web client for paired phones.
    Serve {
        /// Address to listen on.
        #[arg(long, default_value = DEFAULT_LISTEN)]
        listen: std::net::SocketAddr,
        /// Only allow sessions inside these folders (repeat). Default: your home folder.
        #[arg(long = "root")]
        roots: Vec<PathBuf>,
        /// Also log prompt text in the audit log.
        #[arg(long)]
        audit_text: bool,
        /// Speak approvals and turn ends on this computer too.
        #[arg(long)]
        speak: bool,
        /// Allow a LAN address (192.168.x, 10.x). The API is plain HTTP: anyone on that network
        /// can read the token. Prefer a VPN address (NetBird/Tailscale, 100.x).
        #[arg(long)]
        allow_lan: bool,
        /// Allow a public address (0.0.0.0, internet). Not recommended.
        #[arg(long)]
        allow_public: bool,
    },
    /// Pair a phone; prints the link to open on it (shown once).
    Pair {
        name: String,
        /// Base URL the phone uses to reach `serve`, e.g. http://100.92.1.2:8737
        #[arg(long, default_value = "http://127.0.0.1:8737")]
        url: String,
    },
    /// List paired devices.
    Devices,
    /// Remove a paired device.
    Revoke { name: String },
    /// Called by agent hooks (Claude Code: JSON on stdin; Codex: JSON as last argument).
    Hook {
        agent: HookAgent,
        /// Codex passes the event JSON as an argument.
        payload: Option<String>,
        /// Print instead of speaking.
        #[arg(long)]
        print: bool,
    },
    /// Add (or remove) the Claude Code hooks and print the Codex `notify` line.
    InstallHooks {
        #[arg(long)]
        remove: bool,
        /// Claude Code settings file.
        #[arg(long)]
        claude_settings: Option<PathBuf>,
    },
    /// Speak a line with the system voice.
    Say { text: Vec<String> },
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum HookAgent {
    Claude,
    Codex,
}

fn data_dir(cli: &Cli) -> Result<PathBuf, String> {
    if let Some(d) = &cli.dir {
        return Ok(d.clone());
    }
    let base = directories::BaseDirs::new().ok_or("no home directory")?;
    let app = if cfg!(target_os = "macos") {
        base.data_dir().join("io.dint.voice")
    } else if cfg!(windows) {
        base.data_dir().join("Dint").join("Voice")
    } else {
        base.data_dir().join("dint-voice")
    };
    Ok(app.join("agents"))
}

fn home() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Runs the CLI; returns the exit code.
pub fn main_with_args(args: impl IntoIterator<Item = std::ffi::OsString>) -> i32 {
    let cli = match Cli::try_parse_from(args) {
        Ok(c) => c,
        Err(e) => {
            let _ = e.print();
            return if e.use_stderr() { 2 } else { 0 };
        }
    };
    match run(&cli) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("dint-agents: {e}");
            1
        }
    }
}

fn run(cli: &Cli) -> Result<(), String> {
    match &cli.command {
        Command::Doctor => {
            for a in crate::doctor::agents() {
                let mark = if a.available { "ok " } else { "-- " };
                println!("{mark} {:<13} {}", a.label, a.detail);
            }
            match SystemSpeaker::find(None) {
                Some(_) => println!("ok  {:<13} system voice", "Speech"),
                None => println!("--  {:<13} no system voice (say / spd-say)", "Speech"),
            }
            Ok(())
        }
        Command::Run { agent, cwd, resume, model, speak } => {
            let cwd = match cwd {
                Some(c) => c.clone(),
                None => std::env::current_dir().map_err(|e| e.to_string())?,
            };
            run_terminal(*agent, SessionOptions { cwd, resume: resume.clone(), model: model.clone() }, *speak)
        }
        Command::Serve { listen, roots, audit_text, speak, allow_lan, allow_public } => {
            match exposure(listen) {
                Exposure::Loopback | Exposure::Vpn => {}
                Exposure::Lan if *allow_lan || *allow_public => {}
                Exposure::Lan => {
                    return Err(format!(
                        "{listen} is a LAN address: the API is plain HTTP, so anyone on that network can read \
                         the token. Use your VPN address (NetBird/Tailscale, 100.x), or pass --allow-lan"
                    ));
                }
                Exposure::Public if *allow_public => {}
                Exposure::Public => {
                    return Err(format!(
                        "{listen} is not a private address; use 127.0.0.1 or your VPN address \
                         (NetBird/Tailscale, 100.x), or pass --allow-public"
                    ));
                }
            }
            let dir = data_dir(cli)?;
            let roots = if roots.is_empty() { home().into_iter().collect() } else { roots.clone() };
            let roots = roots
                .iter()
                .map(|r| std::fs::canonicalize(r).map_err(|e| format!("{}: {e}", r.display())))
                .collect::<Result<Vec<_>, _>>()?;
            let devices = Devices::load(&dir.join("devices.json"))?;
            if devices.list().is_empty() {
                eprintln!(
                    "No paired devices yet: run `dint-agents pair \"My phone\" --url http://<this computer>:{}`",
                    listen.port()
                );
            }
            let bridge = Bridge::new(
                Box::new(RealStarter),
                BridgeConfig {
                    roots: roots.clone(),
                    audit_log: Some(dir.join("audit.jsonl")),
                    audit_text: *audit_text,
                },
            );
            if *speak {
                spawn_local_speaker(bridge.clone());
            }
            let listener = std::net::TcpListener::bind(listen).map_err(|e| format!("{listen}: {e}"))?;
            eprintln!(
                "Agent Bridge on http://{listen}/  (sessions allowed in: {})",
                roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join(", ")
            );
            Server::new(bridge, Arc::new(Mutex::new(devices))).serve(listener).map_err(|e| e.to_string())
        }
        Command::Pair { name, url } => {
            let dir = data_dir(cli)?;
            let mut devices = Devices::load(&dir.join("devices.json"))?;
            let token = devices.pair(name, now_ms())?;
            let url = url.trim_end_matches('/');
            println!("Paired \"{name}\". Open this link on the phone (shown once):\n\n  {url}/#t={token}\n");
            println!("Revoke with: dint-agents revoke \"{name}\"");
            Ok(())
        }
        Command::Devices => {
            let devices = Devices::load(&data_dir(cli)?.join("devices.json"))?;
            if devices.list().is_empty() {
                println!("No paired devices.");
            }
            for d in devices.list() {
                println!("{}", d.name);
            }
            Ok(())
        }
        Command::Revoke { name } => {
            let mut devices = Devices::load(&data_dir(cli)?.join("devices.json"))?;
            if devices.revoke(name)? {
                println!("Revoked \"{name}\". Restart `dint-agents serve` if it runs.");
                Ok(())
            } else {
                Err(format!("no device named \"{name}\""))
            }
        }
        Command::Hook { agent, payload, print } => {
            let line = match agent {
                HookAgent::Claude => {
                    let mut input = String::new();
                    std::io::stdin().take(1 << 20).read_to_string(&mut input).map_err(|e| e.to_string())?;
                    let v: serde_json::Value = serde_json::from_str(&input).unwrap_or_default();
                    crate::hooks::claude_line(&v)
                }
                HookAgent::Codex => {
                    let v: serde_json::Value =
                        payload.as_deref().and_then(|p| serde_json::from_str(p).ok()).unwrap_or_default();
                    crate::hooks::codex_line(&v)
                }
            };
            // A hook must never fail the agent: errors are logged, exit code stays 0.
            if let Some(line) = line {
                if *print {
                    println!("{line}");
                } else if let Some(s) = SystemSpeaker::find(None)
                    && let Err(e) = s.speak(&line)
                {
                    eprintln!("dint-agents: {e}");
                }
            }
            Ok(())
        }
        Command::InstallHooks { remove, claude_settings } => {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let exe_str = exe.display().to_string();
            let settings = match claude_settings {
                Some(p) => p.clone(),
                None => home().ok_or("no home directory")?.join(".claude/settings.json"),
            };
            let command = format!("{} hook claude", shell_quote(&exe_str));
            let changed = crate::hooks::install_claude(&settings, &command, *remove)?;
            let verb = if *remove { "removed from" } else { "added to" };
            if changed {
                println!("Claude Code hooks {verb} {}", settings.display());
            } else {
                println!("Claude Code hooks already {}", if *remove { "absent" } else { "present" });
            }
            if !*remove {
                println!(
                    "\nCodex: add this line to ~/.codex/config.toml (Codex allows one notify command):\n\n  {}\n",
                    crate::hooks::codex_notify_line(&exe_str)
                );
            }
            Ok(())
        }
        Command::Say { text } => {
            let s = SystemSpeaker::find(None).ok_or("no system voice (say / spd-say)")?;
            s.speak(&text.join(" "))
        }
    }
}

/// Quotes a path for a hook command line (Claude Code runs hook commands through a shell).
fn shell_quote(s: &str) -> String {
    if s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c)) {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

fn spawn_local_speaker(bridge: Arc<Bridge>) {
    let Some(speaker) = SystemSpeaker::find(None) else {
        eprintln!("--speak: no system voice found");
        return;
    };
    std::thread::spawn(move || {
        let mut since = bridge.seq();
        loop {
            let (ups, _) = bridge.updates_since(since, std::time::Duration::from_secs(30));
            for u in ups {
                since = since.max(u.seq);
                if let Some(line) = u.speak {
                    let _ = speaker.speak(&line);
                }
            }
        }
    });
}

/// Interactive terminal session: type prompts; answer approvals with y (allow), a (always), n (deny).
fn run_terminal(kind: AgentKind, opts: SessionOptions, speak: bool) -> Result<(), String> {
    let speaker = if speak { SystemSpeaker::find(None) } else { None };
    let bridge = Bridge::new(Box::new(RealStarter), BridgeConfig::default());
    let info = bridge.start(kind, opts).map_err(|e| e.to_string())?;
    let id = info.id;
    eprintln!(
        "{} in {}. Type a prompt; y/a/n answers an approval; /stop interrupts; Ctrl-D quits.",
        kind.label(),
        info.cwd.display()
    );

    // print updates as they come
    let b = bridge.clone();
    std::thread::spawn(move || {
        let mut since = 0;
        let mut out = std::io::stdout();
        loop {
            let (ups, _) = b.updates_since(since, std::time::Duration::from_secs(30));
            for u in ups {
                since = since.max(u.seq);
                match &u.event {
                    Some(AgentEvent::MessageDelta { text }) => {
                        let _ = write!(out, "{text}");
                    }
                    Some(AgentEvent::Message { text })
                        if !matches!(kind, AgentKind::Codex | AgentKind::Gemini) =>
                    {
                        let _ = writeln!(out, "\n{text}");
                    }
                    Some(AgentEvent::Message { .. }) => {
                        let _ = writeln!(out);
                    }
                    Some(AgentEvent::ToolCall { title, status, .. }) => {
                        let _ = writeln!(out, "  [{status:?}] {title}");
                    }
                    Some(AgentEvent::Permission(p)) => {
                        let _ = writeln!(out, "\n? Allow {}: {}  [y]es / [a]lways / [n]o", p.tool, p.title);
                        if let Some(d) = &p.detail {
                            let _ = writeln!(out, "  {d}");
                        }
                    }
                    Some(AgentEvent::TurnEnded(o)) => {
                        let _ = writeln!(out, "\n-- turn ended: {o:?}");
                    }
                    Some(AgentEvent::Error { message }) => {
                        let _ = writeln!(out, "\n!! {message}");
                    }
                    _ => {}
                }
                let _ = out.flush();
                if let (Some(s), Some(line)) = (&speaker, &u.speak) {
                    let _ = s.speak(line);
                }
            }
        }
    });

    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let (info, _) = bridge.get(id).map_err(|e| e.to_string())?;
        if info.state == SessionState::Ended {
            return Err("the session has ended".into());
        }
        let pending = info.pending.first().map(|p| p.id.clone());
        let decision = match (t, &pending) {
            ("y" | "yes", Some(_)) => Some(Decision::Allow),
            ("a" | "always", Some(_)) => Some(Decision::AllowAlways),
            ("n" | "no", Some(_)) => Some(Decision::Deny),
            _ => None,
        };
        let res = match (decision, pending) {
            (Some(d), Some(req)) => bridge.decide(id, &req, d),
            _ if t == "/stop" => bridge.interrupt(id),
            _ => match voice::parse_command(t) {
                voice::VoiceCommand::Prompt(p) => bridge.prompt(id, &p),
                _ => bridge.utterance(Some(id), t, None).map(|o| eprintln!("{o:?}")),
            },
        };
        if let Err(e) = res {
            eprintln!("!! {e}");
        }
    }
    bridge.stop(id).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_paths_with_spaces() {
        assert_eq!(shell_quote("/usr/local/bin/dint-agents"), "/usr/local/bin/dint-agents");
        assert_eq!(shell_quote("/Applications/Dint Voice.app/x"), "'/Applications/Dint Voice.app/x'");
        assert_eq!(shell_quote("/a/it's"), r"'/a/it'\''s'");
    }

    #[test]
    fn parses_commands() {
        let c = Cli::try_parse_from(["dint-agents", "run", "codex", "--cwd", "/tmp"]).unwrap();
        assert!(matches!(c.command, Command::Run { agent: AgentKind::Codex, .. }));
        let c = Cli::try_parse_from(["dint-agents", "serve", "--listen", "100.92.1.2:9000", "--root", "/x"])
            .unwrap();
        assert!(matches!(c.command, Command::Serve { .. }));
        assert!(Cli::try_parse_from(["dint-agents", "run", "vim"]).is_err());
    }

    #[test]
    fn serve_refuses_public_addresses() {
        let dir = tempfile::tempdir().unwrap();
        let cli = Cli::try_parse_from([
            "dint-agents",
            "--dir",
            dir.path().to_str().unwrap(),
            "serve",
            "--listen",
            "0.0.0.0:1",
        ])
        .unwrap();
        assert!(run(&cli).unwrap_err().contains("not a private address"));
        let cli = Cli::try_parse_from([
            "dint-agents",
            "--dir",
            dir.path().to_str().unwrap(),
            "serve",
            "--listen",
            "192.168.1.20:1",
        ])
        .unwrap();
        assert!(run(&cli).unwrap_err().contains("--allow-lan"));
    }

    #[test]
    fn hook_print_mode() {
        // `hook codex <json> --print` prints the line (no speech in tests)
        let cli = Cli::try_parse_from([
            "dint-agents",
            "hook",
            "codex",
            r#"{"type":"agent-turn-complete","last-assistant-message":"Done."}"#,
            "--print",
        ])
        .unwrap();
        assert!(run(&cli).is_ok());
    }
}
