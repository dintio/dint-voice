//! The top local chat models for this computer, from Hugging Face.
//!
//! Lists the most downloaded GGUF repos of a few trusted publishers, keeps
//! chat models with a single-file Q4_K_M build that fits this computer's
//! memory, groups the same base model from different publishers (their
//! downloads add up) and keeps the [`TOP`] most popular. Every entry is
//! pinned to the repo revision and the file's SHA-256 from the Hugging Face
//! API, so a download is verified exactly like a built-in model.
//!
//! The result is cached in `<root>/online-models.json` and refreshed when it
//! is older than [`MAX_AGE_SECS`]; models that were downloaded stay known
//! after they drop out of the list.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::catalog::{self, LocalModel, valid_id};

/// Public Hugging Face API (no account needed).
pub const HF_URL: &str = "https://huggingface.co";
/// Publishers whose GGUF builds are listed (well-known llama.cpp quantizers).
pub const PUBLISHERS: [&str; 3] = ["unsloth", "ggml-org", "bartowski"];
/// Models in the list.
pub const TOP: usize = 10;
/// The list is fetched again when it is older than this.
pub const MAX_AGE_SECS: u64 = 24 * 3600;
/// Repos per publisher to look at (sorted by downloads).
const PER_PUBLISHER: u32 = 100;
/// At most this many file lookups per refresh (HF allows 500 requests / 5 min).
const MAX_LOOKUPS: usize = 40;
/// The recommendation (onboarding's suggested download) is at most this big.
const RECOMMEND_MAX_BYTES: u64 = 10_000_000_000;
const CACHE_FILE: &str = "online-models.json";
const TIMEOUT: Duration = Duration::from_secs(20);
/// Fraction of the memory a model file may take to still run comfortably
/// (same rule as models found on disk).
const RAM_SHARE: f64 = 0.6;
/// Up to this many GB of weights read per token, a model answers fast
/// enough for every dictation (MoE models count their active part only).
const FAST_GB: f64 = 3.5;
/// Up to this many, still fine for summaries and occasional cleanup.
const MEDIUM_GB: f64 = 12.0;
/// Context window given to models from the list.
const CTX: u32 = 32_768;

/// Names that are not general chat models (code, vision-only, speech,
/// image/video generation, embeddings, medical, uncensored, reasoning-only
/// distills, speculative-decoding heads).
const SKIP_WORDS: [&str; 22] = [
    "coder",
    "embed",
    "rerank",
    "ocr",
    "asr",
    "tts",
    "whisper",
    "voxtral",
    "image",
    "video",
    "flux",
    "ltx",
    "omni",
    "medgemma",
    "uncensored",
    "abliterated",
    "guard",
    "distill",
    "mtp",
    "-base",
    "qat-mobile",
    "-vl-",
];

/// The cached list.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OnlineList {
    /// Unix seconds of the fetch.
    pub fetched_at: u64,
    /// Memory the list was made for (GB).
    pub ram_gb: f64,
    /// Ids of the top models, most popular first.
    pub top: Vec<String>,
    /// The one model to suggest.
    pub recommended: Option<String>,
    /// Downloads in the last 30 days, per id (all publishers together).
    pub downloads: BTreeMap<String, u64>,
    /// Every model in `top`, plus earlier ones that are still downloaded.
    pub models: Vec<LocalModel>,
}

impl OnlineList {
    pub fn find(&self, id: &str) -> Option<&LocalModel> {
        self.models.iter().find(|m| m.id == id)
    }

    /// Fetched long enough ago, or for a different amount of memory.
    pub fn is_stale(&self, now: u64, ram_gb: f64) -> bool {
        // A time in the future (clock changed) counts as stale too.
        self.fetched_at > now || now - self.fetched_at >= MAX_AGE_SECS || (self.ram_gb - ram_gb).abs() > 1.0
    }
}

/// One base model and the publisher repo to download it from.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    /// `Qwen/Qwen3.5-9B` (lower-case key for grouping is derived from it).
    pub base: String,
    /// `unsloth/Qwen3.5-9B-GGUF`
    pub repo: String,
    /// Repo revision (commit).
    pub sha: String,
    /// The Q4_K_M file at the repo root.
    pub file: String,
    /// Downloads of every publisher's repo of this base model.
    pub downloads: u64,
    pub license: String,
}

/// `cache` under the local-AI root.
pub fn cache_path(root: &Path) -> PathBuf {
    root.join(CACHE_FILE)
}

pub fn load(root: &Path) -> Option<OnlineList> {
    let text = std::fs::read_to_string(cache_path(root)).ok()?;
    let list: OnlineList = serde_json::from_str(&text).ok()?;
    // Never trust a cache entry the download path would reject.
    list.models.iter().all(safe_model).then_some(list)
}

