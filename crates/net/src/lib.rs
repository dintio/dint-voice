//! Shared HTTP client for Dint Voice.
//!
//! All network traffic of the host (LLM providers, cloud STT, CLIProxyAPI,
//! own server, model downloads) goes through [`NetClient`]. The webview never
//! talks to providers directly (see `docs/plan/03-tauri-network.md`).
//!
//! * **Profiles** set timeouts and retry budgets per kind of traffic.
//! * **Retries** with exponential backoff and jitter on transport errors and
//!   429/502/503/504, honouring `Retry-After`.
//! * **Local-only mode** refuses every non-loopback host.
//! * **Redaction**: secret headers never reach the logs.
//! * **Verified downloads**: stream to `.part`, check SHA-256, rename atomically.
//!
//! The client is blocking. Call it from a worker thread (in Tauri: from
//! `tauri::async_runtime::spawn_blocking`), never from inside a tokio task.

pub mod testing;

use std::io::{Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::StatusCode;
use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::header::{HeaderMap, RETRY_AFTER};
use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use url::Url;

pub use reqwest::Method;
pub use reqwest::blocking::multipart;

/// Header names whose values are never logged.
pub const SECRET_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "api-key",
    "cookie",
    "set-cookie",
    "x-management-key",
];

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("blocked by local-only mode: {0}")]
    Blocked(String),
    #[error("invalid url: {0}")]
    InvalidUrl(String),
    #[error("http {status}: {body}")]
    Http { status: u16, body: String },
    #[error("network: {0}")]
    Transport(String),
    #[error("checksum mismatch: expected {expected}, got {actual}")]
    Checksum { expected: String, actual: String },
    #[error("invalid response: {0}")]
    Decode(String),
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
}

impl NetError {
    /// HTTP status, if the server answered.
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Http { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// True for errors worth retrying later (offline, rate limit, server error).
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Transport(_) => true,
            Self::Http { status, .. } => is_retryable_status(*status),
            _ => false,
        }
    }

    /// True for 401/403: the key or login is wrong; retrying won't help.
    pub fn is_auth(&self) -> bool {
        matches!(self.status(), Some(401 | 403))
    }
}

pub type Result<T, E = NetError> = std::result::Result<T, E>;

/// Kind of traffic. Each profile has its own timeouts and retry budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Profile {
    Llm,
    Stt,
    CliProxy,
    Server,
    Update,
    Download,
}

impl Profile {
    pub fn connect_timeout(self) -> Duration {
        match self {
            Self::CliProxy => Duration::from_secs(3),
            _ => Duration::from_secs(10),
        }
    }

    /// Total timeout per attempt. `None` for downloads (they can take long).
    pub fn timeout(self) -> Option<Duration> {
        match self {
            Self::Llm => Some(Duration::from_secs(120)),
            Self::Stt => Some(Duration::from_secs(300)),
            Self::CliProxy => Some(Duration::from_secs(120)),
            Self::Server => Some(Duration::from_secs(60)),
            Self::Update => Some(Duration::from_secs(30)),
            Self::Download => None,
        }
    }

    pub fn max_retries(self) -> u32 {
        match self {
            Self::Llm | Self::Stt | Self::CliProxy => 2,
            Self::Server | Self::Update => 3,
            Self::Download => 4,
        }
    }
}

/// Client-wide configuration.
#[derive(Debug, Clone)]
pub struct NetConfig {
    /// Refuse every host that is not loopback (privacy mode / offline).
    pub local_only: bool,
    /// Optional proxy URL (`http://`, `https://` or `socks5://`).
    pub proxy: Option<String>,
    pub user_agent: String,
    /// Base delay for exponential backoff.
    pub backoff_base: Duration,
    /// Upper bound for one backoff or `Retry-After` wait.
    pub backoff_max: Duration,
}

impl Default for NetConfig {
    fn default() -> Self {
        Self {
            local_only: false,
            proxy: None,
            user_agent: format!("DintVoice/{}", env!("CARGO_PKG_VERSION")),
            backoff_base: Duration::from_millis(500),
            backoff_max: Duration::from_secs(30),
        }
    }
}

/// Blocking HTTP client for one [`Profile`].
#[derive(Clone)]
pub struct NetClient {
    client: Client,
    cfg: NetConfig,
    profile: Profile,
}

