//! Model catalog and downloads.
//!
//! All models are single GGUF files published by the transcribe.cpp authors
//! under <https://huggingface.co/handy-computer>. Sizes and SHA-256 digests
//! are taken from the Hugging Face `x-linked-size` / `x-linked-etag` headers
//! of the pinned files.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use dint_plugin::{PluginError, Result};
use sha2::{Digest, Sha256};

/// One downloadable speech model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogModel {
    /// Stable id used in settings and in [`dint_plugin::SpeechEngine`] calls.
    pub id: &'static str,
    /// Human-readable name.
    pub name: &'static str,
    /// File name inside the models directory.
    pub file: &'static str,
    /// Download URL (follows redirects to the Hugging Face CDN).
    pub url: &'static str,
    /// Exact file size in bytes.
    pub size_bytes: u64,
    /// Lower-case hex SHA-256 of the file, when known.
    pub sha256: Option<&'static str>,
    /// ISO 639-1 codes the model transcribes.
    pub languages: &'static [&'static str],
    /// Supports live streaming (committed + tentative text).
    pub streaming: bool,
}

/// The 25 European languages of Parakeet v3 / Parakeet Ultra / Nemotron Labs Unified.
const EUROPEAN_25: &[&str] = &[
    "bg", "cs", "da", "de", "el", "en", "es", "et", "fi", "fr", "hr", "hu", "it", "lt", "lv", "mt", "nl",
    "pl", "pt", "ro", "ru", "sk", "sl", "sv", "uk",
];

/// Transcription-ready and broad-coverage locales of Nemotron 3.5 ASR Streaming (base codes).
const NEMOTRON_35: &[&str] = &[
    "ar", "bg", "cs", "da", "de", "en", "es", "et", "fi", "fr", "hi", "hr", "hu", "it", "ja", "ko", "nb",
    "nl", "pl", "pt", "ro", "ru", "sk", "sv", "tr", "uk", "vi", "zh",
];

/// Builds `https://huggingface.co/handy-computer/<repo>/resolve/main/<file>` at compile time.
macro_rules! const_url {
    ($repo:literal, $file:literal) => {
        concat!("https://huggingface.co/handy-computer/", $repo, "/resolve/main/", $file)
    };
}

const DEFAULT_MODEL: &str = "nemotron-unified-0.6b-q8";

/// All models the app offers, best default first.
pub fn catalog() -> Vec<CatalogModel> {
    vec![
        CatalogModel {
            id: DEFAULT_MODEL,
            name: "Nemotron Unified 0.6B (live + accurate, 25 languages)",
            file: "nemotron-labs-unified-asr-0.6b-Q8_0.gguf",
            url: const_url!(
                "nemotron-labs-unified-asr-0.6b-gguf",
                "nemotron-labs-unified-asr-0.6b-Q8_0.gguf"
            ),
            size_bytes: 740_361_088,
            sha256: Some("53af479a0b724cf53a4c60931bac1808f5cee6d3c0fe52bbd29a310ad8fd662c"),
            languages: EUROPEAN_25,
            streaming: true,
        },
        CatalogModel {
            id: "parakeet-ultra-q8",
            name: "Parakeet Ultra 0.6B (accurate, 25 languages)",
            file: "parakeet-ultra-Q8_0.gguf",
            url: const_url!("parakeet-ultra-gguf", "parakeet-ultra-Q8_0.gguf"),
            size_bytes: 740_363_168,
            sha256: Some("007a59761e9258779f189df396b50d12b83bb5b79e66df4b955c230d2f2a0a59"),
            languages: EUROPEAN_25,
            streaming: false,
        },
        CatalogModel {
            id: "nemotron-3.5-streaming-0.6b-q8",
            name: "Nemotron 3.5 Streaming 0.6B (live, 32 locales)",
            file: "nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf",
            url: const_url!(
                "nemotron-3.5-asr-streaming-0.6b-gguf",
                "nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf"
            ),
            size_bytes: 751_094_240,
            sha256: Some("b94545b313b3223fda7b2857a52681da813935c2127643d1e9ff0c23d988089c"),
            languages: NEMOTRON_35,
            streaming: true,
        },
        CatalogModel {
            id: "nemotron-unified-0.6b-q4",
            name: "Nemotron Unified 0.6B compact (live + accurate, 25 languages)",
            file: "nemotron-labs-unified-asr-0.6b-Q4_K_M.gguf",
            url: const_url!(
                "nemotron-labs-unified-asr-0.6b-gguf",
                "nemotron-labs-unified-asr-0.6b-Q4_K_M.gguf"
            ),
            size_bytes: 485_229_440,
            sha256: Some("60135c7fea8cfcce6df60da3edfc2de7cd372238b6dc32f8308d1e1b78eb3e21"),
            languages: EUROPEAN_25,
            streaming: true,
        },
        CatalogModel {
            id: "nemotron-en-streaming-0.6b-q8",
            name: "Nemotron Speech Streaming 0.6B (live, English)",
            file: "nemotron-speech-streaming-en-0.6b-Q8_0.gguf",
            url: const_url!(
                "nemotron-speech-streaming-en-0.6b-gguf",
                "nemotron-speech-streaming-en-0.6b-Q8_0.gguf"
            ),
            size_bytes: 729_650_176,
            sha256: Some("90d8c89714cd31efc88be62a40c6b2bea57e0cc2063af1ffe2c28f1a228ca110"),
            languages: &["en"],
            streaming: true,
        },
        CatalogModel {
            id: "parakeet-110m-q8",
            name: "Parakeet 110M (small, English)",
            file: "parakeet-tdt_ctc-110m-Q8_0.gguf",
            url: const_url!("parakeet-tdt_ctc-110m-gguf", "parakeet-tdt_ctc-110m-Q8_0.gguf"),
            size_bytes: 135_373_280,
            sha256: Some("7dd44c74a331d788a4e5f8b16913b3feb29ced22cf5613aad0e0f6cd30516296"),
            languages: &["en"],
            streaming: false,
        },
    ]
}

