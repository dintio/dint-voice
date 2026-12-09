#![cfg(unix)]
//! Spawning with a temporary `sh` script tool.

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use dint_exec::{ApprovedTool, ExecError, SpawnOptions, Stdio, ToolId, ToolRegistry, sha256_file};

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

fn registry_with(dir: &Path, id: &str, body: &str) -> (ToolRegistry, PathBuf) {
    let p = script(dir, id, body);
    let reg = ToolRegistry::new();
    reg.register(ApprovedTool::new(id, &p, sha256_file(&p).unwrap())).unwrap();
    (reg, p)
}

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

fn pid_alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks existence.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[test]
fn runs_approved_tool_with_args_and_no_shell() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, _) = registry_with(dir.path(), "echo-tool", r#"for a in "$@"; do printf '%s\n' "$a"; done"#);
    let tricky = "; rm -rf ~ #.m4a";
    let out = reg
        .spawn(
            &"echo-tool".into(),
            &os(&[tricky, "$(whoami)", "-y.m4a"]),
            SpawnOptions::default().stdout(Stdio::Piped),
        )
        .unwrap()
        .wait_with_output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout, format!("{tricky}\n$(whoami)\n-y.m4a\n"));
}

#[test]
fn environment_is_cleared_and_allowlisted() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, _) = registry_with(dir.path(), "env-tool", "env");
    // SAFETY: test-only; this var name is unique to this test.
    unsafe { std::env::set_var("DINT_EXEC_TEST_SECRET_API_KEY", "sk-should-not-leak") };
    let out = reg
        .spawn(&"env-tool".into(), &[], SpawnOptions::default().stdout(Stdio::Piped).env("DINT_EXTRA", "1"))
        .unwrap()
        .wait_with_output()
        .unwrap();
    let env = String::from_utf8(out.stdout).unwrap();
    assert!(!env.contains("sk-should-not-leak"), "{env}");
    assert!(env.contains("DINT_EXTRA=1"));
    for line in env.lines() {
        let key = line.split('=').next().unwrap();
        assert!(
            ["PATH", "HOME", "LANG", "TMPDIR", "TEMP", "TMP", "DINT_EXTRA", "PWD", "SHLVL", "_", "OLDPWD"]
                .contains(&key),
            "unexpected env var {key}"
        );
    }
}

#[test]
fn env_settable_is_enforced() {
    let dir = tempfile::tempdir().unwrap();
    let p = script(dir.path(), "t", "true");
    let reg = ToolRegistry::new();
    reg.register(ApprovedTool::new("t", &p, sha256_file(&p).unwrap()).with_env_settable(&["ALLOWED"]))
        .unwrap();
    let err = reg.spawn(&"t".into(), &[], SpawnOptions::default().env("OTHER", "x")).err().unwrap();
    assert!(matches!(err, ExecError::EnvNotAllowed { .. }));
    reg.spawn(&"t".into(), &[], SpawnOptions::default().env("ALLOWED", "x")).unwrap().wait().unwrap();
}

#[test]
fn refuses_unknown_tool() {
    let reg = ToolRegistry::new();
    let err = reg.spawn(&ToolId::from("sh"), &[], SpawnOptions::default()).err().unwrap();
    assert!(matches!(err, ExecError::UnknownTool(_)));
    assert_eq!(err.code(), Some("E_TOOL_UNKNOWN"));
}

#[test]
fn refuses_relative_path() {
    let reg = ToolRegistry::new();
    let err = reg.register(ApprovedTool::new("x", "bin/x", "00")).err().unwrap();
    assert!(matches!(err, ExecError::RelativePath { .. }));
}

#[test]
fn checksum_mismatch_after_one_byte_change() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, path) = registry_with(dir.path(), "tool", "exit 0");
    reg.spawn(&"tool".into(), &[], SpawnOptions::default()).unwrap().wait().unwrap();
    assert!(reg.verify(&"tool".into()).is_ok());

    // Change one byte (same length) — cache must notice via mtime/size or rehash.
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&path, "#!/bin/sh\nexit 1\n").unwrap();
    let err = reg.spawn(&"tool".into(), &[], SpawnOptions::default()).err().unwrap();
    match &err {
        ExecError::ChecksumMismatch { id, .. } => assert_eq!(id, "tool"),
        other => panic!("expected checksum mismatch, got {other:?}"),
    }
    assert_eq!(err.code(), Some(dint_exec::E_TOOL_CHECKSUM));
    assert!(err.to_string().contains("E_TOOL_CHECKSUM"));
}

#[test]
fn wrong_pinned_checksum_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let p = script(dir.path(), "t", "exit 0");
    let reg = ToolRegistry::new();
    reg.register(ApprovedTool::new("t", &p, "a".repeat(64))).unwrap();
    assert!(matches!(reg.verify(&"t".into()), Err(ExecError::ChecksumMismatch { .. })));
}

#[test]
fn timeout_kills_process() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, _) = registry_with(dir.path(), "sleeper", "sleep 30");
    let start = Instant::now();
    let mut child = reg
        .spawn(&"sleeper".into(), &[], SpawnOptions::default().timeout(Duration::from_millis(200)))
        .unwrap();
    let err = child.wait().err().unwrap();
    assert!(matches!(err, ExecError::TimedOut { .. }));
    assert!(child.timed_out());
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn drop_kills_whole_process_group() {
    let dir = tempfile::tempdir().unwrap();
    // Start a grandchild, report its pid, then wait.
    let (reg, _) = registry_with(dir.path(), "parent", "sleep 30 &\necho $!\nwait");
    let mut child = reg.spawn(&"parent".into(), &[], SpawnOptions::default().stdout(Stdio::Piped)).unwrap();
    let leader = child.pid() as i32;
    let mut out = std::io::BufReader::new(child.take_stdout().unwrap());
    let mut line = String::new();
    std::io::BufRead::read_line(&mut out, &mut line).unwrap();
    let grandchild: i32 = line.trim().parse().unwrap();
    assert!(pid_alive(grandchild));
    drop(child);
    let deadline = Instant::now() + Duration::from_secs(2);
    while pid_alive(grandchild) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!pid_alive(grandchild), "grandchild survived");
    assert!(!pid_alive(leader), "leader survived");
}

#[test]
fn stderr_lines_are_captured_and_truncated() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, _) = registry_with(
        dir.path(),
        "noisy",
        "echo one >&2\nhead -c 10000 /dev/zero | tr '\\0' x >&2\necho >&2\necho two >&2",
    );
    let out = reg.spawn(&"noisy".into(), &[], SpawnOptions::default()).unwrap().wait_with_output().unwrap();
    assert_eq!(out.stderr_tail.first().map(String::as_str), Some("one"));
    assert_eq!(out.stderr_tail.last().map(String::as_str), Some("two"));
    let long = &out.stderr_tail[1];
    assert!(long.len() <= dint_exec::MAX_STDERR_LINE + 4, "{}", long.len());
}