impl std::fmt::Debug for NetClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetClient")
            .field("profile", &self.profile)
            .field("local_only", &self.cfg.local_only)
            .finish()
    }
}

impl NetClient {
    pub fn new(profile: Profile, cfg: NetConfig) -> Result<Self> {
        let mut b =
            Client::builder().user_agent(cfg.user_agent.clone()).connect_timeout(profile.connect_timeout());
        b = b.timeout(profile.timeout());
        if let Some(p) = &cfg.proxy {
            b = b.proxy(reqwest::Proxy::all(p).map_err(|e| NetError::InvalidUrl(e.to_string()))?);
        }
        let client = b.build().map_err(|e| NetError::Transport(e.to_string()))?;
        Ok(Self { client, cfg, profile })
    }

    pub fn profile(&self) -> Profile {
        self.profile
    }

    pub fn config(&self) -> &NetConfig {
        &self.cfg
    }

    /// Parse `url` and enforce local-only mode.
    pub fn check_url(&self, url: &str) -> Result<Url> {
        let u = Url::parse(url).map_err(|e| NetError::InvalidUrl(format!("{}: {e}", redact_url(url))))?;
        if !matches!(u.scheme(), "http" | "https") {
            return Err(NetError::InvalidUrl(format!("unsupported scheme {}", u.scheme())));
        }
        if self.cfg.local_only && !is_loopback(&u) {
            return Err(NetError::Blocked(u.host_str().unwrap_or("").to_owned()));
        }
        Ok(u)
    }

    /// Send a request built by `build`, retrying transient failures.
    ///
    /// `build` is called once per attempt, so bodies are rebuilt each time.
    /// Returns the successful (2xx) response; other statuses become
    /// [`NetError::Http`] with the (truncated) body.
    pub fn send(
        &self,
        method: Method,
        url: &str,
        build: impl Fn(RequestBuilder) -> RequestBuilder,
    ) -> Result<Response> {
        let u = self.check_url(url)?;
        let mut attempt = 0;
        loop {
            let req = build(self.client.request(method.clone(), u.clone()));
            let started = std::time::Instant::now();
            let outcome = req.send();
            match outcome {
                Ok(resp) if resp.status().is_success() => {
                    tracing::debug!(profile = ?self.profile, %method, url = %redact_url(u.as_str()), status = resp.status().as_u16(), ms = started.elapsed().as_millis() as u64, "http ok");
                    return Ok(resp);
                }
                Ok(resp) => {
                    let status = resp.status();
                    let wait = retry_after(resp.headers());
                    let body = truncate(&resp.text().unwrap_or_default(), 2000);
                    tracing::warn!(profile = ?self.profile, %method, url = %redact_url(u.as_str()), status = status.as_u16(), attempt, "http error");
                    if is_retryable_status(status.as_u16()) && attempt < self.profile.max_retries() {
                        attempt += 1;
                        std::thread::sleep(
                            wait.unwrap_or_else(|| self.backoff(attempt)).min(self.cfg.backoff_max),
                        );
                        continue;
                    }
                    return Err(NetError::Http { status: status.as_u16(), body });
                }
                Err(e) => {
                    let msg = redact_text_url(&e.to_string());
                    tracing::warn!(profile = ?self.profile, %method, url = %redact_url(u.as_str()), attempt, error = %msg, "http transport error");
                    if attempt < self.profile.max_retries()
                        && (e.is_connect() || e.is_timeout() || e.is_request())
                    {
                        attempt += 1;
                        std::thread::sleep(self.backoff(attempt));
                        continue;
                    }
                    return Err(NetError::Transport(msg));
                }
            }
        }
    }

    pub fn get_json<T: DeserializeOwned>(&self, url: &str, headers: &[(&str, &str)]) -> Result<T> {
        let resp = self.send(Method::GET, url, |b| with_headers(b, headers))?;
        decode(resp)
    }

    pub fn post_json<B: Serialize, T: DeserializeOwned>(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        body: &B,
    ) -> Result<T> {
        let resp = self.send(Method::POST, url, |b| with_headers(b, headers).json(body))?;
        decode(resp)
    }

