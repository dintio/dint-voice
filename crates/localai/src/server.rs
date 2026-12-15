//! The local llama.cpp server: started on demand in router mode (one model
//! loaded at a time, picked per request), bound to 127.0.0.1 with a random
//! API key, verified by checksum before every start (`dint-exec`), and
//! stopped when Dint quits.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dint_exec::{ApprovedTool, ManagedChild, SpawnOptions, ToolRegistry};
use dint_plugin::{PluginError, Result};

use crate::catalog::{self, LocalModel};
use crate::online::{self, OnlineList};
use crate::ratings::{self, Ratings};
use crate::runtime::{self, Release};

/// Tool id in the `dint-exec` allowlist.
pub const TOOL_ID: &str = "llama-server";
/// The server unloads the model after this much idle time (frees memory).
pub const IDLE_UNLOAD_SECS: u32 = 600;
/// How long a cold start (process + health) may take.
const START_TIMEOUT: Duration = Duration::from_secs(30);

fn failed(msg: impl Into<String>) -> PluginError {
    PluginError::Failed(msg.into())
}

struct Running {
    child: ManagedChild,
    port: u16,
}

/// Where the server is reachable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// `http://127.0.0.1:<port>/v1`
    pub base_url: String,
    pub key: String,
}

/// Local AI: runtime + models on disk, and the server process.
pub struct LocalAi {
    root: PathBuf,
    release: Option<Release>,
    key: String,
    registry: ToolRegistry,
    running: Mutex<Option<Running>>,
    /// Serializes starts; `running` itself is never held during a slow start.
    starting: Mutex<()>,
    /// Last warm-up (unix seconds), so dictation starts do not spam loads.
    last_warm: AtomicU64,
    stopped: AtomicBool,
    /// Top models for this computer from Hugging Face (cached on disk).
    online: RwLock<Option<OnlineList>>,
    /// Leaderboard ratings per task (cached on disk).
    ratings: RwLock<Option<Ratings>>,
}

static GLOBAL: OnceLock<Arc<LocalAi>> = OnceLock::new();

/// Make `ai` the instance the `dint-local` provider uses (once, at startup).
pub fn set_global(ai: Arc<LocalAi>) {
    let _ = GLOBAL.set(ai);
}

pub fn global() -> Option<Arc<LocalAi>> {
    GLOBAL.get().cloned()
}

