//! `dint-media://` playback protocol (scoped to the data dir's `audio/` and
//! `video/`, HTTP Range support), waveform peaks and retention.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use tauri::http::{Request, Response, StatusCode, header};
use tauri::{AppHandle, Manager as _, State};
use time::OffsetDateTime;

use crate::commands::{CmdError, CmdResult};
use crate::state::AppState;

/// Custom protocol for audio/video playback (Range support).
pub const SCHEME: &str = "dint-media";
/// Largest slice served for one open-ended Range request.
const MAX_CHUNK: u64 = 4 * 1024 * 1024;
/// Allowed top-level folders under the data dir.
const ROOTS: [&str; 2] = ["audio", "video"];

/// Resolve `rel` under `root` without leaving it: rejects absolute paths,
/// `..`, prefixes and symlinks pointing outside.
pub fn scoped_path(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel_path = Path::new(rel);
    if rel.is_empty() || rel.contains('\0') || rel.contains('\\') || rel.split('/').any(str::is_empty) {
        return Err("invalid path".into());
    }
    for c in rel_path.components() {
        if !matches!(c, Component::Normal(_)) {
            return Err("path outside media folder".into());
        }
    }
    let joined = root.join(rel_path);
    if let (Ok(root_c), Ok(c)) = (root.canonicalize(), joined.canonicalize())
        && !c.starts_with(&root_c)
    {
        return Err("path outside media folder".into());
    }
    Ok(joined)
}

/// Map a `dint-media` URL path (`/audio/2026/12/x.wav`, percent-encoded) to a
/// file under `data_root`. Only `audio/` and `video/` are reachable.
pub fn resolve_media(data_root: &Path, url_path: &str) -> Result<PathBuf, String> {
    let decoded = percent_decode(url_path.trim_start_matches('/'))?;
    let first = decoded.split('/').next().unwrap_or_default();
    if !ROOTS.contains(&first) {
        return Err("not a media path".into());
    }
    let p = scoped_path(data_root, &decoded)?;
    // Double-check: the canonical target must stay inside its media folder.
    if let (Ok(base), Ok(c)) = (data_root.join(first).canonicalize(), p.canonicalize())
        && !c.starts_with(base)
    {
        return Err("path outside media folder".into());
    }
    Ok(p)
}

fn percent_decode(s: &str) -> Result<String, String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3).ok_or("bad escape")?;
            out.push(u8::from_str_radix(hex, 16).map_err(|_| "bad escape")?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "bad utf-8".into())
}

pub fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("wav") => "audio/wav",
        Some("mp3") => "audio/mpeg",
        Some("m4a") | Some("aac") => "audio/mp4",
        Some("ogg") | Some("opus") => "audio/ogg",
        Some("flac") => "audio/flac",
        Some("mp4") => "video/mp4",
        Some("mov") => "video/quicktime",
        Some("webm") => "video/webm",
        Some("mkv") => "video/x-matroska",
        _ => "application/octet-stream",
    }
}

/// Parsed `Range` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeReq {
    /// Inclusive byte range within the file.
    Satisfiable {
        start: u64,
        end: u64,
    },
    Unsatisfiable,
}

/// Parse a single `bytes=` range against `len`. `None` = no/ignored header
/// (serve the whole file). Multi-ranges use only the first range.
pub fn parse_range(header: Option<&str>, len: u64) -> Option<RangeReq> {
    let spec = header?.trim().strip_prefix("bytes=")?;
    let first = spec.split(',').next()?.trim();
    let (a, b) = first.split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    if len == 0 {
        return Some(RangeReq::Unsatisfiable);
    }
    let r = if a.is_empty() {
        // Suffix: last N bytes.
        let n: u64 = b.parse().ok()?;
        if n == 0 {
            return Some(RangeReq::Unsatisfiable);
        }
        RangeReq::Satisfiable { start: len.saturating_sub(n), end: len - 1 }
    } else {
        let start: u64 = a.parse().ok()?;
        if start >= len {
            return Some(RangeReq::Unsatisfiable);
        }
        let end = if b.is_empty() {
            (start + MAX_CHUNK - 1).min(len - 1)
        } else {
            let e: u64 = b.parse().ok()?;
            if e < start {
                return None;
            }
            e.min(len - 1)
        };
        RangeReq::Satisfiable { start, end }
    };
    Some(r)
}

