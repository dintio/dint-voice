use serde_json::{Value, json};

use super::*;

const EXE: &str = "/Applications/Dint Voice.app/Contents/MacOS/dint-voice";

fn exe() -> &'static Path {
    Path::new(EXE)
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap()
}

#[test]
fn harness_names() {
    assert_eq!(Harness::ALL.map(Harness::arg), ["claude", "codex", "pi"]);
    assert_eq!(Harness::ALL.map(Harness::label), ["Claude Code", "Codex", "pi"]);
    assert_eq!(Harness::ALL.map(Harness::id), ["claude-code", "codex", "pi"]);
    for h in Harness::ALL {
        assert_eq!(Harness::from_arg(h.arg()), Some(h));
        assert_eq!(Harness::from_arg(h.id()), Some(h));
    }
    assert_eq!(Harness::from_arg("gemini"), None);
}

#[test]
fn claude_speech() {
    let stop = json!({"hook_event_name":"Stop","last_assistant_message":"Fixed it. Tests pass."}).to_string();
    assert_eq!(
        hook_speech(Harness::ClaudeCode, &stop, None),
        Some(HookSpeech { text: "Claude Code is done. Fixed it. Tests pass.".into(), listen: true })
    );
    let note = json!({"hook_event_name":"Notification","message":"Claude needs your permission to use Bash"})
        .to_string();
    assert_eq!(
        hook_speech(Harness::ClaudeCode, &note, None),
        Some(HookSpeech { text: "Claude needs your permission to use Bash".into(), listen: false })
    );
    let active = json!({"hook_event_name":"Stop","stop_hook_active":true}).to_string();
    assert_eq!(hook_speech(Harness::ClaudeCode, &active, None), None);
    assert_eq!(hook_speech(Harness::ClaudeCode, "not json", None), None);
    assert_eq!(hook_speech(Harness::ClaudeCode, "", None), None);
}

#[test]
fn codex_speech() {
    let done = json!({"type":"agent-turn-complete","last-assistant-message":"Should I push?"}).to_string();
    assert_eq!(
        hook_speech(Harness::Codex, "", Some(&done)),
        Some(HookSpeech { text: "Codex asks: Should I push?".into(), listen: true })
    );
    let approval = json!({"type":"approval-requested"}).to_string();
    assert_eq!(
        hook_speech(Harness::Codex, "", Some(&approval)),
        Some(HookSpeech { text: "Codex needs your approval.".into(), listen: false })
    );
    assert_eq!(hook_speech(Harness::Codex, "", Some("{oops")), None);
    assert_eq!(hook_speech(Harness::Codex, "", None), None);
}

#[test]
fn pi_speech() {
    let settled = json!({"event":"agent_settled","aborted":false,"last_assistant_message":"Merged the PR."})
        .to_string();
    assert_eq!(
        hook_speech(Harness::Pi, &settled, None),
        Some(HookSpeech { text: "pi is done. Merged the PR.".into(), listen: true })
    );
    let question = json!({"event":"agent_settled","aborted":false,"last_assistant_message":"Deploy now?"});
    assert_eq!(hook_speech(Harness::Pi, &question.to_string(), None).unwrap().text, "pi asks: Deploy now?");
    let empty = json!({"event":"agent_settled","aborted":false}).to_string();
    assert_eq!(hook_speech(Harness::Pi, &empty, None).unwrap().text, "pi is done.");
    let aborted = json!({"event":"agent_settled","aborted":true,"last_assistant_message":"x"}).to_string();
    assert_eq!(hook_speech(Harness::Pi, &aborted, None), None);
    let other = json!({"event":"agent_end","aborted":false}).to_string();
    assert_eq!(hook_speech(Harness::Pi, &other, None), None);
    assert_eq!(hook_speech(Harness::Pi, "[1,2", None), None);
    assert_eq!(hook_speech(Harness::Pi, "null", None), None);
}

#[test]
fn hook_command_quotes_the_exe() {
    let cmd = hook_command(exe(), Harness::ClaudeCode);
    if cfg!(windows) {
        assert_eq!(cmd, format!("\"{EXE}\" --agent-hook claude"));
    } else {
        assert_eq!(cmd, format!("'{EXE}' --agent-hook claude"));
        assert_eq!(hook_command(Path::new("/a/it's"), Harness::Pi), r"'/a/it'\''s' --agent-hook pi");
    }
}