/// Recommended model: streams live and also serves the accurate pass, Dutch + English.
pub fn default_model_id() -> &'static str {
    DEFAULT_MODEL
}

/// Looks up a speech-model catalog entry by id.
pub fn find(id: &str) -> Option<CatalogModel> {
    catalog().into_iter().find(|m| m.id == id)
}

/// Looks up any downloadable model (speech or diarization) by id.
fn find_any(id: &str) -> Option<CatalogModel> {
    find(id).or_else(|| crate::diarize::find(id))
}

/// Path where a model lives (whether or not it is installed).
pub fn model_path(models_dir: &Path, model: &CatalogModel) -> PathBuf {
    models_dir.join(model.file)
}

/// True when the model file is present with the expected size. (The SHA-256 is
/// verified once at download time, not on every check.)
pub fn is_installed(models_dir: &Path, id: &str) -> bool {
    find_any(id).is_some_and(|m| {
        fs::metadata(model_path(models_dir, &m)).is_ok_and(|md| md.is_file() && md.len() == m.size_bytes)
    })
}

/// Downloads a catalog model (speech or diarization) into `models_dir` and returns its path.
///
/// Writes to `<file>.part`, verifies size and SHA-256, then renames atomically.
/// A `.part` left by an interrupted or cancelled download is resumed with an
/// HTTP range request when the server supports it. `progress(done, total)` is
/// called as bytes arrive; setting `cancel` aborts with an error (keeping the
/// `.part` for a later resume). Blocking; run it on a background thread.
pub fn download(
    models_dir: &Path,
    id: &str,
    progress: &mut dyn FnMut(u64, Option<u64>),
    cancel: &AtomicBool,
) -> Result<PathBuf> {
    let model = find_any(id).ok_or_else(|| PluginError::Failed(format!("unknown model '{id}'")))?;
    let target = model_path(models_dir, &model);
    if is_installed(models_dir, id) {
        progress(model.size_bytes, Some(model.size_bytes));
        return Ok(target);
    }
    fetch(&target, model.url, Some(model.size_bytes), model.sha256, progress, cancel)?;
    Ok(target)
}

fn failed(msg: impl Into<String>) -> PluginError {
    PluginError::Failed(msg.into())
}

fn part_path(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    target.with_file_name(name)
}