pub fn save(root: &Path, list: &OnlineList) -> std::io::Result<()> {
    std::fs::create_dir_all(root)?;
    let path = cache_path(root);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(list).map_err(std::io::Error::other)?)?;
    std::fs::rename(tmp, path)
}

/// Chat-model candidates from the publishers' repo lists
/// (`/api/models?author=…&filter=gguf&full=true`), most downloaded first.
/// Publishers earlier in `lists` win as the download source of a base model.
pub fn candidates(lists: &[Value]) -> Vec<Candidate> {
    let mut by_base: Vec<(String, Candidate)> = Vec::new();
    for list in lists {
        let Some(repos) = list.as_array() else { continue };
        for r in repos {
            let Some(repo) = r.get("id").and_then(Value::as_str) else { continue };
            if !safe_repo(repo) || !is_chat_repo(r, repo) {
                continue;
            }
            let downloads = r.get("downloads").and_then(Value::as_u64).unwrap_or(0);
            let base = base_model(r).unwrap_or_else(|| repo_model_name(repo));
            let key = base.to_ascii_lowercase();
            let file = q4_file(r);
            let sha = r.get("sha").and_then(Value::as_str).filter(|s| is_hex(s, 40)).map(str::to_owned);
            match by_base.iter_mut().find(|(k, _)| *k == key) {
                Some((_, c)) => {
                    c.downloads += downloads;
                    // A later publisher only fills in when the first has no usable file.
                    if c.file.is_empty()
                        && let (Some(f), Some(s)) = (file, sha)
                    {
                        c.repo = repo.to_owned();
                        c.file = f;
                        c.sha = s;
                    }
                }
                None => by_base.push((
                    key,
                    Candidate {
                        base,
                        repo: repo.to_owned(),
                        sha: sha.unwrap_or_default(),
                        file: file.unwrap_or_default(),
                        downloads,
                        license: license(r),
                    },
                )),
            }
        }
    }
    let mut out: Vec<Candidate> =
        by_base.into_iter().map(|(_, c)| c).filter(|c| !c.file.is_empty() && !c.sha.is_empty()).collect();
    out.sort_by(|a, b| b.downloads.cmp(&a.downloads).then_with(|| a.base.cmp(&b.base)));
    out
}

fn is_chat_repo(r: &Value, repo: &str) -> bool {
    let pipeline = r.get("pipeline_tag").and_then(Value::as_str);
    if !matches!(pipeline, None | Some("text-generation" | "image-text-to-text")) {
        return false;
    }
    if r.get("gated").is_some_and(|g| g != &Value::Bool(false))
        || r.get("private") == Some(&Value::Bool(true))
    {
        return false;
    }
    let name = repo.to_ascii_lowercase();
    !SKIP_WORDS.iter().any(|w| name.contains(w))
}

/// `base_model:quantized:Qwen/Qwen3.5-9B` (or `base_model:Qwen/Qwen3.5-9B`).
fn base_model(r: &Value) -> Option<String> {
    let tags: Vec<&str> = r.get("tags")?.as_array()?.iter().filter_map(Value::as_str).collect();
    let pick = |prefix: &str| tags.iter().find_map(|t| t.strip_prefix(prefix)).filter(|b| b.contains('/'));
    pick("base_model:quantized:").or_else(|| pick("base_model:")).map(str::to_owned)
}

/// `bartowski/Qwen_Qwen3.5-9B-GGUF` → `Qwen/Qwen3.5-9B`-like key without an org.
fn repo_model_name(repo: &str) -> String {
    let name = repo.rsplit('/').next().unwrap_or(repo);
    let name = name.strip_suffix("-GGUF").or_else(|| name.strip_suffix("-gguf")).unwrap_or(name);
    name.rsplit('_').next().unwrap_or(name).to_owned()
}

fn license(r: &Value) -> String {
    r.get("tags")
        .and_then(Value::as_array)
        .and_then(|t| t.iter().filter_map(Value::as_str).find_map(|t| t.strip_prefix("license:")))
        .unwrap_or("see model page")
        .to_owned()
}

/// The single-file Q4_K_M build at the repo root (plain before `UD-`).
fn q4_file(r: &Value) -> Option<String> {
    let files: Vec<&str> = r
        .get("siblings")?
        .as_array()?
        .iter()
        .filter_map(|s| s.get("rfilename").and_then(Value::as_str))
        .filter(|f| safe_file(f) && f.ends_with("Q4_K_M.gguf") && !f.to_ascii_lowercase().contains("mmproj"))
        .collect();
    let plain = files.iter().find(|f| f.ends_with("-Q4_K_M.gguf") && !f.ends_with("-UD-Q4_K_M.gguf"));
    plain.or_else(|| files.first()).map(|f| (*f).to_owned())
}