#[test]
fn claude_install_status_uninstall() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(".claude/settings.json");
    assert!(!status(Harness::ClaudeCode, home.path()).installed);
    assert_eq!(status(Harness::ClaudeCode, home.path()).path, path);
    assert_eq!(status(Harness::ClaudeCode, home.path()).harness, "claude-code");

    assert!(install(Harness::ClaudeCode, home.path(), exe()).unwrap());
    assert!(status(Harness::ClaudeCode, home.path()).installed);
    let v: Value = serde_json::from_str(&read(&path)).unwrap();
    assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], hook_command(exe(), Harness::ClaudeCode));
    assert!(!install(Harness::ClaudeCode, home.path(), exe()).unwrap(), "idempotent");

    assert!(uninstall(Harness::ClaudeCode, home.path()).unwrap());
    assert!(!status(Harness::ClaudeCode, home.path()).installed);
    assert!(!uninstall(Harness::ClaudeCode, home.path()).unwrap());
}

#[test]
fn claude_keeps_other_settings_and_replaces_the_old_cli_hook() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(".claude/settings.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let before = json!({
        "model": "opus",
        "hooks": {
            "Stop": [
                {"hooks": [{"type": "command", "command": "other"}]},
                {"hooks": [{"type": "command", "command": "/usr/bin/dint-agents hook claude", "timeout": 30}]}
            ],
            "Notification": [
                {"hooks": [{"type": "command", "command": "/usr/bin/dint-agents hook claude", "timeout": 30}]}
            ]
        }
    });
    std::fs::write(&path, before.to_string()).unwrap();
    assert!(status(Harness::ClaudeCode, home.path()).installed, "the old CLI hook counts as ours");

    assert!(install(Harness::ClaudeCode, home.path(), exe()).unwrap());
    assert!(home.path().join(".claude/settings.json.bak").exists());
    let v: Value = serde_json::from_str(&read(&path)).unwrap();
    let ours = hook_command(exe(), Harness::ClaudeCode);
    assert_eq!(v["model"], "opus");
    assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 2, "no duplicate");
    assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], "other");
    assert_eq!(v["hooks"]["Stop"][1]["hooks"][0]["command"], ours);
    assert_eq!(v["hooks"]["Notification"].as_array().unwrap().len(), 1);
    assert_eq!(v["hooks"]["Notification"][0]["hooks"][0]["command"], ours);
    assert!(!install(Harness::ClaudeCode, home.path(), exe()).unwrap());

    assert!(uninstall(Harness::ClaudeCode, home.path()).unwrap());
    let v: Value = serde_json::from_str(&read(&path)).unwrap();
    assert_eq!(
        v,
        json!({"model":"opus","hooks":{"Stop":[{"hooks":[{"type":"command","command":"other"}]}]}})
    );
}

#[test]
fn codex_install_status_uninstall() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(".codex/config.toml");
    assert!(!status(Harness::Codex, home.path()).installed);

    assert!(install(Harness::Codex, home.path(), exe()).unwrap());
    let text = read(&path);
    let doc: toml_edit::DocumentMut = text.parse().unwrap();
    let notify: Vec<&str> = doc["notify"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(notify, [EXE, "--agent-hook", "codex"]);
    assert!(status(Harness::Codex, home.path()).installed);
    assert!(!install(Harness::Codex, home.path(), exe()).unwrap(), "idempotent");

    assert!(uninstall(Harness::Codex, home.path()).unwrap());
    assert!(!read(&path).contains("notify"));
    assert!(!status(Harness::Codex, home.path()).installed);
    assert!(!uninstall(Harness::Codex, home.path()).unwrap());
}

