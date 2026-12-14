//! Find chat models that are already on this computer, so onboarding can use
//! one instead of downloading a new model:
//!
//! * models Dint Voice downloaded before (`dint-local`),
//! * models served right now by Ollama (`127.0.0.1:11434`) or LM Studio
//!   (`127.0.0.1:1234`),
//! * models in Ollama's and LM Studio's folders while the app is not running.
//!
//! Everything stays local: only loopback requests (short timeouts) and
//! directory listings. Nothing is loaded or started.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::{LocalAi, PROVIDER_ID, catalog};

const OLLAMA: &str = "ollama";
const LMSTUDIO: &str = "lmstudio";
const OLLAMA_URL: &str = "http://127.0.0.1:11434";
const LMSTUDIO_URL: &str = "http://127.0.0.1:1234";
/// Loopback probes: a server that is up answers in milliseconds.
const PROBE_TIMEOUT: Duration = Duration::from_millis(800);
/// Fraction of the memory a model file may take to still run comfortably.
const RAM_SHARE: f64 = 0.6;

/// A chat model found on this computer.
#[derive(Debug, Clone, PartialEq)]
pub struct FoundModel {
    /// AI provider id that runs it: `dint-local`, `ollama` or `lmstudio`.
    pub provider: String,
    /// Model id to save in the AI settings.
    pub model: String,
    pub name: String,
    pub size_bytes: Option<u64>,
    /// Usable right away (Dint's own model, or the app's server answered).
    pub ready: bool,
    /// Fits this computer's memory (unknown size counts as fitting).
    pub fits: bool,
}

/// Result of a scan; `best` indexes into `found`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Discovery {
    pub found: Vec<FoundModel>,
    pub best: Option<u32>,
}

/// Where to look; [`Sources::system`] for the real computer, tests point it elsewhere.
#[derive(Debug, Clone)]
pub struct Sources {
    pub ollama_url: Option<String>,
    pub lmstudio_url: Option<String>,
    pub ollama_dirs: Vec<PathBuf>,
    pub lmstudio_dirs: Vec<PathBuf>,
}

impl Sources {
    pub fn system() -> Self {
        let home = home_dir();
        let mut ollama_dirs = Vec::new();
        if let Some(d) = std::env::var_os("OLLAMA_MODELS").filter(|d| !d.is_empty()) {
            ollama_dirs.push(PathBuf::from(d));
        }
        let mut lmstudio_dirs = Vec::new();
        if let Some(h) = &home {
            ollama_dirs.push(h.join(".ollama/models"));
            lmstudio_dirs.push(h.join(".lmstudio/models"));
            lmstudio_dirs.push(h.join(".cache/lm-studio/models"));
        }
        Self {
            ollama_url: Some(OLLAMA_URL.into()),
            lmstudio_url: Some(LMSTUDIO_URL.into()),
            ollama_dirs,
            lmstudio_dirs,
        }
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// Scan this computer. Takes at most about two probe timeouts plus disk listing.
pub fn scan(ai: &LocalAi, ram_gb: f64) -> Discovery {
    let own: Vec<FoundModel> = catalog()
        .into_iter()
        .filter(|m| ai.is_installed(m.id))
        .map(|m| FoundModel {
            provider: PROVIDER_ID.into(),
            model: m.id.into(),
            name: m.name.into(),
            size_bytes: Some(m.size_bytes),
            ready: true,
            fits: true,
        })
        .collect();
    scan_with(own, &Sources::system(), ram_gb)
}

/// [`scan`] with Dint's own installed models given and other sources injected.
pub fn scan_with(own: Vec<FoundModel>, src: &Sources, ram_gb: f64) -> Discovery {
    let (ollama_live, lms_live) = std::thread::scope(|s| {
        let o = s.spawn(|| src.ollama_url.as_deref().and_then(|u| get_json(&format!("{u}/api/tags"))));
        let l = s.spawn(|| src.lmstudio_url.as_deref().and_then(|u| get_json(&format!("{u}/v1/models"))));
        (o.join().ok().flatten(), l.join().ok().flatten())
    });

    let mut found = own;
    // Ollama: the server's list when it runs, else its manifests on disk.
    match ollama_live.as_ref().map(parse_ollama_tags) {
        Some(list) => found.extend(list.into_iter().map(|(m, size)| ext(OLLAMA, m, size, true))),
        None => {
            for d in &src.ollama_dirs {
                found.extend(ollama_on_disk(d).into_iter().map(|(m, size)| ext(OLLAMA, m, size, false)));
            }
        }
    }
    // LM Studio: only the server's ids are reliable model names; files on
    // disk are shown so the user knows to start LM Studio's server.
    match lms_live.as_ref().map(parse_openai_models) {
        Some(list) => found.extend(list.into_iter().map(|m| ext(LMSTUDIO, m, None, true))),
        None => {
            for d in &src.lmstudio_dirs {
                found
                    .extend(gguf_on_disk(d).into_iter().map(|(m, size)| ext(LMSTUDIO, m, Some(size), false)));
            }
        }
    }

    let mut seen = std::collections::HashSet::new();
    found.retain(|m| is_chat_model(&m.model) && seen.insert((m.provider.clone(), m.model.clone())));
    for m in &mut found {
        m.fits = fits(m.size_bytes, ram_gb);
    }
    let best = pick_best(&found).map(|i| i as u32);
    Discovery { found, best }
}

fn ext(provider: &str, model: String, size_bytes: Option<u64>, ready: bool) -> FoundModel {
    let name = model.clone();
    FoundModel { provider: provider.into(), model, name, size_bytes, ready, fits: true }
}

fn fits(size: Option<u64>, ram_gb: f64) -> bool {
    match size {
        Some(b) if ram_gb > 0.0 => (b as f64 / 1e9) <= (ram_gb + 0.5) * RAM_SHARE,
        // Unknown size or unknown memory: do not hide the model.
        _ => true,
    }
}

/// Embedding, reranker, vision-projector and speech models cannot write text.
fn is_chat_model(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    !["embed", "rerank", "mmproj", "whisper", "bge-", "nomic-bert"].iter().any(|w| id.contains(w))
}

/// Best choice: usable now, fits memory, Dint's own model, then the largest
/// that fits (bigger is better at summaries) up to ~8 GB (still fast enough
/// for every dictation).
pub fn pick_best(found: &[FoundModel]) -> Option<usize> {
    const FAST_ENOUGH: u64 = 8_000_000_000;
    found
        .iter()
        .enumerate()
        .filter(|(_, m)| m.fits && m.ready)
        .max_by_key(|(i, m)| {
            let size = m.size_bytes.unwrap_or(0);
            (
                m.provider == PROVIDER_ID,
                size <= FAST_ENOUGH,
                if size <= FAST_ENOUGH { size } else { u64::MAX - size },
                std::cmp::Reverse(*i),
            )
        })
        .map(|(i, _)| i)
}

fn get_json(url: &str) -> Option<Value> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(PROBE_TIMEOUT))
        // Loopback only: never route the probe through an HTTP(S)_PROXY.
        .proxy(None)
        .build()
        .into();
    let mut resp = agent.get(url).call().ok()?;
    if resp.status() != 200 {
        return None;
    }
    serde_json::from_str(&resp.body_mut().read_to_string().ok()?).ok()
}

