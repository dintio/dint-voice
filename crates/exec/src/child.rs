//! Spawning and supervising one child process.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::{ApprovedTool, ExecError, Result};

/// Maximum length of one logged stderr line.
pub const MAX_STDERR_LINE: usize = 4 * 1024;
/// Number of stderr lines kept in memory for [`ManagedChild::stderr_tail`].
const STDERR_TAIL: usize = 50;

/// Stdin/stdout handling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stdio {
    #[default]
    Null,
    Piped,
    Inherit,
}

impl From<Stdio> for std::process::Stdio {
    fn from(s: Stdio) -> Self {
        match s {
            Stdio::Null => Self::null(),
            Stdio::Piped => Self::piped(),
            Stdio::Inherit => Self::inherit(),
        }
    }
}

/// Spawn options.
#[derive(Debug, Clone, Default)]
pub struct SpawnOptions {
    /// Extra environment for this start (must be allowed by the tool).
    pub env: Vec<(OsString, OsString)>,
    pub current_dir: Option<PathBuf>,
    /// Kill the process group after this long.
    pub timeout: Option<Duration>,
    pub stdin: Stdio,
    pub stdout: Stdio,
    /// Log stderr lines to tracing (default) — otherwise discarded.
    pub quiet_stderr: bool,
}

impl SpawnOptions {
    pub fn timeout(mut self, d: Duration) -> Self {
        self.timeout = Some(d);
        self
    }
    pub fn env(mut self, k: impl Into<OsString>, v: impl Into<OsString>) -> Self {
        self.env.push((k.into(), v.into()));
        self
    }
    pub fn stdout(mut self, s: Stdio) -> Self {
        self.stdout = s;
        self
    }
    pub fn stdin(mut self, s: Stdio) -> Self {
        self.stdin = s;
        self
    }
    pub fn current_dir(mut self, d: impl Into<PathBuf>) -> Self {
        self.current_dir = Some(d.into());
        self
    }
}

/// Result of [`ManagedChild::wait_with_output`].
#[derive(Debug, Clone)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    /// Last stderr lines (truncated, max 50).
    pub stderr_tail: Vec<String>,
}

#[derive(Default)]
struct Shared {
    done: Mutex<bool>,
    cv: Condvar,
    timed_out: Mutex<bool>,
}

/// A running tool. Killed (whole process group on Unix) when dropped.
pub struct ManagedChild {
    id: String,
    child: Child,
    pid: u32,
    status: Option<ExitStatus>,
    deadline: Option<Instant>,
    shared: Arc<Shared>,
    stderr_lines: Arc<Mutex<VecDeque<String>>>,
    stderr_thread: Option<JoinHandle<()>>,
    watchdog: Option<JoinHandle<()>>,
}

impl ManagedChild {
    pub(crate) fn start(
        tool: &ApprovedTool,
        args: &[OsString],
        opts: SpawnOptions,
        passthrough: &[&str],
    ) -> Result<Self> {
        let id = tool.id.0.clone();
        let mut cmd = Command::new(&tool.path);
        cmd.args(args).env_clear();
        for name in passthrough {
            if let Some(v) = std::env::var_os(name) {
                cmd.env(name, v);
            }
        }
        for (k, v) in &opts.env {
            cmd.env(k, v);
        }
        if let Some(dir) = &opts.current_dir {
            cmd.current_dir(dir);
        }
        cmd.stdin(opts.stdin).stdout(opts.stdout).stderr(std::process::Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // New process group with the child as leader, so we can kill the whole tree.
            cmd.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
        }

        let mut child = cmd.spawn().map_err(|source| ExecError::Io { id: id.clone(), source })?;
        let pid = child.id();
        tracing::debug!(tool = %id, pid, args = args.len(), "tool started");

        let stderr_lines = Arc::new(Mutex::new(VecDeque::new()));
        let stderr_thread = child.stderr.take().map(|stderr| {
            let lines = stderr_lines.clone();
            let tool_id = id.clone();
            let quiet = opts.quiet_stderr;
            std::thread::Builder::new()
                .name(format!("exec-stderr-{tool_id}"))
                .spawn(move || pump_stderr(stderr, &tool_id, quiet, &lines))
                .expect("spawn stderr thread")
        });

        let shared = Arc::new(Shared::default());
        let deadline = opts.timeout.map(|t| Instant::now() + t);
        let watchdog = deadline.map(|deadline| {
            let shared = shared.clone();
            let tool_id = id.clone();
            std::thread::Builder::new()
                .name(format!("exec-watchdog-{tool_id}"))
                .spawn(move || {
                    let mut done = shared.done.lock().unwrap_or_else(|p| p.into_inner());
                    while !*done {
                        let now = Instant::now();
                        if now >= deadline {
                            *shared.timed_out.lock().unwrap_or_else(|p| p.into_inner()) = true;
                            tracing::warn!(tool = %tool_id, pid, "tool timed out; killing process group");
                            kill_tree(pid);
                            return;
                        }
                        done =
                            shared.cv.wait_timeout(done, deadline - now).unwrap_or_else(|p| p.into_inner()).0;
                    }
                })
                .expect("spawn watchdog thread")
        });

        Ok(Self { id, child, pid, status: None, deadline, shared, stderr_lines, stderr_thread, watchdog })
    }