#[test]
fn codex_keeps_comments_and_tables() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(".codex/config.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let before = "# my codex config\nmodel = \"gpt-5\" # pinned\n\n[mcp_servers.x]\ncommand = \"x\"\n";
    std::fs::write(&path, before).unwrap();

    assert!(install(Harness::Codex, home.path(), exe()).unwrap());
    assert_eq!(read(&home.path().join(".codex/config.toml.bak")), before);
    let after = read(&path);
    assert!(after.starts_with("# my codex config\n"), "{after}");
    assert!(after.contains("model = \"gpt-5\" # pinned"), "{after}");
    assert!(after.contains("[mcp_servers.x]\ncommand = \"x\""), "{after}");
    let doc: toml_edit::DocumentMut = after.parse().unwrap();
    assert!(doc["notify"].is_array(), "top-level notify, not inside a table: {after}");
    assert!(doc["mcp_servers"]["x"].get("notify").is_none());

    // an older `dint-agents hook codex` notify (pasted by hand, at the top) is ours too:
    // replaced in place, not a conflict; removing it keeps the file's header comment
    let old = before.replace("model", "notify = [\"/x/dint-agents\", \"hook\", \"codex\"]\nmodel");
    std::fs::write(&path, &old).unwrap();
    assert!(status(Harness::Codex, home.path()).installed);
    assert!(install(Harness::Codex, home.path(), exe()).unwrap());
    assert!(read(&path).contains("--agent-hook"));

    assert!(uninstall(Harness::Codex, home.path()).unwrap());
    assert_eq!(read(&path), before);
}

#[test]
fn codex_conflict_is_not_clobbered() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(".codex/config.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let before = "notify = [\"notify-send\", \"Codex\"]\n";
    std::fs::write(&path, before).unwrap();

    let err = install(Harness::Codex, home.path(), exe()).unwrap_err();
    assert!(err.starts_with("Codex already has a notify command:"), "{err}");
    assert!(err.contains("notify-send"), "{err}");
    assert!(err.ends_with("Remove it first or chain it."), "{err}");
    let st = status(Harness::Codex, home.path());
    assert!(!st.installed);
    assert!(st.detail.unwrap().contains("notify-send"));
    assert!(!uninstall(Harness::Codex, home.path()).unwrap(), "not ours");
    assert_eq!(read(&path), before);
    assert!(!home.path().join(".codex/config.toml.bak").exists());
}

#[test]
fn codex_invalid_toml_is_an_error() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(".codex/config.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "model = [").unwrap();
    assert!(install(Harness::Codex, home.path(), exe()).is_err());
    let st = status(Harness::Codex, home.path());
    assert!(!st.installed);
    assert!(st.detail.is_some());
    assert_eq!(read(&path), "model = [");
}

#[test]
fn pi_extension_text() {
    let src = pi_extension_source(exe());
    assert!(src.starts_with(
        "// Installed by Dint Voice (Settings → Agents). Remove it there, or delete this file.\n"
    ));
    assert!(src.contains(PI_MARKER));
    assert!(src.contains(&serde_json::to_string(EXE).unwrap()), "JSON-quoted exe");
    assert!(src.contains("\"agent_end\"") && src.contains("\"agent_settled\""));
    assert!(src.contains("\"--agent-hook\", \"pi\""));
    assert!(src.contains("PI_SUBAGENT_DEPTH"));
    assert!(src.contains("@earendil-works/pi-coding-agent"));
    // a path with quotes or a `</script>`-like tail cannot break out of the string literal
    let odd = pi_extension_source(Path::new("/tmp/a\"b\\c"));
    assert!(odd.contains(r#""/tmp/a\"b\\c""#));
}

#[test]
fn pi_install_status_uninstall() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(".pi/agent/extensions/dint-voice.ts");
    assert_eq!(status(Harness::Pi, home.path()).path, path);
    assert!(!status(Harness::Pi, home.path()).installed);

    assert!(install(Harness::Pi, home.path(), exe()).unwrap());
    assert_eq!(read(&path), pi_extension_source(exe()));
    assert!(status(Harness::Pi, home.path()).installed);
    assert!(!install(Harness::Pi, home.path(), exe()).unwrap(), "idempotent");
    // another exe path (app moved): our file is updated
    assert!(install(Harness::Pi, home.path(), Path::new("/opt/dint")).unwrap());
    assert!(read(&path).contains("\"/opt/dint\""));
    assert!(home.path().join(".pi/agent/extensions/dint-voice.ts.bak").exists());

    assert!(uninstall(Harness::Pi, home.path()).unwrap());
    assert!(!path.exists());
    assert!(!status(Harness::Pi, home.path()).installed);
    assert!(!uninstall(Harness::Pi, home.path()).unwrap());
}

#[test]
fn pi_foreign_file_is_left_alone() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(".pi/agent/extensions/dint-voice.ts");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "// my own extension\n").unwrap();
    assert!(install(Harness::Pi, home.path(), exe()).is_err());
    let st = status(Harness::Pi, home.path());
    assert!(!st.installed);
    assert!(st.detail.is_some());
    assert!(!uninstall(Harness::Pi, home.path()).unwrap());
    assert_eq!(read(&path), "// my own extension\n");
}

/// install → uninstall → install (and a reinstall with another exe) keeps the user's original
/// file in `.bak`: the backup is written once, never overwritten by our own later writes.
fn assert_backup_keeps_the_original(h: Harness, original: &str) {
    let home = tempfile::tempdir().unwrap();
    let path = config_path(h, home.path());
    let bak = with_suffix(&path, ".bak");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, original).unwrap();

    assert!(install(h, home.path(), exe()).unwrap());
    assert_eq!(read(&bak), original);
    assert!(uninstall(h, home.path()).unwrap());
    assert_eq!(read(&bak), original, "uninstall must not overwrite the backup");
    assert!(install(h, home.path(), exe()).unwrap());
    assert_eq!(read(&bak), original, "a second install must not overwrite the backup");
    assert!(install(h, home.path(), Path::new("/opt/dint-voice")).unwrap());
    assert_eq!(read(&bak), original, "an update must not overwrite the backup");
    assert!(!with_suffix(&path, ".dint-tmp").exists(), "no temp file left behind");
}