fn read_slice(file: &mut File, start: u64, end: u64) -> std::io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::with_capacity((end - start + 1) as usize);
    file.take(end - start + 1).read_to_end(&mut buf)?;
    Ok(buf)
}

fn status(code: StatusCode) -> Response<Vec<u8>> {
    Response::builder().status(code).body(Vec::new()).expect("static response")
}

/// Serve one request (pure apart from the file read; tested).
pub fn serve(data_root: &Path, req: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let Ok(path) = resolve_media(data_root, req.uri().path()) else {
        return status(StatusCode::FORBIDDEN);
    };
    let Ok(mut file) = File::open(&path) else { return status(StatusCode::NOT_FOUND) };
    let len = match file.metadata() {
        Ok(m) if m.is_file() => m.len(),
        _ => return status(StatusCode::NOT_FOUND),
    };
    let ctype = content_type(&path);
    let range = req.headers().get(header::RANGE).and_then(|v| v.to_str().ok());
    let builder = Response::builder()
        .header(header::CONTENT_TYPE, ctype)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*");
    match parse_range(range, len) {
        Some(RangeReq::Unsatisfiable) => builder
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .header(header::CONTENT_RANGE, format!("bytes */{len}"))
            .body(Vec::new())
            .expect("static response"),
        Some(RangeReq::Satisfiable { start, end }) => match read_slice(&mut file, start, end) {
            Ok(body) => builder
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{len}"))
                .header(header::CONTENT_LENGTH, body.len())
                .body(body)
                .expect("static response"),
            Err(_) => status(StatusCode::INTERNAL_SERVER_ERROR),
        },
        None if len > MAX_CHUNK && req.method() != "HEAD" => {
            // Large file without Range: answer with the first chunk as 206 so
            // the webview switches to range requests instead of loading it all.
            let end = MAX_CHUNK - 1;
            match read_slice(&mut file, 0, end) {
                Ok(body) => builder
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(header::CONTENT_RANGE, format!("bytes 0-{end}/{len}"))
                    .header(header::CONTENT_LENGTH, body.len())
                    .body(body)
                    .expect("static response"),
                Err(_) => status(StatusCode::INTERNAL_SERVER_ERROR),
            }
        }
        None => {
            let mut body = Vec::new();
            if req.method() != "HEAD" && file.read_to_end(&mut body).is_err() {
                return status(StatusCode::INTERNAL_SERVER_ERROR);
            }
            builder
                .status(StatusCode::OK)
                .header(header::CONTENT_LENGTH, len)
                .body(body)
                .expect("static response")
        }
    }
}

pub fn protocol(ctx: tauri::UriSchemeContext<'_, tauri::Wry>, req: Request<Vec<u8>>) -> Response<Vec<u8>> {
    let Some(state) = ctx.app_handle().try_state::<AppState>() else {
        return status(StatusCode::SERVICE_UNAVAILABLE);
    };
    serve(state.dirs.root(), &req)
}

pub fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.clone();
    std::thread::Builder::new().name("dint-retention".into()).spawn(move || {
        // Give startup (recovery) a head start.
        std::thread::sleep(Duration::from_secs(60));
        let mut last: Option<OffsetDateTime> = None;
        loop {
            let now = dint_core::now();
            if retention_due(last, now) {
                run_retention(&handle);
                last = Some(now);
            }
            std::thread::sleep(Duration::from_secs(3600));
        }
    })?;
    Ok(())
}