    /// Exponential backoff with jitter: base * 2^(attempt-1) ± 25%.
    pub fn backoff(&self, attempt: u32) -> Duration {
        backoff(self.cfg.backoff_base, self.cfg.backoff_max, attempt, jitter_seed())
    }

    /// Stream `url` to `dest`, verifying SHA-256 when given.
    ///
    /// Writes `dest.part` first and renames on success, so a half download
    /// never looks complete. `progress(done, total)` is called per chunk.
    pub fn download(
        &self,
        url: &str,
        dest: &Path,
        sha256: Option<&str>,
        mut progress: impl FnMut(u64, Option<u64>),
    ) -> Result<DownloadResult> {
        let mut resp = self.send(Method::GET, url, |b| b)?;
        let total = resp.content_length();
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let part = part_path(dest);
        let mut file = std::fs::File::create(&part)?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut done = 0u64;
        let res: Result<()> = (|| {
            loop {
                let n = resp.read(&mut buf).map_err(|e| NetError::Transport(e.to_string()))?;
                if n == 0 {
                    break;
                }
                file.write_all(&buf[..n])?;
                hasher.update(&buf[..n]);
                done += n as u64;
                progress(done, total);
            }
            file.sync_all()?;
            Ok(())
        })();
        if let Err(e) = res {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
        let actual = hex(&hasher.finalize());
        if let Some(expected) = sha256
            && !expected.eq_ignore_ascii_case(&actual)
        {
            let _ = std::fs::remove_file(&part);
            return Err(NetError::Checksum { expected: expected.to_lowercase(), actual });
        }
        std::fs::rename(&part, dest)?;
        Ok(DownloadResult { path: dest.to_owned(), bytes: done, sha256: actual })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadResult {
    pub path: PathBuf,
    pub bytes: u64,
    pub sha256: String,
}

/// Add headers to a request builder.
pub fn with_headers(mut b: RequestBuilder, headers: &[(&str, &str)]) -> RequestBuilder {
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    b
}

/// Decode a JSON response body.
pub fn decode<T: DeserializeOwned>(resp: Response) -> Result<T> {
    let text = resp.text().map_err(|e| NetError::Transport(e.to_string()))?;
    serde_json::from_str(&text).map_err(|e| NetError::Decode(format!("{e}: {}", truncate(&text, 300))))
}

pub fn is_retryable_status(s: u16) -> bool {
    matches!(s, 408 | 429 | 500 | 502 | 503 | 504)
}

/// True if the URL points at this machine.
pub fn is_loopback(u: &Url) -> bool {
    match u.host() {
        Some(url::Host::Domain(d)) => {
            d.eq_ignore_ascii_case("localhost") || d.to_ascii_lowercase().ends_with(".localhost")
        }
        Some(url::Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
        Some(url::Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
        None => false,
    }
}

/// Header list safe for logs: secret values replaced by `***`.
pub fn redact_headers(h: &HeaderMap) -> Vec<(String, String)> {
    h.iter()
        .map(|(k, v)| {
            let name = k.as_str().to_ascii_lowercase();
            let val = if SECRET_HEADERS.contains(&name.as_str()) {
                "***".to_owned()
            } else {
                v.to_str().unwrap_or("<binary>").to_owned()
            };
            (name, val)
        })
        .collect()
}

/// Strip user info and query string from a URL for logging.
pub fn redact_url(url: &str) -> String {
    match Url::parse(url) {
        Ok(mut u) => {
            let _ = u.set_username("");
            let _ = u.set_password(None);
            if u.query().is_some() {
                u.set_query(Some("…"));
            }
            u.to_string()
        }
        Err(_) => "<invalid url>".to_owned(),
    }
}

fn redact_text_url(s: &str) -> String {
    // reqwest error messages embed the URL; drop query strings.
    s.split_whitespace()
        .map(|w| {
            let trimmed = w.trim_matches(|c| c == '(' || c == ')' || c == ',');
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                w.replace(trimmed, &redact_url(trimmed))
            } else {
                w.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parse `Retry-After` (seconds or HTTP date).
pub fn retry_after(h: &HeaderMap) -> Option<Duration> {
    let v = h.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(secs) = v.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    let when = httpdate_to_unix(v)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(Duration::from_secs(when.saturating_sub(now)))
}

/// Minimal RFC 7231 IMF-fixdate parser ("Sun, 06 Nov 1994 08:49:37 GMT").
fn httpdate_to_unix(s: &str) -> Option<u64> {
    let parts: Vec<&str> = s.split_whitespace().collect();
    if parts.len() != 6 || parts[5] != "GMT" {
        return None;
    }
    let day: u64 = parts[1].parse().ok()?;
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
        .iter()
        .position(|m| *m == parts[2])? as u64
        + 1;
    let year: i64 = parts[3].parse().ok()?;
    let hms: Vec<u64> = parts[4].split(':').filter_map(|x| x.parse().ok()).collect();
    if hms.len() != 3 {
        return None;
    }
    // Days from civil (Howard Hinnant).
    let (y, m) = if month <= 2 { (year - 1, month + 9) } else { (year, month - 3) };
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    Some(days as u64 * 86_400 + hms[0] * 3600 + hms[1] * 60 + hms[2])
}

fn backoff(base: Duration, max: Duration, attempt: u32, seed: u64) -> Duration {
    let exp = base.saturating_mul(1u32 << attempt.saturating_sub(1).min(16));
    let ms = exp.as_millis() as u64;
    // ±25% jitter.
    let span = ms / 2;
    let jittered = if span == 0 { ms } else { ms - ms / 4 + seed % (span + 1) };
    Duration::from_millis(jittered).min(max)
}

fn jitter_seed() -> u64 {
    let n = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos() as u64).unwrap_or(0);
    n.wrapping_mul(6_364_136_223_846_793_005).rotate_left(17)
}

fn part_path(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

/// Status helper for callers matching on reqwest codes.
pub fn status_text(s: u16) -> &'static str {
    StatusCode::from_u16(s).ok().and_then(|c| c.canonical_reason()).unwrap_or("unknown")
}

#[cfg(test)]
mod tests {
    use super::testing::{MockServer, Reply};
    use super::*;

    fn fast() -> NetConfig {
        NetConfig {
            backoff_base: Duration::from_millis(5),
            backoff_max: Duration::from_millis(50),
            ..NetConfig::default()
        }
    }

    #[test]
    fn local_only_blocks_remote_hosts() {
        let c = NetClient::new(Profile::Llm, NetConfig { local_only: true, ..fast() }).unwrap();
        assert!(matches!(c.check_url("https://api.openai.com/v1"), Err(NetError::Blocked(_))));
        assert!(c.check_url("http://127.0.0.1:8317/v1").is_ok());
        assert!(c.check_url("http://localhost:11434").is_ok());
        assert!(c.check_url("http://[::1]:1234").is_ok());
        assert!(matches!(c.check_url("file:///etc/passwd"), Err(NetError::InvalidUrl(_))));
    }

    #[test]
    fn retries_on_429_and_honours_retry_after() {
        let srv = MockServer::start(vec![
            Reply::new(429, "slow down").header("Retry-After", "0"),
            Reply::new(503, "busy"),
            Reply::json(200, r#"{"ok":true}"#),
        ]);
        let c = NetClient::new(Profile::Server, fast()).unwrap();
        let v: serde_json::Value = c.get_json(&srv.url("/x"), &[]).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(srv.requests().len(), 3);
    }

    #[test]
    fn gives_up_after_budget_and_keeps_status() {
        let srv = MockServer::start(vec![Reply::new(503, "a"), Reply::new(503, "b"), Reply::new(503, "c")]);
        let c = NetClient::new(Profile::Llm, fast()).unwrap();
        let err = c.get_json::<serde_json::Value>(&srv.url("/x"), &[]).unwrap_err();
        assert_eq!(err.status(), Some(503));
        assert!(err.is_transient());
        assert_eq!(srv.requests().len(), 3);
    }

    #[test]
    fn no_retry_on_auth_errors() {
        let srv = MockServer::start(vec![Reply::new(401, "bad key")]);
        let c = NetClient::new(Profile::Llm, fast()).unwrap();
        let err = c
            .get_json::<serde_json::Value>(&srv.url("/x"), &[("Authorization", "Bearer sk-secret")])
            .unwrap_err();
        assert!(err.is_auth());
        assert!(!err.to_string().contains("sk-secret"));
        assert_eq!(srv.requests().len(), 1);
        assert_eq!(srv.requests()[0].header("authorization").as_deref(), Some("Bearer sk-secret"));
    }

    #[test]
    fn transport_error_when_nothing_listens() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let c = NetClient::new(Profile::Update, fast()).unwrap();
        let err =
            c.get_json::<serde_json::Value>(&format!("http://127.0.0.1:{port}/?token=abc"), &[]).unwrap_err();
        assert!(matches!(err, NetError::Transport(_)), "{err:?}");
        assert!(!err.to_string().contains("abc"));
    }

    #[test]
    fn decode_error_is_reported() {
        let srv = MockServer::start(vec![Reply::json(200, "not json")]);
        let c = NetClient::new(Profile::Llm, fast()).unwrap();
        assert!(matches!(c.get_json::<serde_json::Value>(&srv.url("/"), &[]), Err(NetError::Decode(_))));
    }

    #[test]
    fn post_json_sends_body() {
        let srv = MockServer::start(vec![Reply::json(200, "{}")]);
        let c = NetClient::new(Profile::Llm, fast()).unwrap();
        let _: serde_json::Value = c.post_json(&srv.url("/p"), &[], &serde_json::json!({"a": 1})).unwrap();
        let r = &srv.requests()[0];
        assert_eq!(r.method, "POST");
        assert_eq!(r.path, "/p");
        assert_eq!(r.body_str(), r#"{"a":1}"#);
        assert!(r.header("user-agent").unwrap().starts_with("DintVoice/"));
    }

    #[test]
    fn download_verifies_checksum_and_renames() {
        let body = vec![7u8; 200_000];
        let sum = sha256_hex(&body);
        let srv = MockServer::start(vec![Reply::bytes(200, body.clone()), Reply::bytes(200, body.clone())]);
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("m/model.bin");
        let c = NetClient::new(Profile::Download, fast()).unwrap();
        let mut last = 0;
        let r = c
            .download(&srv.url("/m"), &dest, Some(&sum.to_uppercase()), |d, t| {
                assert_eq!(t, Some(200_000));
                last = d;
            })
            .unwrap();
        assert_eq!(r.bytes, 200_000);
        assert_eq!(last, 200_000);
        assert_eq!(std::fs::read(&dest).unwrap(), body);

        let dest2 = dir.path().join("bad.bin");
        let err = c.download(&srv.url("/m"), &dest2, Some(&"0".repeat(64)), |_, _| {}).unwrap_err();
        assert!(matches!(err, NetError::Checksum { .. }));
        assert!(!dest2.exists());
        assert!(!part_path(&dest2).exists());
    }

    #[test]
    fn redaction() {
        let mut h = HeaderMap::new();
        h.insert("Authorization", "Bearer x".parse().unwrap());
        h.insert("x-api-key", "k".parse().unwrap());
        h.insert("accept", "json".parse().unwrap());
        let r = redact_headers(&h);
        assert!(r.contains(&("authorization".into(), "***".into())));
        assert!(r.contains(&("x-api-key".into(), "***".into())));
        assert!(r.contains(&("accept".into(), "json".into())));
        assert_eq!(redact_url("https://u:p@h.com/a?key=1"), "https://h.com/a?%E2%80%A6");
    }

    #[test]
    fn backoff_grows_and_is_capped() {
        let b = Duration::from_millis(100);
        let m = Duration::from_secs(1);
        for seed in [0, 1, 999, u64::MAX] {
            let d1 = backoff(b, m, 1, seed).as_millis();
            assert!((75..=125).contains(&d1), "{d1}");
            let d3 = backoff(b, m, 3, seed).as_millis();
            assert!((300..=500).contains(&d3), "{d3}");
            assert!(backoff(b, m, 20, seed) <= m);
        }
    }

    #[test]
    fn http_date_parsing() {
        assert_eq!(httpdate_to_unix("Sun, 06 Nov 1994 08:49:37 GMT"), Some(784_111_777));
        assert_eq!(httpdate_to_unix("garbage"), None);
    }

    #[test]
    fn truncate_respects_char_boundaries() {
        assert_eq!(truncate("ééé", 3), "é…");
        assert_eq!(truncate("abc", 5), "abc");
    }
}