impl LocalAi {
    /// `root`: e.g. `<data>/local-ai` (holds `runtime/`, `models/`, `cache/`).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self::with_release(root, runtime::current())
    }

    pub fn with_release(root: impl Into<PathBuf>, release: Option<Release>) -> Self {
        let root = root.into();
        let online = RwLock::new(online::load(&root));
        let ratings = RwLock::new(ratings::load(&root));
        Self {
            online,
            ratings,
            root,
            release,
            key: random_key(),
            registry: ToolRegistry::new(),
            running: Mutex::new(None),
            starting: Mutex::new(()),
            last_warm: AtomicU64::new(0),
            stopped: AtomicBool::new(false),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn models_dir(&self) -> PathBuf {
        self.root.join("models")
    }

    /// llama.cpp ships a build for this computer.
    pub fn supported(&self) -> bool {
        self.release.is_some()
    }

    pub fn release(&self) -> Option<Release> {
        self.release
    }

    pub fn runtime_installed(&self) -> bool {
        self.release.is_some_and(|r| runtime::is_installed(&self.root, &r))
    }

    pub fn model_path(&self, m: &LocalModel) -> PathBuf {
        self.models_dir().join(&m.file)
    }

    /// The online list (cached), if one was fetched.
    pub fn online(&self) -> Option<OnlineList> {
        self.online.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The leaderboard ratings (cached), if fetched.
    pub fn ratings(&self) -> Option<Ratings> {
        self.ratings.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Fetch the ratings from `base_url` (normally [`ratings::DATASETS_SERVER`])
    /// unless the cached ones are fresh (`force` fetches anyway). On failure
    /// the cached ratings are kept.
    pub fn refresh_ratings(&self, base_url: &str, force: bool) -> Result<Ratings> {
        let now = unix_secs();
        if !force && let Some(r) = self.ratings().filter(|r| !r.is_stale(now)) {
            return Ok(r);
        }
        let fresh = ratings::fetch(base_url, now).map_err(failed)?;
        if let Err(e) = ratings::save(&self.root, &fresh) {
            tracing::warn!(%e, "cannot cache the model ratings");
        }
        *self.ratings.write().unwrap_or_else(|e| e.into_inner()) = Some(fresh.clone());
        Ok(fresh)
    }

    /// Every model Dint knows: built-in first, then the online list's.
    pub fn known(&self) -> Vec<LocalModel> {
        let mut all = catalog::catalog();
        if let Some(l) = self.online.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
            for m in &l.models {
                if !all.iter().any(|b| b.id == m.id) {
                    all.push(m.clone());
                }
            }
        }
        all
    }

    /// A known model (built-in or from the online list).
    pub fn find(&self, id: &str) -> Option<LocalModel> {
        catalog::find(id).or_else(|| {
            self.online.read().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|l| l.find(id).cloned())
        })
    }

    fn file_ok(&self, m: &LocalModel) -> bool {
        fs::metadata(self.model_path(m)).is_ok_and(|md| md.is_file() && md.len() == m.size_bytes)
    }

    /// File present with the expected size (the digest is checked at download).
    pub fn is_installed(&self, id: &str) -> bool {
        self.find(id).is_some_and(|m| self.file_ok(&m))
    }

    pub fn installed(&self) -> Vec<LocalModel> {
        self.known().into_iter().filter(|m| self.file_ok(m)).collect()
    }

    /// Fetch the top models for `ram_gb` from `base_url` (normally
    /// [`online::HF_URL`]) unless the cached list is fresh (`force` fetches
    /// anyway). Downloaded models of an older list stay known. On failure the
    /// cached list is kept.
    pub fn refresh_online(&self, base_url: &str, ram_gb: f64, force: bool) -> Result<OnlineList> {
        let now = unix_secs();
        let prev = self.online();
        if !force && let Some(l) = prev.as_ref().filter(|l| !l.is_stale(now, ram_gb)) {
            return Ok(l.clone());
        }
        let fresh = online::fetch(base_url, ram_gb, now).map_err(failed)?;
        let merged = online::merge(fresh, prev.as_ref(), &|m| self.file_ok(m));
        if let Err(e) = online::save(&self.root, &merged) {
            tracing::warn!(%e, "cannot cache the online model list");
        }
        *self.online.write().unwrap_or_else(|e| e.into_inner()) = Some(merged.clone());
        Ok(merged)
    }

    /// Download the runtime (if needed) and then model `id`. `progress(phase, done, total)`
    /// with phase `runtime` or `model`. The server restarts so it sees the new model.
    pub fn download(
        &self,
        id: &str,
        progress: &mut dyn FnMut(&str, u64, Option<u64>),
        cancel: &AtomicBool,
    ) -> Result<()> {
        let model = self.find(id).ok_or_else(|| failed(format!("unknown local model '{id}'")))?;
        let release = self.release.ok_or_else(|| failed("Local AI is not available on this computer"))?;
        if !runtime::is_installed(&self.root, &release) {
            runtime::install(&self.root, &release, &mut |d, t| progress("runtime", d, t), cancel)?;
        }
        if !self.is_installed(id) {
            dint_engine::fetch(
                &self.model_path(&model),
                &model.url,
                Some(model.size_bytes),
                Some(&model.sha256),
                &mut |d, t| progress("model", d, t),
                cancel,
            )?;
        }
        self.restart();
        Ok(())
    }

    /// Delete a downloaded model (and a half download). The server restarts.
    pub fn delete(&self, id: &str) -> Result<()> {
        let model = self.find(id).ok_or_else(|| failed(format!("unknown local model '{id}'")))?;
        // Hold the start lock so no new server picks the file up meanwhile.
        let _starting = self.starting.lock().unwrap_or_else(|e| e.into_inner());
        self.restart();
        let path = self.model_path(&model);
        for p in [part_path(&path), path] {
            match fs::remove_file(&p) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(failed(format!("cannot delete {}: {e}", p.display()))),
            }
        }
        Ok(())
    }

    /// Bytes of a half-finished model download (resumable), if any.
    pub fn partial_bytes(&self, m: &LocalModel) -> Option<u64> {
        fs::metadata(part_path(&self.model_path(m))).ok().map(|md| md.len()).filter(|n| *n > 0)
    }

    fn lock(&self) -> MutexGuard<'_, Option<Running>> {
        self.running.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The server is up right now (does not start it).
    pub fn is_running(&self) -> bool {
        let mut g = self.lock();
        match g.as_mut() {
            Some(r) => matches!(r.child.try_wait(), Ok(None)),
            None => false,
        }
    }

    /// Start the server unless it runs; returns where to reach it.
    pub fn ensure_running(&self) -> Result<Endpoint> {
        if let Some(ep) = self.alive()? {
            return Ok(ep);
        }
        let _starting = self.starting.lock().unwrap_or_else(|e| e.into_inner());
        // Another caller may have started it while we waited.
        if let Some(ep) = self.alive()? {
            return Ok(ep);
        }
        let mut r = self.start()?;
        if self.stopped.load(Ordering::SeqCst) {
            r.child.kill();
            return Err(failed("Local AI is shutting down"));
        }
        let ep = self.endpoint(r.port);
        *self.lock() = Some(r);
        Ok(ep)
    }

    /// Endpoint of a live server; clears a dead one.
    fn alive(&self) -> Result<Option<Endpoint>> {
        if self.stopped.load(Ordering::SeqCst) {
            return Err(failed("Local AI is shutting down"));
        }
        let mut g = self.lock();
        if let Some(r) = g.as_mut() {
            if matches!(r.child.try_wait(), Ok(None)) {
                return Ok(Some(self.endpoint(r.port)));
            }
            tracing::warn!(stderr = ?r.child.stderr_tail(), "local AI server exited; restarting");
            *g = None;
        }
        Ok(None)
    }

    fn endpoint(&self, port: u16) -> Endpoint {
        Endpoint { base_url: format!("http://127.0.0.1:{port}/v1"), key: self.key.clone() }
    }

    fn start(&self) -> Result<Running> {
        let release = self.release.ok_or_else(|| failed("Local AI is not available on this computer"))?;
        let server = runtime::server_path(&self.root, &release);
        if !server.is_file() {
            return Err(failed("Local AI is not set up yet: download a model on the Models page"));
        }
        let models = self.installed();
        if models.is_empty() {
            return Err(failed("No local model downloaded: download one on the Models page"));
        }
        let dir = self.models_dir();
        if !ini_safe(&dir) {
            return Err(failed(format!(
                "Local AI cannot use the folder {} (unusual characters)",
                dir.display()
            )));
        }
        let preset = self.root.join("models.ini");
        fs::write(&preset, preset_ini(&models, &self.models_dir()))
            .map_err(|e| failed(format!("cannot write {}: {e}", preset.display())))?;
        let cache = self.root.join("cache");
        let _ = fs::create_dir_all(&cache);

        let tool = ApprovedTool::new(TOOL_ID, &server, release.server_sha256)
            .with_version(Some(runtime::VERSION.to_owned()))
            .with_env_settable(&["LLAMA_API_KEY", "LLAMA_CACHE", "HF_HOME", "HF_HUB_CACHE"]);
        self.registry.register(tool).map_err(|e| failed(e.to_string()))?;

        let port = free_port()?;
        let args: Vec<OsString> = vec![
            "--host".into(),
            "127.0.0.1".into(),
            "--port".into(),
            port.to_string().into(),
            "--models-preset".into(),
            dint_exec::path_arg(&preset),
            "--models-max".into(),
            "1".into(),
            "--parallel".into(),
            "1".into(),
            "--no-webui".into(),
            "--offline".into(),
        ];
        let opts = SpawnOptions::default()
            .env("LLAMA_API_KEY", &self.key)
            .env("LLAMA_CACHE", &cache)
            .env("HF_HOME", &cache)
            .env("HF_HUB_CACHE", &cache)
            .current_dir(&self.root);
        let mut child = self
            .registry
            .spawn(&dint_exec::ToolId(TOOL_ID.into()), &args, opts)
            .map_err(|e| failed(e.to_string()))?;
        let started = Instant::now();
        loop {
            if let Ok(Some(status)) = child.try_wait() {
                let tail = child.stderr_tail().join("\n");
                return Err(failed(format!("Local AI server stopped ({status}): {tail}")));
            }
            if health(port) {
                break;
            }
            if started.elapsed() > START_TIMEOUT {
                child.kill();
                return Err(failed("Local AI server did not start in time"));
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        tracing::info!(
            port,
            models = models.len(),
            ms = started.elapsed().as_millis() as u64,
            "local AI server started"
        );
        Ok(Running { child, port })
    }

    /// Stop the server; the next request starts it again (sees new/removed models).
    pub fn restart(&self) {
        if let Some(mut r) = self.lock().take() {
            r.child.kill();
            tracing::info!("local AI server stopped for restart");
        }
    }

    /// Stop for good (app quit).
    pub fn shutdown(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(mut r) = self.lock().take() {
            r.child.kill();
        }
    }

    /// Start the server and load `model` in the background, at most once a
    /// minute, so the first AI step after a dictation does not wait for it.
    pub fn warm(self: &Arc<Self>, model: &str) {
        if !self.is_installed(model) || !self.runtime_installed() {
            return;
        }
        let now = unix_secs();
        let last = self.last_warm.load(Ordering::Relaxed);
        if now.saturating_sub(last) < 60
            || self.last_warm.compare_exchange(last, now, Ordering::SeqCst, Ordering::Relaxed).is_err()
        {
            return;
        }
        let me = self.clone();
        let model = model.to_owned();
        let _ = std::thread::Builder::new().name("local-ai-warm".into()).spawn(move || {
            match me.ensure_running() {
                Ok(ep) => {
                    if let Err(e) = load_model(&ep, &model) {
                        tracing::debug!(%e, %model, "local AI warm-up load failed");
                    }
                }
                Err(e) => tracing::debug!(%e, "local AI warm-up failed"),
            }
        });
    }
}

impl Drop for LocalAi {
    fn drop(&mut self) {
        if let Some(mut r) = self.running.get_mut().unwrap_or_else(|e| e.into_inner()).take() {
            r.child.kill();
        }
    }
}

/// The INI parser has no quoting: a path must not hold line breaks or comment
/// characters, nor start/end with spaces.
fn ini_safe(p: &Path) -> bool {
    let s = p.to_string_lossy();
    !s.contains(['\n', '\r', ';', '#', '[', ']']) && s.trim() == s
}

/// Router presets: one section per installed model, keyed by the catalog id.
pub fn preset_ini(models: &[LocalModel], dir: &Path) -> String {
    let mut s = format!("[*]\nreasoning = off\nsleep-idle-seconds = {IDLE_UNLOAD_SECS}\n");
    for m in models {
        let path = dir.join(&m.file);
        s.push_str(&format!("\n[{}]\nmodel = {}\nctx-size = {}\n", m.id, path.display(), m.ctx));
    }
    s
}

fn part_path(p: &Path) -> PathBuf {
    let mut name = p.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    p.with_file_name(name)
}

fn random_key() -> String {
    let mut buf = [0u8; 24];
    // The OS RNG does not fail in practice; never fall back to a guessable key.
    getrandom::fill(&mut buf).expect("OS random number generator unavailable");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn unix_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn free_port() -> Result<u16> {
    let l =
        std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| failed(format!("no free port: {e}")))?;
    l.local_addr().map(|a| a.port()).map_err(|e| failed(format!("no free port: {e}")))
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(60)))
        .build()
        .into()
}

