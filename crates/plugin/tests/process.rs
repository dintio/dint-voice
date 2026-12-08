//! End-to-end tests against the reference process plugin binary.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use dint_plugin::process::ProcessPlugin;
use dint_plugin::*;

const EXAMPLE_BIN: &str = env!("CARGO_BIN_EXE_dint-plugin-example");

fn manifest(timeout_ms: u64) -> PluginManifest {
    PluginManifest::parse(&format!(
        r#"
id = "com.example.reference"
name = "Reference"
version = "0.1.0"
api = "^0.1"
permissions = ["read-transcripts"]

[runtime]
type = "process"
command = {EXAMPLE_BIN:?}
timeout_ms = {timeout_ms}

[[provides]]
type = "text-processor"
stage = "style"

[[provides]]
type = "voice-command"

[[provides]]
type = "event-subscriber"
events = ["app.started"]

[[settings]]
key = "shout"
label = "Shout"
kind = "bool"
"#
    ))
    .unwrap()
}

fn load(timeout_ms: u64, settings: HashMap<String, serde_json::Value>) -> Registry {
    let dir = std::env::temp_dir();
    let plugin = ProcessPlugin::new(&dir, manifest(timeout_ms), settings, dir.clone()).unwrap();
    let mut reg = Registry::new();
    reg.load(Arc::new(plugin)).unwrap();
    reg
}

#[test]
fn process_plugin_processes_text_matches_commands_and_receives_events() {
    let mut reg = load(5_000, HashMap::new());
    let info: Vec<_> = reg.plugins().collect();
    assert_eq!(info[0].capabilities, ["text-processor", "voice-command", "event-subscriber"]);

    let out = reg.run_pipeline("welkom bij dint", &TextContext::default(), None);
    assert_eq!(out.text, "welkom bij Dint");
    assert_eq!(out.changed_by, ["com.example.reference/text-processor-0"]);

    let (_, action) = reg.match_command("zeg hallo", &TextContext::default()).unwrap();
    assert_eq!(action, CommandAction::InsertText { text: "Hallo!".into() });
    assert!(reg.match_command("iets anders", &TextContext::default()).is_none());

    assert!(reg.emit(&Event::AppStarted { version: "0.1.0".into() }).is_empty());

    // A plugin error is reported and the text passes through unchanged.
    let out = reg.run_pipeline("this will fail", &TextContext::default(), None);
    assert_eq!(out.text, "this will fail");
    assert_eq!(out.errors[0].1, "cannot process");

    reg.shutdown();
}

#[test]
fn settings_are_passed_on_initialize() {
    let reg = load(5_000, HashMap::from([("shout".to_string(), serde_json::Value::Bool(true))]));
    assert_eq!(reg.run_pipeline("dint", &TextContext::default(), None).text, "DINT");
}

#[test]
fn hanging_plugin_times_out_and_restarts() {
    let reg = load(300, HashMap::new());
    let t = Instant::now();
    let out = reg.run_pipeline("sleep please", &TextContext::default(), None);
    assert!(t.elapsed().as_secs() < 5, "timed out quickly");
    assert_eq!(out.text, "sleep please");
    assert!(out.errors[0].1.contains("did not answer"), "{:?}", out.errors);

    // Next call restarts the process transparently.
    assert_eq!(reg.run_pipeline("dint", &TextContext::default(), None).text, "Dint");
}

#[test]
fn missing_executable_fails_at_load() {
    let mut m = manifest(1000);
    m.runtime = Runtime::Process { command: "./does-not-exist".into(), args: vec![], timeout_ms: 1000 };
    let dir = std::env::temp_dir();
    let plugin = ProcessPlugin::new(&dir, m, HashMap::new(), dir.clone()).unwrap();
    let err = Registry::new().load(Arc::new(plugin)).unwrap_err();
    assert!(matches!(err, PluginError::Process(_)), "{err}");
}