/// Daily schedule: run at start, then once 24 h have passed.
pub fn retention_due(last: Option<OffsetDateTime>, now: OffsetDateTime) -> bool {
    match last {
        None => true,
        Some(l) => now - l >= time::Duration::hours(24) || now < l,
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionResult {
    pub deleted_files: usize,
    pub freed_bytes: u64,
    pub free_bytes: Option<u64>,
    pub low_disk: bool,
}

/// Enforce `retention.audio_days` / `retention.video_days` and warn on low disk.
pub fn run_retention(app: &AppHandle) -> RetentionResult {
    let state = app.state::<AppState>();
    let (audio_days, video_days, min_free_mb) = {
        let s = state.store();
        (
            s.get(&dint_store::keys::RETENTION_AUDIO_DAYS).ok().flatten(),
            s.get(&dint_store::keys::RETENTION_VIDEO_DAYS).ok().flatten(),
            s.get(&dint_store::keys::RECORDING_MIN_FREE_MB_AUDIO).unwrap_or(200),
        )
    };
    let protected = protected_ids(app);
    let mut res = RetentionResult::default();
    let now = dint_core::now();
    for (dir, days) in [(state.dirs.audio(), audio_days), (state.dirs.root().join("video"), video_days)] {
        let Some(days) = days.filter(|d| *d > 0) else { continue };
        if !dir.is_dir() {
            continue;
        }
        match dint_media::MediaStore::open(&dir).and_then(|ms| ms.enforce_retention(days, now, &protected)) {
            Ok(r) => {
                res.deleted_files += r.deleted.len();
                res.freed_bytes += r.freed_bytes;
            }
            Err(e) => tracing::warn!(dir = %dir.display(), "retention failed: {e}"),
        }
    }
    if res.deleted_files > 0 {
        tracing::info!(files = res.deleted_files, bytes = res.freed_bytes, "retention removed old media");
    }
    res.free_bytes = fs_free(state.dirs.root());
    if let Some(free) = res.free_bytes
        && free < min_free_mb.saturating_mul(2) * 1024 * 1024
    {
        res.low_disk = true;
        crate::ops::notify(
            app,
            dint_notify::Notification::new(
                dint_notify::NotificationKind::Error { code: "E_LOW_DISK".into() },
                "Low disk space",
                format!("Only {} MB free. Recordings may stop early.", free / (1024 * 1024)),
            ),
        );
    }
    res
}

fn fs_free(p: &Path) -> Option<u64> {
    (dint_capture::system_free_space())(p).ok()
}

/// File ids that must never be removed: the active recording's files.
fn protected_ids(app: &AppHandle) -> std::collections::HashSet<uuid::Uuid> {
    let mut out = std::collections::HashSet::new();
    let state = app.state::<AppState>();
    if let Ok(Some(r)) = state.store().active_recording(crate::meetings::DEVICE_ID) {
        out.insert(r.id.uuid());
    }
    out
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WaveformDto {
    pub duration_ms: u64,
    /// `[min, max]` pairs in `-1..1`, `width` buckets.
    pub peaks: Vec<[f32; 2]>,
}

/// Peaks for a media path (`audio/...wav`), cached in a `.peaks` sidecar.
#[tauri::command]
async fn waveform(state: State<'_, AppState>, path: String, width: u32) -> CmdResult<WaveformDto> {
    let p = resolve_media(state.dirs.root(), &path).map_err(CmdError::from)?;
    if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")) {
        return Err("Waveforms are only available for WAV audio".into());
    }
    let peaks = dint_media::peaks::load_or_build(&p)?;
    let dur = peaks.duration_ms();
    let width = width.clamp(16, 4096) as usize;
    let peaks = peaks.render(0, dur.max(1), width).into_iter().map(|b| [b.min, b.max]).collect();
    Ok(WaveformDto { duration_ms: dur, peaks })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageDto {
    pub free_bytes: Option<u64>,
    pub audio_dir: String,
    pub video_dir: String,
}

#[tauri::command]
async fn storage_info(state: State<'_, AppState>) -> CmdResult<StorageDto> {
    Ok(StorageDto {
        free_bytes: fs_free(state.dirs.root()),
        audio_dir: state.dirs.audio().display().to_string(),
        video_dir: state.dirs.root().join("video").display().to_string(),
    })
}

#[tauri::command]
async fn run_retention_now(app: AppHandle) -> CmdResult<RetentionResult> {
    Ok(run_retention(&app))
}

module_commands!(waveform, storage_info, run_retention_now);

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("data");
        std::fs::create_dir_all(root.join("audio/2026/12")).unwrap();
        std::fs::create_dir_all(root.join("video")).unwrap();
        std::fs::write(root.join("audio/2026/12/a b.wav"), (0u8..=99).collect::<Vec<_>>()).unwrap();
        std::fs::write(root.join("voice.db"), b"secret").unwrap();
        std::fs::write(tmp.path().join("outside.wav"), b"x").unwrap();
        (tmp, root)
    }

    fn get(root: &Path, path: &str, range: Option<&str>) -> Response<Vec<u8>> {
        let mut b = Request::builder().uri(format!("dint-media://localhost{path}"));
        if let Some(r) = range {
            b = b.header("Range", r);
        }
        serve(root, &b.body(Vec::new()).unwrap())
    }

    #[test]
    fn range_parsing() {
        assert_eq!(parse_range(None, 100), None);
        assert_eq!(parse_range(Some("bytes=0-9"), 100), Some(RangeReq::Satisfiable { start: 0, end: 9 }));
        assert_eq!(parse_range(Some("bytes=90-"), 100), Some(RangeReq::Satisfiable { start: 90, end: 99 }));
        assert_eq!(parse_range(Some("bytes=-10"), 100), Some(RangeReq::Satisfiable { start: 90, end: 99 }));
        assert_eq!(parse_range(Some("bytes=-500"), 100), Some(RangeReq::Satisfiable { start: 0, end: 99 }));
        assert_eq!(
            parse_range(Some("bytes=50-5000"), 100),
            Some(RangeReq::Satisfiable { start: 50, end: 99 })
        );
        assert_eq!(parse_range(Some("bytes=100-"), 100), Some(RangeReq::Unsatisfiable));
        assert_eq!(parse_range(Some("bytes=0-1,5-6"), 100), Some(RangeReq::Satisfiable { start: 0, end: 1 }));
        assert_eq!(parse_range(Some("bytes=9-3"), 100), None);
        assert_eq!(parse_range(Some("items=0-1"), 100), None);
        assert_eq!(
            parse_range(Some("bytes=0-"), 10 * MAX_CHUNK),
            Some(RangeReq::Satisfiable { start: 0, end: MAX_CHUNK - 1 })
        );
    }

    #[test]
    fn serves_slices() {
        let (_t, root) = fixture();
        let r = get(&root, "/audio/2026/12/a%20b.wav", Some("bytes=10-19"));
        assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(r.body(), &(10u8..=19).collect::<Vec<_>>());
        assert_eq!(r.headers()["content-range"], "bytes 10-19/100");
        assert_eq!(r.headers()["content-type"], "audio/wav");
        let r = get(&root, "/audio/2026/12/a%20b.wav", None);
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.body().len(), 100);
        assert_eq!(r.headers()["accept-ranges"], "bytes");
        let r = get(&root, "/audio/2026/12/a%20b.wav", Some("bytes=200-"));
        assert_eq!(r.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(r.headers()["content-range"], "bytes */100");
        assert_eq!(get(&root, "/audio/2026/12/missing.wav", None).status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn path_scoping() {
        let (_t, root) = fixture();
        for bad in [
            "/voice.db",
            "/audio/../voice.db",
            "/audio/%2e%2e/voice.db",
            "/audio/..%2F..%2Foutside.wav",
            "//etc/passwd",
            "/audio//etc/passwd",
            "/models/x.bin",
            "/audio/%00",
        ] {
            assert_eq!(get(&root, bad, None).status(), StatusCode::FORBIDDEN, "{bad}");
        }
        assert!(scoped_path(&root, "/abs").is_err());
        assert!(scoped_path(&root, "a/../../b").is_err());
        assert!(scoped_path(&root, "audio/2026/12/a b.wav").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escape_is_rejected() {
        let (t, root) = fixture();
        std::os::unix::fs::symlink(t.path().join("outside.wav"), root.join("audio/link.wav")).unwrap();
        assert_eq!(get(&root, "/audio/link.wav", None).status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn content_types() {
        assert_eq!(content_type(Path::new("x.MP4")), "video/mp4");
        assert_eq!(content_type(Path::new("x.wav")), "audio/wav");
        assert_eq!(content_type(Path::new("x")), "application/octet-stream");
    }

    #[test]
    fn retention_schedule() {
        let now = time::macros::datetime!(2026-12-09 12:00 UTC);
        assert!(retention_due(None, now));
        assert!(!retention_due(Some(now - time::Duration::hours(23)), now));
        assert!(retention_due(Some(now - time::Duration::hours(24)), now));
        assert!(retention_due(Some(now + time::Duration::hours(1)), now), "clock went backwards");
    }
}