/// Size and SHA-256 of `file` from `/api/models/<repo>/tree/<sha>`.
pub fn parse_tree(v: &Value, file: &str) -> Option<(u64, String)> {
    let e = v.as_array()?.iter().find(|e| e.get("path").and_then(Value::as_str) == Some(file))?;
    let lfs = e.get("lfs")?;
    let sha = lfs.get("oid").or_else(|| lfs.get("sha256")).and_then(Value::as_str)?;
    let size = lfs.get("size").or_else(|| e.get("size")).and_then(Value::as_u64)?;
    (is_hex(sha, 64) && size > 0).then(|| (size, sha.to_ascii_lowercase()))
}

/// GB of weights read per generated token: MoE (`35B-A3B`) reads its active part.
pub fn speed_gb(name: &str, size_bytes: u64) -> f64 {
    let gb = size_bytes as f64 / 1e9;
    let lower = name.to_ascii_lowercase();
    let params = |s: &str| s.strip_suffix('b').and_then(|n| n.parse::<f64>().ok());
    let parts: Vec<&str> = lower.split(['-', '_']).collect();
    for w in parts.windows(2) {
        if let (Some(total), Some(active)) = (params(w[0]), w[1].strip_prefix('a').and_then(params))
            && total > 0.0
            && active > 0.0
            && active < total
        {
            return gb * active / total;
        }
    }
    gb
}

/// Tasks a model is good at, best first, from how fast it answers.
pub fn good_for(speed_gb: f64) -> Vec<String> {
    let v: &[&str] = if speed_gb <= FAST_GB {
        &["cleanup", "autocorrect", "summary"]
    } else if speed_gb <= MEDIUM_GB {
        &["summary", "cleanup", "autocorrect"]
    } else {
        &["summary"]
    };
    v.iter().map(|s| (*s).to_owned()).collect()
}

/// Fits comfortably in `ram_gb` (unknown memory: everything up to 8 GB).
pub fn fits(size_bytes: u64, ram_gb: f64) -> bool {
    let ram = if ram_gb > 0.0 { ram_gb } else { 8.0 };
    size_bytes as f64 / 1e9 <= (ram + 0.5) * RAM_SHARE
}

/// A model entry for a candidate whose file is `size_bytes` with `sha256`.
/// A built-in model with the same id or file wins (it is pinned and described).
pub fn model_for(c: &Candidate, size_bytes: u64, sha256: &str) -> Option<LocalModel> {
    let name = c.base.rsplit('/').next().unwrap_or(&c.base).to_owned();
    let id = model_id(&name);
    if let Some(b) = catalog::catalog().into_iter().find(|b| b.id == id || b.file == c.file) {
        return Some(b);
    }
    let speed = speed_gb(&name, size_bytes);
    let description = if speed <= FAST_GB {
        "Fast enough for every dictation."
    } else if speed <= MEDIUM_GB {
        "Strong writing and summaries; a little slower for every dictation."
    } else {
        "Highest quality for meeting summaries; too slow for every dictation."
    };
    let m = LocalModel {
        id,
        name,
        family: family(&c.base, &c.repo),
        file: c.file.clone(),
        url: format!("{HF_URL}/{}/resolve/{}/{}", c.repo, c.sha, c.file),
        size_bytes,
        sha256: sha256.to_owned(),
        ctx: CTX,
        min_ram_gb: min_ram_gb(size_bytes),
        good_for: good_for(speed),
        description: format!("{description} Popular on Hugging Face ({}).", c.repo),
        license: c.license.clone(),
    };
    safe_model(&m).then_some(m)
}

fn min_ram_gb(size_bytes: u64) -> u32 {
    ((size_bytes as f64 / 1e9 / RAM_SHARE - 0.5).ceil().max(4.0)) as u32
}

/// `Qwen3.5-9B` → `qwen3.5-9b`.
fn model_id(name: &str) -> String {
    let mut id: String = name
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '-' })
        .collect();
    while id.contains("--") {
        id = id.replace("--", "-");
    }
    id.trim_matches('-').chars().take(80).collect()
}