/// Ollama cloud models (`gpt-oss:120b-cloud`) run on ollama.com, not here.
fn is_ollama_cloud(name: &str) -> bool {
    let tag = name.rsplit_once(':').map_or(name, |(_, t)| t);
    tag == "cloud" || tag.ends_with("-cloud")
}

/// Ollama `/api/tags`: `{"models":[{"name":"llama3.2:latest","size":2019393189}]}`.
/// Cloud models (`remote_host`/`remote_model`, `…-cloud` tags) are left out:
/// the Local option promises that nothing leaves the computer.
pub fn parse_ollama_tags(v: &Value) -> Vec<(String, Option<u64>)> {
    v.get("models")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|m| {
                    if m.get("remote_host").is_some() || m.get("remote_model").is_some() {
                        return None;
                    }
                    let name = m.get("name").or_else(|| m.get("model")).and_then(Value::as_str)?;
                    if is_ollama_cloud(name) {
                        return None;
                    }
                    Some((name.to_owned(), m.get("size").and_then(Value::as_u64)))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// OpenAI-style `/v1/models`: `{"data":[{"id":"qwen2.5-7b-instruct"}]}`.
pub fn parse_openai_models(v: &Value) -> Vec<String> {
    v.get("data")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|m| m.get("id").and_then(Value::as_str)).map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Ollama manifests: `<dir>/manifests/<registry>/<namespace>/<model>/<tag>`.
/// Library models are named `model:tag`, others `namespace/model:tag`.
pub fn ollama_on_disk(dir: &Path) -> Vec<(String, Option<u64>)> {
    let mut out = Vec::new();
    let Ok(registries) = std::fs::read_dir(dir.join("manifests")) else { return out };
    for reg in registries.flatten() {
        let registry = reg.file_name().to_string_lossy().into_owned();
        for ns in read_dirs(&reg.path()) {
            let namespace = ns.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            for model in read_dirs(&ns) {
                let name = model.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let Ok(tags) = std::fs::read_dir(&model) else { continue };
                for tag in tags.flatten().filter(|t| t.path().is_file()) {
                    let tag_name = tag.file_name().to_string_lossy().into_owned();
                    let base = if registry == "registry.ollama.ai" && namespace == "library" {
                        name.clone()
                    } else if registry == "registry.ollama.ai" {
                        format!("{namespace}/{name}")
                    } else {
                        format!("{registry}/{namespace}/{name}")
                    };
                    let full = format!("{base}:{tag_name}");
                    // No weights layer = a cloud model (or a broken pull).
                    let size = std::fs::read_to_string(tag.path())
                        .ok()
                        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                        .and_then(|v| ollama_model_size(&v));
                    if let Some(size) = size.filter(|_| !is_ollama_cloud(&full)) {
                        out.push((full, Some(size)));
                    }
                }
            }
        }
    }
    out.sort();
    out
}

fn ollama_model_size(manifest: &Value) -> Option<u64> {
    manifest.get("layers")?.as_array()?.iter().find_map(|l| {
        (l.get("mediaType")?.as_str()? == "application/vnd.ollama.image.model")
            .then(|| l.get("size")?.as_u64())?
    })
}

fn read_dirs(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|r| r.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect())
        .unwrap_or_default()
}

/// `model-00002-of-00003.gguf`: only the first shard names the model.
fn is_later_shard(file: &str) -> bool {
    let Some(pos) = file.find("-of-") else { return false };
    let part = &file[..pos];
    let n = part.len() - part.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    n > 0 && part[..part.len() - n].ends_with('-') && part[part.len() - n..].trim_start_matches('0') != "1"
}

/// `.gguf` files up to three folders deep (`publisher/repo/file.gguf`),
/// named `publisher/repo` like LM Studio shows them; the first shard counts.
pub fn gguf_on_disk(dir: &Path) -> Vec<(String, u64)> {
    fn walk(root: &Path, dir: &Path, depth: u32, out: &mut Vec<(String, u64)>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                if depth < 3 {
                    walk(root, &p, depth + 1, out);
                }
                continue;
            }
            let file = p.file_name().map(|f| f.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            let shard = is_later_shard(&file);
            if !file.ends_with(".gguf") || shard || !is_chat_model(&file) {
                continue;
            }
            let rel = p
                .parent()
                .and_then(|d| d.strip_prefix(root).ok())
                .map(|r| r.to_string_lossy().replace('\\', "/"));
            let name = match rel.filter(|r| !r.is_empty()) {
                Some(r) => r,
                None => file.trim_end_matches(".gguf").to_owned(),
            };
            out.push((name, e.metadata().map(|m| m.len()).unwrap_or(0)));
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, 0, &mut out);
    out.sort();
    out.dedup_by(|a, b| a.0 == b.0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn m(provider: &str, model: &str, gb: f64, ready: bool) -> FoundModel {
        FoundModel {
            provider: provider.into(),
            model: model.into(),
            name: model.into(),
            size_bytes: Some((gb * 1e9) as u64),
            ready,
            fits: true,
        }
    }

    fn no_servers() -> Sources {
        Sources { ollama_url: None, lmstudio_url: None, ollama_dirs: vec![], lmstudio_dirs: vec![] }
    }

    #[test]
    fn parses_server_lists() {
        let tags = json!({"models":[{"name":"llama3.2:latest","size":2019393189u64},{"model":"qwen3:4b"}]});
        assert_eq!(
            parse_ollama_tags(&tags),
            vec![("llama3.2:latest".into(), Some(2019393189)), ("qwen3:4b".into(), None)]
        );
        assert!(parse_ollama_tags(&json!({"error":"x"})).is_empty());
        let cloud = json!({"models":[
            {"name":"gpt-oss:120b-cloud","size":384,"remote_host":"https://ollama.com:443","remote_model":"gpt-oss:120b"},
            {"name":"deepseek-v3.1:671b-cloud","size":400},
            {"name":"kimi:cloud"},
            {"name":"qwen3:4b","size":2500000000u64}]});
        assert_eq!(
            parse_ollama_tags(&cloud),
            vec![("qwen3:4b".into(), Some(2500000000))],
            "cloud models are not local"
        );
        let models = json!({"data":[{"id":"qwen2.5-7b-instruct"},{"id":"text-embedding-nomic"}]});
        assert_eq!(parse_openai_models(&models), vec!["qwen2.5-7b-instruct", "text-embedding-nomic"]);
    }

    #[test]
    fn finds_ollama_and_lmstudio_models_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let ollama = dir.path().join("ollama");
        let lib = ollama.join("manifests/registry.ollama.ai/library/llama3.2");
        std::fs::create_dir_all(&lib).unwrap();
        let manifest = json!({"layers":[
            {"mediaType":"application/vnd.ollama.image.template","size":10},
            {"mediaType":"application/vnd.ollama.image.model","size":2019393189u64}]});
        std::fs::write(lib.join("latest"), manifest.to_string()).unwrap();
        let user = ollama.join("manifests/registry.ollama.ai/someone/tiny");
        std::fs::create_dir_all(&user).unwrap();
        let tiny = json!({"layers":[{"mediaType":"application/vnd.ollama.image.model","size":500}]});
        std::fs::write(user.join("q4"), tiny.to_string()).unwrap();
        // Cloud model: no weights layer on disk.
        let cloud = ollama.join("manifests/registry.ollama.ai/library/gpt-oss");
        std::fs::create_dir_all(&cloud).unwrap();
        std::fs::write(
            cloud.join("120b-cloud"),
            json!({"layers":[{"mediaType":"application/vnd.ollama.image.params","size":20}]}).to_string(),
        )
        .unwrap();
        assert_eq!(
            ollama_on_disk(&ollama),
            vec![("llama3.2:latest".into(), Some(2019393189)), ("someone/tiny:q4".into(), Some(500))]
        );

        let lms = dir.path().join("lms");
        let repo = lms.join("lmstudio-community/Qwen2.5-7B-Instruct-GGUF");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("Qwen2.5-7B-Instruct-Q4_K_M.gguf"), [0u8; 16]).unwrap();
        std::fs::write(repo.join("mmproj-model-f16.gguf"), [0u8; 4]).unwrap();
        let sharded = lms.join("bartowski/Big-GGUF");
        std::fs::create_dir_all(&sharded).unwrap();
        std::fs::write(sharded.join("big-Q4-00001-of-00002.gguf"), [0u8; 8]).unwrap();
        std::fs::write(sharded.join("big-Q4-00002-of-00002.gguf"), [0u8; 9]).unwrap();
        let emb = lms.join("nomic-ai/nomic-embed-text-v1.5-GGUF");
        std::fs::create_dir_all(&emb).unwrap();
        std::fs::write(emb.join("nomic-embed-text-v1.5.Q4_K_M.gguf"), [0u8; 4]).unwrap();
        assert_eq!(
            gguf_on_disk(&lms),
            vec![
                ("bartowski/Big-GGUF".into(), 8),
                ("lmstudio-community/Qwen2.5-7B-Instruct-GGUF".into(), 16)
            ]
        );
        assert!(gguf_on_disk(&dir.path().join("missing")).is_empty());

        let src = Sources { ollama_dirs: vec![ollama], lmstudio_dirs: vec![lms], ..no_servers() };
        let d = scan_with(vec![], &src, 16.0);
        assert_eq!(d.found.len(), 4);
        assert!(d.found.iter().all(|m| !m.ready), "nothing is running");
        assert_eq!(d.best, None, "files alone are not usable yet");
    }

    #[test]
    fn prefers_usable_fitting_models() {
        // Dint's own model wins: no other app needed.
        let found = vec![m(OLLAMA, "llama3.1:8b", 4.9, true), m(PROVIDER_ID, "qwen3.5-2b", 1.3, true)];
        assert_eq!(pick_best(&found), Some(1));
        // Otherwise the largest running model that is still fast enough.
        let found = vec![
            m(OLLAMA, "llama3.2:1b", 1.3, true),
            m(OLLAMA, "llama3.1:8b", 4.9, true),
            m(OLLAMA, "qwen2.5:32b", 19.0, true),
            m(LMSTUDIO, "big-on-disk", 6.0, false),
        ];
        assert_eq!(pick_best(&found), Some(1));
        let mut too_big = m(OLLAMA, "llama3.1:8b", 4.9, true);
        too_big.fits = false;
        assert_eq!(pick_best(&[too_big]), None);
        assert_eq!(pick_best(&[]), None);
    }

    #[test]
    fn memory_and_kind_filters() {
        assert!(fits(Some(4_900_000_000), 16.0));
        assert!(fits(Some(4_900_000_000), 7.8), "an 8B Q4 still runs on 8 GB");
        assert!(!fits(Some(6_000_000_000), 7.8));
        assert!(fits(None, 4.0) && fits(Some(u64::MAX), 0.0), "unknown counts as fitting");
        assert!(!is_chat_model("nomic-embed-text:latest"));
        assert!(!is_chat_model("bge-reranker"));
        assert!(is_chat_model("llama3.2:latest"));
        assert!(!is_later_shard("big-q4-00001-of-00002.gguf"));
        assert!(is_later_shard("big-q4-00002-of-00002.gguf"));
        assert!(!is_later_shard("one-of-a-kind-q4.gguf"));

        let own = vec![m(PROVIDER_ID, "qwen3.5-2b", 1.3, true), m(PROVIDER_ID, "qwen3.5-2b", 1.3, true)];
        let d = scan_with(own, &no_servers(), 8.0);
        assert_eq!((d.found.len(), d.best), (1, Some(0)), "duplicates removed");
    }
}