/// Downloads `url` to `target` via `<target>.part`, verifying size and digest.
///
/// Resumes an earlier `.part` with an HTTP range request; `cancel` aborts and
/// keeps the `.part`. Blocking. Also used for the local AI runtime and models.
pub fn fetch(
    target: &Path,
    url: &str,
    expected_size: Option<u64>,
    sha256: Option<&str>,
    progress: &mut dyn FnMut(u64, Option<u64>),
    cancel: &AtomicBool,
) -> Result<()> {
    let dir = target.parent().ok_or_else(|| failed("model path has no parent directory"))?;
    fs::create_dir_all(dir)
        .map_err(|e| failed(format!("cannot create models directory {}: {e}", dir.display())))?;
    let part = part_path(target);

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .user_agent(concat!("dint-voice/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();

    // Resume state: bytes already in the .part file and their running hash.
    let mut hasher = Sha256::new();
    let mut have = match fs::metadata(&part) {
        Ok(md) if expected_size.is_some_and(|s| md.len() > 0 && md.len() < s) => {
            hash_file(&part, &mut hasher)?;
            md.len()
        }
        Ok(_) => {
            let _ = fs::remove_file(&part);
            0
        }
        Err(_) => 0,
    };

    let mut response = None;
    for _ in 0..2 {
        if cancel.load(Ordering::Relaxed) {
            return Err(failed("download cancelled"));
        }
        let mut req = agent.get(url);
        if have > 0 {
            req = req.header("Range", format!("bytes={have}-"));
        }
        let resp = req.call().map_err(|e| failed(format!("download of {url} failed: {e}")))?;
        match resp.status().as_u16() {
            206 if have > 0 => {
                response = Some(resp);
                break;
            }
            200 => {
                // Full body (no range support or fresh download): start over.
                have = 0;
                hasher = Sha256::new();
                response = Some(resp);
                break;
            }
            416 if have > 0 => {
                // Our partial file does not fit the remote file; restart.
                let _ = fs::remove_file(&part);
                have = 0;
                hasher = Sha256::new();
            }
            code => return Err(failed(format!("download of {url} failed: HTTP {code}"))),
        }
    }
    let resp = response.ok_or_else(|| failed(format!("download of {url} failed: server rejected resume")))?;

    let total = resp.body().content_length().map(|n| n + have).or(expected_size);
    let mut file = if have > 0 {
        let mut f = OpenOptions::new()
            .append(true)
            .open(&part)
            .map_err(|e| failed(format!("cannot open {}: {e}", part.display())))?;
        f.seek(SeekFrom::End(0)).map_err(|e| failed(format!("cannot seek {}: {e}", part.display())))?;
        f
    } else {
        File::create(&part).map_err(|e| failed(format!("cannot create {}: {e}", part.display())))?
    };

    let mut reader = resp.into_body().into_reader();
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = have;
    progress(done, total);
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = file.flush();
            return Err(failed("download cancelled"));
        }
        let n = reader.read(&mut buf).map_err(|e| failed(format!("download of {url} interrupted: {e}")))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| failed(format!("cannot write {}: {e}", part.display())))?;
        hasher.update(&buf[..n]);
        done += n as u64;
        progress(done, total);
    }
    file.sync_all().map_err(|e| failed(format!("cannot write {}: {e}", part.display())))?;
    drop(file);

    if let Some(size) = expected_size
        && done != size
    {
        let _ = fs::remove_file(&part);
        return Err(failed(format!("download of {url} is incomplete: got {done} of {size} bytes")));
    }
    if let Some(want) = sha256 {
        let got = hex(&hasher.finalize());
        if !got.eq_ignore_ascii_case(want) {
            let _ = fs::remove_file(&part);
            return Err(failed(format!("checksum mismatch for {url}: expected {want}, got {got}")));
        }
    }
    fs::rename(&part, target)
        .map_err(|e| failed(format!("cannot move {} into place: {e}", target.display())))?;
    Ok(())
}