fn family(base: &str, repo: &str) -> String {
    let org = base.split_once('/').map_or_else(|| repo.split('/').next().unwrap_or(repo), |(o, _)| o);
    match org.to_ascii_lowercase().as_str() {
        "google" => "Google".into(),
        "meta-llama" => "Meta".into(),
        "qwen" => "Qwen".into(),
        "microsoft" => "Microsoft".into(),
        "mistralai" => "Mistral".into(),
        "openai" => "OpenAI".into(),
        "deepseek-ai" => "DeepSeek".into(),
        _ => org.to_owned(),
    }
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// A file name the models folder and the server preset can hold.
fn safe_file(f: &str) -> bool {
    !f.is_empty()
        && f.len() <= 200
        && !f.starts_with('.')
        && f.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// Everything the download and the server rely on.
fn safe_model(m: &LocalModel) -> bool {
    valid_id(&m.id)
        && safe_file(&m.file)
        && m.file.ends_with(".gguf")
        && is_hex(&m.sha256, 64)
        && safe_url(&m.url, &m.file)
        && m.size_bytes > 0
}

/// `<publisher>/<name>` with a known publisher and a plain name.
fn safe_repo(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else { return false };
    PUBLISHERS.contains(&owner)
        && !name.is_empty()
        && name.len() <= 120
        && !name.starts_with('.')
        && !name.contains("..")
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// `https://huggingface.co/<repo>/resolve/<40-hex revision>/<file>`.
fn safe_url(url: &str, file: &str) -> bool {
    let Some(rest) = url.strip_prefix(&format!("{HF_URL}/")) else { return false };
    let Some(rest) = rest.strip_suffix(&format!("/{file}")) else { return false };
    let Some((repo, rev)) = rest.split_once("/resolve/") else { return false };
    safe_repo(repo) && is_hex(rev, 40)
}

/// Pick the list from the candidates: `size(candidate)` looks up the file
/// (network); stops once [`TOP`] fitting models are found.
pub fn select(
    candidates: &[Candidate],
    ram_gb: f64,
    now: u64,
    size: &mut dyn FnMut(&Candidate) -> Option<(u64, String)>,
) -> OnlineList {
    let mut list = OnlineList { fetched_at: now, ram_gb, ..Default::default() };
    for c in candidates.iter().filter(|c| !c.file.is_empty()).take(MAX_LOOKUPS) {
        if list.top.len() >= TOP {
            break;
        }
        let Some((bytes, sha)) = size(c) else { continue };
        if !fits(bytes, ram_gb) {
            continue;
        }
        let Some(m) = model_for(c, bytes, &sha) else { continue };
        if list.models.iter().any(|o| o.id == m.id || o.file == m.file) {
            continue;
        }
        list.top.push(m.id.clone());
        list.downloads.insert(m.id.clone(), c.downloads);
        list.models.push(m);
    }
    list.recommended = recommend(&list);
    list
}

/// Most popular model in `top` fast enough for every dictation and not a
/// huge download; else the smallest.
fn recommend(list: &OnlineList) -> Option<String> {
    let top: Vec<&LocalModel> = list.top.iter().filter_map(|id| list.find(id)).collect();
    top.iter()
        .find(|m| m.good_for.first().is_some_and(|t| t == "cleanup") && m.size_bytes <= RECOMMEND_MAX_BYTES)
        .or_else(|| top.iter().min_by_key(|m| m.size_bytes))
        .map(|m| m.id.clone())
}

/// Keep earlier models that are still downloaded, so they stay usable:
/// a downloaded model keeps its file, size and checksum even when the new
/// list has a newer upload (or another publisher) under the same id.
pub fn merge(
    new: OnlineList,
    prev: Option<&OnlineList>,
    installed: &dyn Fn(&LocalModel) -> bool,
) -> OnlineList {
    let mut out = new;
    if let Some(prev) = prev {
        for m in prev.models.iter().filter(|m| installed(m)) {
            // Another entry may now use the same file name; the downloaded one wins.
            out.models.retain(|o| o.id == m.id || o.file != m.file);
            match out.models.iter_mut().find(|o| o.id == m.id) {
                Some(o) => *o = m.clone(),
                None => out.models.push(m.clone()),
            }
        }
        out.top.retain(|id| out.models.iter().any(|o| o.id == *id));
        if out.recommended.as_ref().is_none_or(|r| !out.top.contains(r)) {
            out.recommended = recommend(&out);
        }
    }
    out
}

fn get_json(url: &str) -> Result<Value, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(TIMEOUT))
        .user_agent(concat!("dint-voice/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let mut resp = agent.get(url).header("Accept", "application/json").call().map_err(|e| format!("{e}"))?;
    let status = resp.status().as_u16();
    if status != 200 {
        return Err(format!("Hugging Face answered HTTP {status}"));
    }
    let text =
        resp.body_mut().with_config().limit(16 * 1024 * 1024).read_to_string().map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| format!("unexpected answer from Hugging Face: {e}"))
}

/// Fetch the list from `base_url` (normally [`HF_URL`]). Requests run one
/// after the other: about [`PUBLISHERS`] lists plus one file lookup per
/// model tried.
pub fn fetch(base_url: &str, ram_gb: f64, now: u64) -> Result<OnlineList, String> {
    let base_url = base_url.trim_end_matches('/');
    let mut lists = Vec::new();
    let mut last_err = None;
    for p in PUBLISHERS {
        let url = format!(
            "{base_url}/api/models?author={p}&filter=gguf&sort=downloads&direction=-1&limit={PER_PUBLISHER}&full=true"
        );
        match get_json(&url) {
            Ok(v) => lists.push(v),
            Err(e) => last_err = Some(e),
        }
    }
    if lists.is_empty() {
        return Err(last_err.unwrap_or_else(|| "no answer from Hugging Face".into()));
    }
    let cands = candidates(&lists);
    let list = select(&cands, ram_gb, now, &mut |c| {
        let v = get_json(&format!("{base_url}/api/models/{}/tree/{}", c.repo, c.sha)).ok()?;
        parse_tree(&v, &c.file)
    });
    if list.top.is_empty() {
        return Err("Hugging Face listed no model that fits this computer".into());
    }
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SHA40: &str = "3885219b6810b007914f3a7950a8d1b469d598a5";

    fn sha64(n: u8) -> String {
        format!("{:064x}", n)
    }

    fn repo(id: &str, base: &str, pipeline: Option<&str>, downloads: u64, files: &[&str]) -> Value {
        json!({
            "id": id, "sha": SHA40, "downloads": downloads, "gated": false, "private": false,
            "pipeline_tag": pipeline,
            "tags": ["gguf", format!("base_model:quantized:{base}"), format!("base_model:{base}"), "license:apache-2.0"],
            "siblings": files.iter().map(|f| json!({"rfilename": f})).collect::<Vec<_>>(),
        })
    }

    fn lists() -> Vec<Value> {
        vec![
            json!([
                repo(
                    "unsloth/Qwen4-35B-A3B-GGUF",
                    "Qwen/Qwen4-35B-A3B",
                    Some("image-text-to-text"),
                    28_000_000,
                    &["Qwen4-35B-A3B-UD-Q4_K_M.gguf", "Qwen4-35B-A3B-Q4_K_M.gguf", "mmproj-F16.gguf"]
                ),
                repo(
                    "unsloth/Qwen3-Coder-30B-A3B-Instruct-GGUF",
                    "Qwen/Qwen3-Coder-30B-A3B-Instruct",
                    Some("text-generation"),
                    9_000_000,
                    &["Qwen3-Coder-30B-A3B-Instruct-Q4_K_M.gguf"]
                ),
                repo(
                    "unsloth/Qwen-Image-2.1-GGUF",
                    "Qwen/Qwen-Image-2.1",
                    Some("text-to-image"),
                    8_000_000,
                    &["Qwen-Image-2.1-Q4_K_M.gguf"]
                ),
                repo(
                    "unsloth/Big-122B-GGUF",
                    "x/Big-122B",
                    Some("text-generation"),
                    7_000_000,
                    &["Q4_K_M/Big-122B-Q4_K_M-00001-of-00003.gguf"]
                ),
                repo(
                    "unsloth/Qwen3.5-9B-GGUF",
                    "Qwen/Qwen3.5-9B",
                    Some("image-text-to-text"),
                    3_000_000,
                    &["Qwen3.5-9B-Q4_K_M.gguf"]
                ),
                repo(
                    "unsloth/gemma-4-12b-it-GGUF",
                    "google/gemma-4-12b-it",
                    Some("image-text-to-text"),
                    2_000_000,
                    &["gemma-4-12b-it-Q4_K_M.gguf"]
                ),
                repo(
                    "unsloth/Huge-70B-GGUF",
                    "meta-llama/Huge-70B-Instruct",
                    Some("text-generation"),
                    1_900_000,
                    &["Huge-70B-Instruct-Q4_K_M.gguf"]
                ),
            ]),
            json!([
                // Same base model from another publisher: downloads add up, unsloth stays the source.
                repo(
                    "ggml-org/gemma-4-12B-it-GGUF",
                    "google/gemma-4-12b-it",
                    None,
                    1_500_000,
                    &["gemma-4-12B-it-Q4_K_M.gguf"]
                ),
                repo(
                    "ggml-org/Phi-5-mini-GGUF",
                    "microsoft/Phi-5-mini",
                    Some("text-generation"),
                    100_000,
                    &["Phi-5-mini-Q4_K_M.gguf"]
                ),
            ]),
        ]
    }

    #[test]
    fn candidates_are_chat_models_grouped_by_base_and_ranked_by_downloads() {
        let c = candidates(&lists());
        let bases: Vec<_> = c.iter().map(|c| c.base.as_str()).collect();
        assert_eq!(
            bases,
            vec![
                "Qwen/Qwen4-35B-A3B",
                "google/gemma-4-12b-it",
                "Qwen/Qwen3.5-9B",
                "meta-llama/Huge-70B-Instruct",
                "microsoft/Phi-5-mini"
            ],
            "coder, image and sharded-only repos are skipped"
        );
        assert_eq!(c[0].file, "Qwen4-35B-A3B-Q4_K_M.gguf", "plain Q4_K_M before UD");
        assert_eq!(c[1].repo, "unsloth/gemma-4-12b-it-GGUF");
        assert_eq!(c[1].downloads, 3_500_000);
        assert_eq!(c[0].license, "apache-2.0");
    }

    #[test]
    fn select_keeps_what_fits_and_recommends_a_fast_model() {
        let c = candidates(&lists());
        let sizes = |c: &Candidate| -> Option<(u64, String)> {
            let gb = match c.base.as_str() {
                "Qwen/Qwen4-35B-A3B" => 21.0,
                "google/gemma-4-12b-it" => 7.3,
                "Qwen/Qwen3.5-9B" => 5.68,
                "meta-llama/Huge-70B-Instruct" => 42.0,
                _ => 2.3,
            };
            Some(((gb * 1e9) as u64, sha64(7)))
        };
        // 16 GB: the 21 GB and 42 GB files do not fit.
        let l = select(&c, 16.0, 100, &mut |c| sizes(c));
        assert_eq!(l.top, vec!["gemma-4-12b-it", "qwen3.5-9b", "phi-5-mini"]);
        assert_eq!(l.fetched_at, 100);
        // Qwen3.5 9B is a built-in model: the pinned entry is used.
        assert_eq!(l.find("qwen3.5-9b").unwrap(), &catalog::find("qwen3.5-9b").unwrap());
        assert_eq!(l.recommended.as_deref(), Some("phi-5-mini"), "the only model fast enough for dictation");
        let g = l.find("gemma-4-12b-it").unwrap();
        assert_eq!(
            g.url,
            format!("{HF_URL}/unsloth/gemma-4-12b-it-GGUF/resolve/{SHA40}/gemma-4-12b-it-Q4_K_M.gguf")
        );
        assert_eq!(g.family, "Google");
        assert_eq!(g.sha256, sha64(7));
        assert_eq!(g.good_for[0], "summary");
        assert_eq!(*l.downloads.get("gemma-4-12b-it").unwrap(), 3_500_000);

        // 128 GB: everything fits; the MoE reads ~1.8 GB per token, so it is fast
        // and ranked first, but a 21 GB download is not the suggestion.
        let l = select(&c, 128.0, 100, &mut |c| sizes(c));
        assert_eq!(l.top.len(), 5);
        assert_eq!(l.top[0], "qwen4-35b-a3b");
        assert_eq!(l.find("qwen4-35b-a3b").unwrap().good_for[0], "cleanup");
        assert_eq!(l.recommended.as_deref(), Some("phi-5-mini"));
        assert_eq!(l.find("huge-70b-instruct").unwrap().good_for, vec!["summary"]);
        assert!(l.find("huge-70b-instruct").unwrap().min_ram_gb >= 70);

        // Lookups that fail are skipped, the list stops at TOP.
        let many: Vec<Candidate> = (0..30)
            .map(|i| Candidate {
                base: format!("o/M{i}-1B"),
                file: format!("M{i}-1B-Q4_K_M.gguf"),
                ..c[0].clone()
            })
            .collect();
        let mut calls = 0;
        let l = select(&many, 8.0, 1, &mut |_| {
            calls += 1;
            (calls % 3 != 0).then(|| (800_000_000, sha64(1)))
        });
        assert_eq!(l.top.len(), TOP);
        assert_eq!(calls, 14, "10 hits, every third lookup failed");
    }

    #[test]
    fn parses_file_size_and_checksum_from_the_tree() {
        let tree = json!([
            {"type":"file","path":"README.md","size":10},
            {"type":"file","path":"A-Q4_K_M.gguf","size":5680522464u64,
             "lfs":{"oid":"03B74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8","size":5680522464u64}},
            {"type":"file","path":"bad.gguf","size":5,"lfs":{"oid":"nothex","size":5}}
        ]);
        assert_eq!(
            parse_tree(&tree, "A-Q4_K_M.gguf"),
            Some((5680522464, "03b74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8".into()))
        );
        assert_eq!(parse_tree(&tree, "README.md"), None, "no LFS checksum, not downloadable");
        assert_eq!(parse_tree(&tree, "bad.gguf"), None);
        assert_eq!(parse_tree(&tree, "missing.gguf"), None);
    }

    #[test]
    fn speed_counts_the_active_part_of_moe_models() {
        assert!((speed_gb("Qwen4-35B-A3B", 21_000_000_000) - 1.8).abs() < 0.01);
        assert!((speed_gb("gemma-4-26B-A4B-it", 26_000_000_000) - 4.0).abs() < 0.01);
        assert!((speed_gb("Qwen3.5-9B", 5_680_000_000) - 5.68).abs() < 0.01);
        assert_eq!(good_for(1.8)[0], "cleanup");
        assert_eq!(good_for(5.7)[0], "summary");
        assert_eq!(good_for(40.0), vec!["summary"]);
        assert!(fits(5_000_000_000, 8.0) && !fits(6_000_000_000, 8.0));
        assert!(fits(70_000_000_000, 128.0) && !fits(80_000_000_000, 128.0));
    }

    #[test]
    fn rejects_unsafe_names_and_keeps_downloaded_models() {
        let c = Candidate {
            base: "evil/../x".into(),
            repo: "evil/x-GGUF".into(),
            sha: SHA40.into(),
            file: "x;rm-Q4_K_M.gguf".into(),
            downloads: 1,
            license: "mit".into(),
        };
        assert!(model_for(&c, 10, &sha64(1)).is_none());
        assert_eq!(model_id("Llama 3.3 / 70B__Instruct"), "llama-3.3-70b-instruct");

        let old = OnlineList {
            fetched_at: 1,
            ram_gb: 16.0,
            top: vec!["a".into(), "b".into()],
            models: vec![
                LocalModel { id: "a".into(), ..catalog::find("qwen3.5-2b").unwrap() },
                LocalModel { id: "b".into(), ..catalog::find("qwen3.5-4b").unwrap() },
            ],
            ..Default::default()
        };
        let new =
            OnlineList { fetched_at: 2, ram_gb: 16.0, top: vec![], models: vec![], ..Default::default() };
        let merged = merge(new, Some(&old), &|m| m.id == "b");
        assert!(merged.top.is_empty());
        assert_eq!(merged.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["b"]);

        assert!(old.is_stale(1 + MAX_AGE_SECS, 16.0));
        assert!(old.is_stale(0, 16.0), "fetched in the future: clock changed");
        assert!(!old.is_stale(1 + MAX_AGE_SECS - 1, 16.0));
        assert!(old.is_stale(2, 32.0), "new memory, new list");
    }

    #[test]
    fn a_downloaded_model_keeps_its_file_when_the_upload_changes() {
        let base = catalog::find("qwen3.5-9b").unwrap();
        let installed = LocalModel { id: "m".into(), ..base.clone() };
        let old = OnlineList { top: vec!["m".into()], models: vec![installed.clone()], ..Default::default() };
        // Same id, re-uploaded with another size / checksum / file name.
        let reupload = LocalModel {
            id: "m".into(),
            file: "Other-Q4_K_M.gguf".into(),
            size_bytes: base.size_bytes + 1,
            sha256: "1".repeat(64),
            ..base.clone()
        };
        let new = OnlineList { top: vec!["m".into()], models: vec![reupload], ..Default::default() };
        let merged = merge(new.clone(), Some(&old), &|m| *m == installed);
        assert_eq!(merged.top, vec!["m".to_owned()]);
        assert_eq!(merged.find("m"), Some(&installed));
        // Not downloaded: the newer upload is used.
        let merged = merge(new.clone(), Some(&old), &|_| false);
        assert_eq!(merged.find("m"), new.find("m"));
        // A new entry with the downloaded model's file name gives way; the
        // recommendation moves to a model still in the list.
        let clash = LocalModel { id: "x".into(), ..base.clone() };
        let small = catalog::find("qwen3.5-2b").unwrap();
        let new = OnlineList {
            top: vec!["x".into(), small.id.clone()],
            models: vec![clash.clone(), small.clone()],
            recommended: Some("x".into()),
            ..Default::default()
        };
        let merged = merge(new, Some(&old), &|m| *m == installed);
        assert_eq!(merged.top, vec![small.id.clone()]);
        assert_eq!(merged.models, vec![small.clone(), installed.clone()]);
        assert_eq!(merged.recommended, Some(small.id.clone()));
        // Same id re-uploaded under a new file while another entry takes the old
        // file name: no two entries share a file.
        let moved = LocalModel { file: "Other-Q4_K_M.gguf".into(), ..installed.clone() };
        let new = OnlineList {
            top: vec!["m".into(), "x".into()],
            models: vec![moved, clash],
            recommended: Some("m".into()),
            ..Default::default()
        };
        let merged = merge(new, Some(&old), &|m| *m == installed);
        assert_eq!(merged.top, vec!["m".to_owned()]);
        assert_eq!(merged.models, vec![installed]);
        assert_eq!(merged.recommended.as_deref(), Some("m"));
    }

    #[test]
    fn repo_ids_and_urls_from_the_network_are_checked() {
        assert!(safe_repo("unsloth/Qwen3.5-9B-GGUF"));
        assert!(safe_repo("bartowski/Qwen_Qwen3-4B-GGUF"));
        for bad in [
            "evil/Qwen-GGUF",
            "unsloth/../x",
            "unsloth/a?b",
            "unsloth/",
            "unsloth",
            "unsloth/.hidden",
            "unsloth/a/b",
        ] {
            assert!(!safe_repo(bad), "{bad}");
        }
        let rev = "a".repeat(40);
        assert!(safe_url(&format!("{HF_URL}/unsloth/R-GGUF/resolve/{rev}/f.gguf"), "f.gguf"));
        assert!(!safe_url(&format!("{HF_URL}/unsloth/R-GGUF/resolve/main/f.gguf"), "f.gguf"));
        assert!(!safe_url(&format!("{HF_URL}/unsloth/../x/resolve/{rev}/f.gguf"), "f.gguf"));
        assert!(!safe_url(&format!("https://example.com/unsloth/R/resolve/{rev}/f.gguf"), "f.gguf"));
        let lists = [json!([{ "id": "unsloth/../evil-GGUF", "downloads": 9, "siblings": [] }])];
        assert!(candidates(&lists).is_empty());
    }

    #[test]
    fn cache_round_trip_and_tampered_cache_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(dir.path()).is_none());
        let mut l =
            OnlineList { fetched_at: 5, ram_gb: 8.0, top: vec!["qwen3.5-2b".into()], ..Default::default() };
        l.models.push(catalog::find("qwen3.5-2b").unwrap());
        save(dir.path(), &l).unwrap();
        assert_eq!(load(dir.path()), Some(l.clone()));
        l.models[0].url = "https://evil.example/x.gguf".into();
        save(dir.path(), &l).unwrap();
        assert!(load(dir.path()).is_none());
    }

    #[test]
    fn fetch_reads_publisher_lists_and_file_trees() {
        use dint_net::testing::{MockServer, Reply};
        let tree = json!([{ "path": "Phi-5-mini-Q4_K_M.gguf", "size": 2_400_000_000u64,
            "lfs": { "oid": sha64(9), "size": 2_400_000_000u64 } }]);
        let only = json!([repo(
            "unsloth/Phi-5-mini-GGUF",
            "microsoft/Phi-5-mini",
            Some("text-generation"),
            5,
            &["Phi-5-mini-Q4_K_M.gguf"]
        )]);
        // One list per publisher, then one tree lookup.
        let srv = MockServer::start(vec![
            Reply::json(200, &only.to_string()),
            Reply::new(503, "busy"),
            Reply::json(200, "[]"),
            Reply::json(200, &tree.to_string()),
        ]);
        let l = fetch(&srv.base(), 16.0, 42).unwrap();
        assert_eq!(l.top, vec!["phi-5-mini"]);
        assert_eq!(l.find("phi-5-mini").unwrap().sha256, sha64(9));
        let reqs = srv.requests();
        assert!(
            reqs[0].path.starts_with("/api/models?author=unsloth&filter=gguf&sort=downloads"),
            "{}",
            reqs[0].path
        );
        assert!(reqs[0].path.contains("full=true"));
        assert_eq!(reqs[3].path, format!("/api/models/unsloth/Phi-5-mini-GGUF/tree/{SHA40}"));

        let down = MockServer::start(vec![Reply::new(500, "down")]);
        assert!(fetch(&down.base(), 16.0, 42).unwrap_err().contains("HTTP 500"));
    }
}

#[cfg(test)]
mod live {
    /// Real Hugging Face request: `cargo test -p dint-localai live -- --ignored --nocapture`.
    #[test]
    #[ignore = "network"]
    fn fetches_the_real_top_list() {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        for ram in [8.0, 16.0, 128.0] {
            let l = super::fetch(super::HF_URL, ram, now).unwrap();
            println!("RAM {ram} GB -> recommended {:?}", l.recommended);
            for id in &l.top {
                let m = l.find(id).unwrap();
                println!(
                    "  {id:40} {:>6.1} GB  min {} GB  {:?}",
                    m.size_bytes as f64 / 1e9,
                    m.min_ram_gb,
                    m.good_for
                );
            }
            assert!(!l.top.is_empty() && l.top.len() <= super::TOP);
        }
    }
}