    pub fn tool_id(&self) -> &str {
        &self.id
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn stdin(&mut self) -> Option<&mut ChildStdin> {
        self.child.stdin.as_mut()
    }

    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }

    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    /// Last stderr lines seen so far (truncated).
    pub fn stderr_tail(&self) -> Vec<String> {
        self.stderr_lines.lock().unwrap_or_else(|p| p.into_inner()).iter().cloned().collect()
    }

    /// Whether the timeout watchdog killed the process.
    pub fn timed_out(&self) -> bool {
        *self.shared.timed_out.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Non-blocking status check.
    pub fn try_wait(&mut self) -> Result<Option<ExitStatus>> {
        if self.status.is_some() {
            return Ok(self.status);
        }
        let s = self.child.try_wait().map_err(|source| ExecError::Io { id: self.id.clone(), source })?;
        if let Some(s) = s {
            self.finish(s);
        }
        Ok(s)
    }

    /// Waits for exit. Returns [`ExecError::TimedOut`] if the timeout killed it.
    pub fn wait(&mut self) -> Result<ExitStatus> {
        let status = match self.status {
            Some(s) => s,
            None => {
                let s = self.child.wait().map_err(|source| ExecError::Io { id: self.id.clone(), source })?;
                self.finish(s);
                s
            }
        };
        if self.timed_out() {
            return Err(ExecError::TimedOut { id: self.id.clone() });
        }
        Ok(status)
    }

    /// Reads piped stdout to the end, then waits.
    pub fn wait_with_output(mut self) -> Result<Output> {
        let mut stdout = Vec::new();
        if let Some(mut out) = self.child.stdout.take() {
            out.read_to_end(&mut stdout).map_err(|source| ExecError::Io { id: self.id.clone(), source })?;
        }
        let status = self.wait()?;
        if let Some(t) = self.stderr_thread.take() {
            let _ = t.join();
        }
        Ok(Output { status, stdout, stderr_tail: self.stderr_tail() })
    }

    /// Kills the whole process group and reaps the child.
    pub fn kill(&mut self) {
        kill_tree(self.pid);
        if self.status.is_none() {
            let _ = self.child.kill();
        }
        if self.status.is_none()
            && let Ok(s) = self.child.wait()
        {
            self.finish(s);
        }
    }

    /// Remaining time until the timeout, if any.
    pub fn remaining(&self) -> Option<Duration> {
        self.deadline.map(|d| d.saturating_duration_since(Instant::now()))
    }

    fn finish(&mut self, s: ExitStatus) {
        self.status = Some(s);
        *self.shared.done.lock().unwrap_or_else(|p| p.into_inner()) = true;
        self.shared.cv.notify_all();
        tracing::debug!(tool = %self.id, pid = self.pid, status = %s, "tool exited");
    }
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        // Always kill the group: grandchildren may outlive the leader.
        kill_tree(self.pid);
        if self.status.is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        *self.shared.done.lock().unwrap_or_else(|p| p.into_inner()) = true;
        self.shared.cv.notify_all();
        if let Some(w) = self.watchdog.take() {
            let _ = w.join();
        }
        // The stderr thread ends when the pipe closes; don't block on it here.
        drop(self.stderr_thread.take());
    }
}

fn pump_stderr(stderr: impl Read, tool: &str, quiet: bool, tail: &Mutex<VecDeque<String>>) {
    let mut reader = BufReader::new(stderr);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        while buf.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
            buf.pop();
        }
        let mut line = String::from_utf8_lossy(&buf).into_owned();
        if line.len() > MAX_STDERR_LINE {
            let mut cut = MAX_STDERR_LINE;
            while !line.is_char_boundary(cut) {
                cut -= 1;
            }
            line.truncate(cut);
            line.push('…');
        }
        if !quiet {
            tracing::info!(target: "dint_exec::child", tool, source = "tool-stderr", "{line}");
        }
        let mut t = tail.lock().unwrap_or_else(|p| p.into_inner());
        if t.len() >= STDERR_TAIL {
            t.pop_front();
        }
        t.push_back(line);
    }
}

/// Kills the process group led by `pid` (Unix) or the process tree (Windows).
fn kill_tree(pid: u32) {
    #[cfg(unix)]
    {
        let Ok(pgid) = libc::pid_t::try_from(pid) else { return };
        if pgid <= 1 {
            return;
        }
        // SAFETY: plain syscall; negative pid targets the process group we created.
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        // `taskkill /T` also ends grandchildren (e.g. llama-server router children).
        // The PID cannot be reused meanwhile: our `Child` keeps the process handle open.
        // TODO(windows): a Job Object with KILL_ON_JOB_CLOSE would also cover crashes.
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
    }
}