fn hash_file(path: &Path, hasher: &mut Sha256) -> Result<()> {
    let mut f = File::open(path).map_err(|e| failed(format!("cannot read {}: {e}", path.display())))?;
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| failed(format!("cannot read {}: {e}", path.display())))?;
        if n == 0 {
            return Ok(());
        }
        hasher.update(&buf[..n]);
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::io::BufRead;
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn catalog_is_sane() {
        let models = catalog();
        assert!(!models.is_empty());
        let ids: HashSet<_> = models.iter().map(|m| m.id).collect();
        assert_eq!(ids.len(), models.len(), "duplicate ids");
        let files: HashSet<_> = models.iter().map(|m| m.file).collect();
        assert_eq!(files.len(), models.len(), "duplicate files");
        for m in &models {
            assert!(m.url.starts_with("https://huggingface.co/handy-computer/"), "{}", m.id);
            assert!(m.url.ends_with(m.file), "{}", m.id);
            assert!(m.file.ends_with(".gguf"));
            assert!(m.size_bytes > 100_000_000, "{}", m.id);
            let sha = m.sha256.expect("all catalog models are pinned");
            assert_eq!(sha.len(), 64);
            assert!(sha.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
            assert!(!m.languages.is_empty());
        }
        let default = find(default_model_id()).expect("default model in catalog");
        assert!(default.streaming);
        assert!(default.languages.contains(&"nl") && default.languages.contains(&"en"));
        assert!(default.size_bytes < 1_000_000_000);
        // Dutch: at least one streaming and one accurate (non-streaming) choice.
        assert!(models.iter().any(|m| !m.streaming && m.languages.contains(&"nl")));
    }

    #[test]
    fn is_installed_checks_presence_and_size() {
        let dir = tempfile::tempdir().unwrap();
        let m = find("parakeet-110m-q8").unwrap();
        assert!(!is_installed(dir.path(), m.id));
        assert!(!is_installed(dir.path(), "does-not-exist"));
        let path = model_path(dir.path(), &m);
        fs::write(&path, b"truncated").unwrap();
        assert!(!is_installed(dir.path(), m.id));
        File::create(&path).unwrap().set_len(m.size_bytes).unwrap();
        assert!(is_installed(dir.path(), m.id));
    }

    #[test]
    fn download_unknown_model_fails() {
        let dir = tempfile::tempdir().unwrap();
        let err = download(dir.path(), "nope", &mut |_, _| {}, &AtomicBool::new(false)).unwrap_err();
        assert!(err.to_string().contains("unknown model"));
    }

    /// Minimal HTTP/1.1 server returning `body`; honours `Range: bytes=N-`.
    fn serve(body: Vec<u8>) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits2 = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                hits2.fetch_add(1, Ordering::SeqCst);
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut start = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    if let Some(r) = lower.strip_prefix("range: bytes=") {
                        start = r.trim().trim_end_matches('-').parse().unwrap_or(0);
                    }
                }
                let head = if start > 0 {
                    format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                        body.len() - start,
                        start,
                        body.len() - 1,
                        body.len()
                    )
                } else {
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())
                };
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body[start..]);
            }
        });
        (format!("http://{addr}/model.gguf"), hits)
    }

    fn payload() -> (Vec<u8>, String) {
        let body: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
        let sha = hex(&Sha256::digest(&body));
        (body, sha)
    }

    #[test]
    fn fetch_downloads_and_verifies() {
        let (body, sha) = payload();
        let (url, _) = serve(body.clone());
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("sub").join("model.gguf");
        let mut last = (0, None);
        let mut calls = 0;
        fetch(
            &target,
            &url,
            Some(body.len() as u64),
            Some(&sha),
            &mut |d, t| {
                calls += 1;
                last = (d, t);
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(fs::read(&target).unwrap(), body);
        assert!(!part_path(&target).exists());
        assert!(calls >= 2);
        assert_eq!(last, (body.len() as u64, Some(body.len() as u64)));
    }

    #[test]
    fn fetch_rejects_bad_checksum() {
        let (body, _) = payload();
        let (url, _) = serve(body.clone());
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("model.gguf");
        let bad = "0".repeat(64);
        let err = fetch(
            &target,
            &url,
            Some(body.len() as u64),
            Some(&bad),
            &mut |_, _| {},
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(err.to_string().contains("checksum mismatch"), "{err}");
        assert!(!target.exists());
        assert!(!part_path(&target).exists());
    }

    #[test]
    fn fetch_rejects_wrong_size() {
        let (body, _) = payload();
        let (url, _) = serve(body.clone());
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("model.gguf");
        let err =
            fetch(&target, &url, Some(body.len() as u64 + 1), None, &mut |_, _| {}, &AtomicBool::new(false))
                .unwrap_err();
        assert!(err.to_string().contains("incomplete"), "{err}");
        assert!(!target.exists());
    }

    #[test]
    fn fetch_honours_cancel() {
        let (body, sha) = payload();
        let (url, hits) = serve(body.clone());
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("model.gguf");
        let err =
            fetch(&target, &url, Some(body.len() as u64), Some(&sha), &mut |_, _| {}, &AtomicBool::new(true))
                .unwrap_err();
        assert!(err.to_string().contains("cancelled"));
        assert!(!target.exists());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn fetch_resumes_partial_file() {
        let (body, sha) = payload();
        let (url, _) = serve(body.clone());
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("model.gguf");
        fs::write(part_path(&target), &body[..300_000]).unwrap();
        let mut first = None;
        fetch(
            &target,
            &url,
            Some(body.len() as u64),
            Some(&sha),
            &mut |d, _| {
                first.get_or_insert(d);
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(first, Some(300_000), "resumed from the partial file");
        assert_eq!(fs::read(&target).unwrap(), body);
    }
}
