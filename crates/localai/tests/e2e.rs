//! End to end against the real llama.cpp server (downloads the 17 MB runtime).
//! Run with a model file at hand:
//! `DINT_LOCALAI_MODEL=/path/Qwen3.5-2B-Q4_K_M.gguf cargo test -p dint-localai --test e2e -- --ignored`

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use dint_localai::{LocalAi, LocalProvider};
use dint_plugin::{CompletionRequest, LlmProvider, Message, Role};

#[test]
#[ignore = "downloads llama.cpp and needs DINT_LOCALAI_MODEL"]
fn completes_with_a_local_model() {
    let Ok(src) = std::env::var("DINT_LOCALAI_MODEL") else { return };
    let dir = tempfile::tempdir().unwrap();
    let ai = Arc::new(LocalAi::new(dir.path().join("local ai")));
    let m = dint_localai::catalog()
        .into_iter()
        .find(|m| src.ends_with(&m.file))
        .expect("DINT_LOCALAI_MODEL must be a catalog file");
    std::fs::create_dir_all(ai.models_dir()).unwrap();
    std::fs::hard_link(&src, ai.model_path(&m))
        .or_else(|_| std::fs::copy(&src, ai.model_path(&m)).map(|_| ()))
        .unwrap();
    assert!(ai.is_installed(&m.id));

    // Runtime download + verify + unpack (the model is already there).
    ai.download(&m.id, &mut |_, _, _| {}, &AtomicBool::new(false)).unwrap();
    assert!(ai.runtime_installed());

    let p = LocalProvider::new(ai.clone(), &Default::default());
    assert_eq!(p.models().unwrap().len(), 1);
    let req = CompletionRequest {
        model: m.id.clone(),
        messages: vec![
            Message::text(Role::System, "Fix the grammar. Reply with the sentence only."),
            Message::text(Role::User, "um so i goes to the the store yesterday"),
        ],
        max_tokens: Some(60),
        temperature: Some(0.0),
        json_schema: None,
    };
    let r = p.complete(&req).unwrap();
    eprintln!("answer: {}", r.text);
    assert!(r.text.to_lowercase().contains("store"), "{}", r.text);
    assert!(ai.is_running());

    // Delete restarts; the next call has no model left and says so.
    ai.delete(&m.id).unwrap();
    assert!(!ai.is_running());
    assert!(p.complete(&req).unwrap_err().to_string().contains("not downloaded"));
    ai.shutdown();
}