/// `/health` answers 200 (no key needed).
fn health(port: u16) -> bool {
    let a: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_millis(500)))
        .build()
        .into();
    a.get(&format!("http://127.0.0.1:{port}/health")).call().is_ok_and(|r| r.status() == 200)
}

/// Ask the router to load `model` now (`already running` counts as success).
pub fn load_model(ep: &Endpoint, model: &str) -> Result<()> {
    let base = ep.base_url.trim_end_matches("/v1");
    let body = serde_json::json!({ "model": model }).to_string();
    let mut resp = agent()
        .post(&format!("{base}/models/load"))
        .header("Authorization", &format!("Bearer {}", ep.key))
        .header("Content-Type", "application/json")
        .send(body.as_bytes())
        .map_err(|e| failed(format!("loading {model} failed: {e}")))?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().read_to_string().unwrap_or_default();
    if status == 200 || text.contains("already running") {
        Ok(())
    } else {
        Err(failed(format!("loading {model} failed: HTTP {status} {text}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_lists_installed_models_with_context() {
        let models: Vec<_> = catalog::catalog().into_iter().take(2).collect();
        let ini = preset_ini(&models, Path::new("/data/models"));
        assert!(ini.starts_with("[*]\nreasoning = off\n"));
        for m in &models {
            // `display()` keeps the platform separator (`\` on Windows).
            let path = Path::new("/data/models").join(&m.file);
            assert!(ini.contains(&format!("[{}]\nmodel = {}\nctx-size = {}", m.id, path.display(), m.ctx)));
        }
    }

    #[test]
    fn rejects_paths_the_ini_cannot_hold() {
        assert!(ini_safe(Path::new("/Users/a b/Library/Application Support/io.dint.voice/local-ai/models")));
        assert!(!ini_safe(Path::new("/tmp/x;y")));
        assert!(!ini_safe(Path::new("/tmp/x#y")));
        assert!(!ini_safe(Path::new("/tmp/x\ny")));
    }

    #[test]
    fn keys_are_random_hex() {
        let (a, b) = (random_key(), random_key());
        assert_eq!(a.len(), 48);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn nothing_starts_without_runtime_or_models() {
        let dir = tempfile::tempdir().unwrap();
        let ai = LocalAi::with_release(dir.path(), runtime::release_for("macos", "aarch64"));
        assert!(!ai.runtime_installed());
        assert!(ai.installed().is_empty());
        let e = ai.ensure_running().unwrap_err().to_string();
        assert!(e.contains("Models page"), "{e}");
        assert!(!ai.is_running());

        let none = LocalAi::with_release(dir.path(), None);
        assert!(!none.supported());
        assert!(none.ensure_running().is_err());
    }

    #[test]
    fn installed_needs_the_exact_size_and_delete_removes_it() {
        let dir = tempfile::tempdir().unwrap();
        let ai = LocalAi::with_release(dir.path(), None);
        let m = catalog::find("qwen3.5-0.8b").unwrap();
        fs::create_dir_all(ai.models_dir()).unwrap();
        fs::write(ai.model_path(&m), b"short").unwrap();
        assert!(!ai.is_installed(&m.id));
        fs::File::create(ai.model_path(&m)).unwrap().set_len(m.size_bytes).unwrap();
        assert!(ai.is_installed(&m.id));
        assert_eq!(ai.installed().len(), 1);
        fs::write(part_path(&ai.model_path(&catalog::find("gemma-3-1b").unwrap())), b"abc").unwrap();
        assert_eq!(ai.partial_bytes(&catalog::find("gemma-3-1b").unwrap()), Some(3));
        ai.delete(&m.id).unwrap();
        assert!(!ai.is_installed(&m.id));
        ai.delete("gemma-3-1b").unwrap();
        assert_eq!(ai.partial_bytes(&catalog::find("gemma-3-1b").unwrap()), None);
        assert!(ai.delete("nope").is_err());
    }
}