#[test]
fn claude_backup_keeps_the_original() {
    assert_backup_keeps_the_original(Harness::ClaudeCode, "{\"model\": \"opus\"}\n");
}

#[test]
fn codex_backup_keeps_the_original() {
    assert_backup_keeps_the_original(Harness::Codex, "# mine\nmodel = \"gpt-5\"\n");
}

#[test]
fn pi_backup_keeps_our_first_file() {
    let home = tempfile::tempdir().unwrap();
    let path = config_path(Harness::Pi, home.path());
    let bak = with_suffix(&path, ".bak");
    assert!(install(Harness::Pi, home.path(), exe()).unwrap());
    assert!(!bak.exists(), "nothing replaced, nothing to back up");
    assert!(install(Harness::Pi, home.path(), Path::new("/opt/a")).unwrap());
    assert_eq!(read(&bak), pi_extension_source(exe()));
    assert!(install(Harness::Pi, home.path(), Path::new("/opt/b")).unwrap());
    assert_eq!(read(&bak), pi_extension_source(exe()), "the first backup is kept");
}

#[test]
fn codex_foreign_notify_with_the_flag_is_not_ours() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(".codex/config.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let before = "notify = [\"/usr/bin/other-tool\", \"--agent-hook\", \"codex\"]\n";
    std::fs::write(&path, before).unwrap();

    let st = status(Harness::Codex, home.path());
    assert!(!st.installed);
    assert!(st.detail.unwrap().contains("other-tool"));
    let err = install(Harness::Codex, home.path(), exe()).unwrap_err();
    assert!(err.contains("other-tool"), "{err}");
    assert!(!uninstall(Harness::Codex, home.path()).unwrap(), "not ours");
    assert_eq!(read(&path), before);
}

#[test]
fn our_notify_programs() {
    let ours = |words: &[&str]| {
        let mut array = toml_edit::Array::new();
        for w in words {
            array.push(*w);
        }
        is_our_notify(&toml_edit::value(array))
    };
    assert!(ours(&[EXE, "--agent-hook", "codex"]));
    assert!(ours(&[
        "/Applications/Dint Voice Dev.app/Contents/MacOS/Dint Voice Dev",
        "--agent-hook",
        "codex"
    ]));
    assert!(ours(&["/x/dint-voice-dev", "--agent-hook", "codex"]));
    assert!(ours(&["/x/Dint Voice", "--agent-hook", "codex"]));
    assert!(ours(&["/x/DINT-VOICE.exe", "--agent-hook", "codex"]));
    assert!(ours(&["/x/dint-agents", "hook", "codex"]));
    assert!(ours(&["dint-agents", "hook", "codex"]));
    assert!(!ours(&["/usr/bin/other-tool", "--agent-hook", "codex"]));
    assert!(!ours(&["/x/dint-voice", "codex"]));
    assert!(!ours(&["/usr/bin/other-tool", "/x/dint-agents", "hook"]));
    assert!(!ours(&["/x/dint-agents", "other"]));
    assert!(!ours(&[]));
}
