//! Runs the Python example from docs/PLUGINS.md when python3 is available.
//! The test extracts the example from the docs, so the docs cannot drift.

use std::collections::HashMap;
use std::sync::Arc;

use dint_plugin::process::ProcessPlugin;
use dint_plugin::*;

#[test]
fn python_example_from_docs_works() {
    let has_python =
        std::process::Command::new("python3").arg("--version").output().is_ok_and(|o| o.status.success());
    if !has_python {
        eprintln!("python3 not found, skipping");
        return;
    }
    // Git on Windows may check the docs out with CRLF line endings.
    let doc = include_str!("../../../docs/PLUGINS.md").replace("\r\n", "\n");
    let start = doc.find("```python\n").expect("python example") + "```python\n".len();
    let code = &doc[start..start + doc[start..].find("```").unwrap()];
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("jira_keys.py"), code).unwrap();

    let toml_start = doc.find("```toml\n").unwrap() + "```toml\n".len();
    let manifest_src = &doc[toml_start..toml_start + doc[toml_start..].find("```").unwrap()];
    let mut manifest = PluginManifest::parse(manifest_src).expect("manifest in docs parses");
    manifest.runtime =
        Runtime::Process { command: "python3".into(), args: vec!["jira_keys.py".into()], timeout_ms: 5000 };

    let settings = HashMap::from([("project".to_string(), serde_json::json!("DINT"))]);
    let plugin = ProcessPlugin::new(dir.path(), manifest, settings, dir.path().into()).unwrap();
    let mut reg = Registry::new();
    reg.load(Arc::new(plugin)).unwrap();

    let out = reg.run_pipeline("zie dint 123 en DINT-7", &TextContext::default(), None);
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!(out.text, "zie DINT-123 en DINT-7");
    assert!(reg.emit(&Event::AppStarted { version: "x".into() }).is_empty());
    reg.shutdown();
}
