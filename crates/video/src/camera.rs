//! Webcam recording through the ffmpeg sidecar (`io.dint.webcam-ffmpeg`).
//!
//! ffmpeg captures the camera itself (`avfoundation` on macOS, `dshow` on
//! Windows, `v4l2` on Linux), encodes H.264 and writes a fragmented MP4
//! (`+frag_keyframe+empty_moov`) so a crash leaves a file that
//! [`crate::repair_fmp4`] can cut back to its last complete fragment.
//!
//! Everything that decides *what* ffmpeg does is pure and unit tested:
//! device-list parsing ([`parse_avfoundation_devices`],
//! [`parse_dshow_devices`]), the capture command line ([`CameraCapture::args`])
//! and permission detection ([`is_permission_error`]). [`CameraRecorder`] runs
//! the process; [`CameraTrackWriter`] plugs it into a
//! `dint_capture::RecordingSession` next to the microphone track.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dint_capture::{FinishedTrack, TrackWriter};
use dint_core::{RecordingClock, TrackKind};
use serde::{Deserialize, Serialize};

use crate::error::{VideoError, VideoResult};

/// Lines of ffmpeg stderr kept for error messages.
const STDERR_TAIL: usize = 40;

/// Capture backend (ffmpeg input format).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraBackend {
    /// macOS `-f avfoundation`; device id = video device index.
    AvFoundation,
    /// Windows `-f dshow`; device id = friendly name.
    DShow,
    /// Linux `-f v4l2`; device id = `/dev/videoN`.
    V4l2,
}

impl CameraBackend {
    /// Backend for the platform this binary was built for.
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::AvFoundation
        } else if cfg!(target_os = "windows") {
            Self::DShow
        } else {
            Self::V4l2
        }
    }

    /// ffmpeg `-f` value.
    pub fn format(self) -> &'static str {
        match self {
            Self::AvFoundation => "avfoundation",
            Self::DShow => "dshow",
            Self::V4l2 => "v4l2",
        }
    }

    /// Arguments that make ffmpeg print the device list on stderr (`None`
    /// for v4l2, which is listed from `/dev`).
    pub fn list_args(self) -> Option<Vec<&'static str>> {
        match self {
            Self::AvFoundation => {
                Some(vec!["-hide_banner", "-f", "avfoundation", "-list_devices", "true", "-i", ""])
            }
            Self::DShow => Some(vec!["-hide_banner", "-f", "dshow", "-list_devices", "true", "-i", "dummy"]),
            Self::V4l2 => None,
        }
    }

    /// ffmpeg `-i` value for a device id.
    pub fn input(self, device: &str) -> String {
        match self {
            // Video only; the microphone is recorded by dint-capture.
            Self::AvFoundation => format!("{device}:none"),
            Self::DShow => format!("video={device}"),
            Self::V4l2 => device.to_owned(),
        }
    }
}

/// A camera ffmpeg can open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraDevice {
    /// Value for [`CameraCapture::device`] (index, name or `/dev` path).
    pub id: String,
    pub name: String,
}

/// Strip ffmpeg's `[avfoundation @ 0x…] ` / `[dshow @ …] ` log prefix.
fn strip_log_prefix(line: &str) -> &str {
    let t = line.trim_start();
    if t.starts_with('[')
        && let Some(end) = t.find("] ")
    {
        return &t[end + 2..];
    }
    t
}

/// Parse `ffmpeg -f avfoundation -list_devices true -i ""` stderr. Only video
/// devices are returned; "Capture screen N" entries (screens) are skipped.
pub fn parse_avfoundation_devices(stderr: &str) -> Vec<CameraDevice> {
    let mut in_video = false;
    let mut out = Vec::new();
    for line in stderr.lines() {
        let l = strip_log_prefix(line).trim();
        if l.contains("AVFoundation video devices") {
            in_video = true;
            continue;
        }
        if l.contains("AVFoundation audio devices") {
            in_video = false;
            continue;
        }
        if !in_video {
            continue;
        }
        let Some(rest) = l.strip_prefix('[') else { continue };
        let Some((idx, name)) = rest.split_once(']') else { continue };
        let name = name.trim();
        if idx.parse::<u32>().is_err() || name.is_empty() || name.starts_with("Capture screen") {
            continue;
        }
        out.push(CameraDevice { id: idx.to_owned(), name: name.to_owned() });
    }
    out
}

/// Parse `ffmpeg -f dshow -list_devices true -i dummy` stderr. Supports the
/// ffmpeg ≥ 5 format (`"Name" (video)`) and the older sectioned format.
pub fn parse_dshow_devices(stderr: &str) -> Vec<CameraDevice> {
    let mut section_video: Option<bool> = None;
    let mut out: Vec<CameraDevice> = Vec::new();
    for line in stderr.lines() {
        let l = strip_log_prefix(line).trim();
        if l.starts_with("DirectShow video devices") {
            section_video = Some(true);
            continue;
        }
        if l.starts_with("DirectShow audio devices") {
            section_video = Some(false);
            continue;
        }
        if l.starts_with("Alternative name") || !l.starts_with('"') {
            continue;
        }
        let Some(end) = l[1..].find('"') else { continue };
        let name = &l[1..=end];
        let tail = l[end + 2..].trim();
        let is_video = match tail {
            "(video)" => true,
            "(audio)" | "(none)" => false,
            "" => section_video.unwrap_or(false),
            t => t.contains("video"),
        };
        if is_video && !name.is_empty() && !out.iter().any(|d| d.id == name) {
            out.push(CameraDevice { id: name.to_owned(), name: name.to_owned() });
        }
    }
    out
}

/// Video4Linux devices under `dev` (normally `/dev`), named from
/// `sys/class/video4linux/<node>/name` under `sys` when available.
pub fn list_v4l2_devices(dev: &Path, sys: &Path) -> Vec<CameraDevice> {
    let Ok(rd) = std::fs::read_dir(dev) else { return Vec::new() };
    let mut nodes: Vec<(u32, String)> = rd
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let n = name.strip_prefix("video")?.parse::<u32>().ok()?;
            Some((n, name))
        })
        .collect();
    nodes.sort();
    nodes
        .into_iter()
        .map(|(_, node)| {
            let label = std::fs::read_to_string(sys.join(&node).join("name"))
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| node.clone());
            CameraDevice { id: dev.join(&node).display().to_string(), name: label }
        })
        .collect()
}

/// List cameras with ffmpeg at `program`.
pub fn list_devices(program: &Path, backend: CameraBackend) -> VideoResult<Vec<CameraDevice>> {
    let Some(args) = backend.list_args() else {
        return Ok(list_v4l2_devices(Path::new("/dev"), Path::new("/sys/class/video4linux")));
    };
    let out = Command::new(program).args(args).stdin(Stdio::null()).output().map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            VideoError::FfmpegNotFound(program.display().to_string())
        } else {
            VideoError::Io(e)
        }
    })?;
    // ffmpeg exits non-zero here (no real input); the list is on stderr.
    let text = String::from_utf8_lossy(&out.stderr);
    if is_permission_error(&text) {
        return Err(VideoError::CameraPermissionDenied);
    }
    Ok(match backend {
        CameraBackend::AvFoundation => parse_avfoundation_devices(&text),
        CameraBackend::DShow => parse_dshow_devices(&text),
        CameraBackend::V4l2 => Vec::new(),
    })
}

/// True when ffmpeg's stderr says the OS refused camera access (macOS TCC,
/// Windows privacy settings, Linux device permissions).
pub fn is_permission_error(stderr: &str) -> bool {
    let s = stderr.to_ascii_lowercase();
    [
        "not authorized",
        "not authorised",
        "not permitted",
        "permission denied",
        "access denied",
        "access is denied",
    ]
    .iter()
    .any(|p| s.contains(p))
}

/// Parse `"1280x720"` (also `×` or `X`) into an even width/height.
pub fn parse_size(s: &str) -> Option<(u32, u32)> {
    let s = s.trim().replace(['×', 'X'], "x");
    let (w, h) = s.split_once('x')?;
    let (w, h) = (w.trim().parse::<u32>().ok()?, h.trim().parse::<u32>().ok()?);
    (w >= 16 && h >= 16 && w <= 7680 && h <= 4320).then_some((w & !1, h & !1))
}

/// One camera capture job: what ffmpeg is asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraCapture {
    pub backend: CameraBackend,
    pub device: String,
    pub fps: u32,
    pub width: u32,
    pub height: u32,
    /// ffmpeg encoder (`h264_videotoolbox`, `libx264`, …).
    pub encoder: String,
    pub bitrate_kbps: u32,
    /// File ffmpeg writes (normally `<final>.part`).
    pub output: PathBuf,
}

impl CameraCapture {
    /// Defaults: 30 fps, 2 Mbit/s, hardware H.264 on macOS.
    pub fn new(backend: CameraBackend, device: impl Into<String>, output: impl Into<PathBuf>) -> Self {
        Self {
            backend,
            device: device.into(),
            fps: 30,
            width: 1280,
            height: 720,
            encoder: if backend == CameraBackend::AvFoundation { "h264_videotoolbox" } else { "libx264" }
                .into(),
            bitrate_kbps: 2000,
            output: output.into(),
        }
    }

    pub fn fps(mut self, fps: u32) -> Self {
        self.fps = fps.clamp(1, 60);
        self
    }

    pub fn size(mut self, width: u32, height: u32) -> Self {
        (self.width, self.height) = (width, height);
        self
    }

    pub fn encoder(mut self, encoder: impl Into<String>) -> Self {
        self.encoder = encoder.into();
        self
    }

    pub fn bitrate_kbps(mut self, kbps: u32) -> Self {
        self.bitrate_kbps = kbps.max(100);
        self
    }

    /// Full ffmpeg argv (without the program). The process reads `q` on stdin
    /// to stop cleanly, so `-nostdin` is deliberately absent.
    pub fn args(&self) -> Vec<OsString> {
        let mut a: Vec<OsString> = Vec::new();
        let mut push = |s: &[&str]| a.extend(s.iter().map(OsString::from));
        push(&["-hide_banner", "-loglevel", "warning", "-y"]);
        push(&["-f", self.backend.format()]);
        push(&["-framerate", &self.fps.to_string()]);
        push(&["-video_size", &format!("{}x{}", self.width, self.height)]);
        if self.backend == CameraBackend::DShow {
            push(&["-rtbufsize", "256M"]);
        }
        push(&["-i", &self.backend.input(&self.device), "-an"]);
        push(&["-c:v", &self.encoder]);
        match self.encoder.as_str() {
            e if e.ends_with("videotoolbox") => push(&["-realtime", "1", "-allow_sw", "1"]),
            "libx264" => push(&["-preset", "veryfast", "-tune", "zerolatency"]),
            _ => {}
        }
        let gop = (self.fps * 2).to_string();
        push(&["-b:v", &format!("{}k", self.bitrate_kbps)]);
        push(&["-g", &gop, "-keyint_min", &gop, "-pix_fmt", "yuv420p"]);
        push(&["-movflags", "+frag_keyframe+empty_moov+default_base_moof", "-frag_duration", "2000000"]);
        push(&["-f", "mp4"]);
        a.push(self.output.as_os_str().to_owned());
        a
    }
}

type StderrTail = Arc<Mutex<VecDeque<String>>>;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A running ffmpeg camera capture.
pub struct CameraRecorder {
    child: Arc<Mutex<Child>>,
    stdin: Option<ChildStdin>,
    stderr: StderrTail,
    output: PathBuf,
}

/// Cheap, cloneable view on a running [`CameraRecorder`] for status polling.
#[derive(Clone)]
pub struct CameraMonitor {
    child: Arc<Mutex<Child>>,
    stderr: StderrTail,
    output: PathBuf,
}

impl CameraMonitor {
    /// Bytes ffmpeg has written so far.
    pub fn bytes(&self) -> u64 {
        std::fs::metadata(&self.output).map(|m| m.len()).unwrap_or(0)
    }

    /// `Some(message)` once ffmpeg has exited (crash, unplugged camera).
    pub fn exited(&self) -> Option<String> {
        let status = lock(&self.child).try_wait().ok().flatten()?;
        Some(failure_message(status.code(), &lock(&self.stderr)))
    }

    /// Kill ffmpeg if it still runs (e.g. the session aborted underneath it).
    pub fn kill(&self) {
        let mut c = lock(&self.child);
        if c.try_wait().ok().flatten().is_none() {
            let _ = c.kill();
            let _ = c.wait();
        }
        let _ = std::fs::remove_file(pid_file(&self.output));
    }
}

/// Sidecar next to the capture output holding the ffmpeg pid while it runs
/// (`<output>.pid`), so a relaunch after an app crash can stop an orphaned
/// ffmpeg before repairing the file.
pub fn pid_file(output: &Path) -> PathBuf {
    let mut s = output.as_os_str().to_owned();
    s.push(".pid");
    PathBuf::from(s)
}

/// After a crash: if `<output>.pid` names a live ffmpeg, kill it and wait
/// (up to 2 s) until it is gone. The pid file is removed either way.
/// Returns true when a process was killed.
pub fn kill_orphan(output: &Path) -> bool {
    kill_orphan_named(output, "ffmpeg")
}

/// [`kill_orphan`] for a process whose executable name contains `expected`
/// (guards against a reused pid).
pub fn kill_orphan_named(output: &Path, expected: &str) -> bool {
    let file = pid_file(output);
    let Ok(raw) = std::fs::read_to_string(&file) else { return false };
    let _ = std::fs::remove_file(&file);
    let Some(pid) = raw.trim().parse::<u32>().ok().filter(|p| *p > 1) else { return false };
    let Some(name) = process_name(pid) else { return false };
    let base = Path::new(&name).file_name().map_or(name.clone(), |n| n.to_string_lossy().into_owned());
    if !base.to_ascii_lowercase().contains(&expected.to_ascii_lowercase()) {
        return false;
    }
    tracing::warn!(pid, "killing orphaned camera ffmpeg from a previous run");
    kill_pid(pid);
    let deadline = Instant::now() + Duration::from_secs(2);
    while process_name(pid).is_some() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// Executable name of a live (non-zombie) process, if any.
#[cfg(unix)]
fn process_name(pid: u32) -> Option<String> {
    let out = Command::new("ps").args(["-o", "stat=,comm=", "-p", &pid.to_string()]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().next()?.trim();
    let (stat, comm) = line.split_once(char::is_whitespace)?;
    if stat.starts_with('Z') {
        return None;
    }
    Some(comm.trim().to_owned()).filter(|c| !c.is_empty())
}

#[cfg(windows)]
fn process_name(pid: u32) -> Option<String> {
    let out = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().find(|l| l.starts_with('"'))?;
    let mut cols = line.split("\",\"");
    let name = cols.next()?.trim_start_matches('"').to_owned();
    let listed: u32 = cols.next()?.trim_end_matches('"').parse().ok()?;
    (listed == pid).then_some(name)
}

#[cfg(not(any(unix, windows)))]
fn process_name(_pid: u32) -> Option<String> {
    None
}

fn kill_pid(pid: u32) {
    #[cfg(unix)]
    let _ = Command::new("kill").args(["-KILL", &pid.to_string()]).status();
    #[cfg(windows)]
    let _ = Command::new("taskkill").args(["/PID", &pid.to_string(), "/F"]).status();
    #[cfg(not(any(unix, windows)))]
    let _ = pid;
}

fn failure_message(code: Option<i32>, tail: &VecDeque<String>) -> String {
    let last = tail.iter().rev().find(|l| !l.trim().is_empty()).cloned().unwrap_or_default();
    format!("camera capture stopped (exit {}): {last}", code.map_or("signal".into(), |c| c.to_string()))
}

impl CameraRecorder {
    /// Spawn ffmpeg at `program` for `capture`.
    pub fn spawn(program: &Path, capture: &CameraCapture) -> VideoResult<Self> {
        if let Some(dir) = capture.output.parent() {
            std::fs::create_dir_all(dir)?;
        }
        tracing::debug!(program = %program.display(), args = ?capture.args(), "starting camera ffmpeg");
        let mut child = Command::new(program)
            .args(capture.args())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                if e.kind() == io::ErrorKind::NotFound {
                    VideoError::FfmpegNotFound(program.display().to_string())
                } else {
                    VideoError::Io(e)
                }
            })?;
        let stdin = child.stdin.take();
        let stderr: StderrTail = Arc::default();
        if let Some(err) = child.stderr.take() {
            let tail = stderr.clone();
            std::thread::Builder::new().name("dint-camera-stderr".into()).spawn(move || {
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    tracing::debug!(target: "ffmpeg.camera", "{line}");
                    let mut t = lock(&tail);
                    if t.len() == STDERR_TAIL {
                        t.pop_front();
                    }
                    t.push_back(line);
                }
            })?;
        }
        if let Err(e) = std::fs::write(pid_file(&capture.output), child.id().to_string()) {
            tracing::warn!("writing camera pid file: {e}");
        }
        Ok(Self { child: Arc::new(Mutex::new(child)), stdin, stderr, output: capture.output.clone() })
    }

    pub fn monitor(&self) -> CameraMonitor {
        CameraMonitor { child: self.child.clone(), stderr: self.stderr.clone(), output: self.output.clone() }
    }

    /// Wait until ffmpeg wrote its first bytes (camera opened). Fails with
    /// [`VideoError::CameraPermissionDenied`] or the ffmpeg error when the
    /// process exits first, and kills it on timeout.
    pub fn wait_started(&mut self, timeout: Duration) -> VideoResult<()> {
        let deadline = Instant::now() + timeout;
        loop {
            if std::fs::metadata(&self.output).is_ok_and(|m| m.len() > 0) {
                return Ok(());
            }
            let exited = lock(&self.child).try_wait()?;
            if let Some(status) = exited {
                // Let the stderr thread catch up with the last lines.
                std::thread::sleep(Duration::from_millis(100));
                let tail = lock(&self.stderr);
                let text: Vec<&str> = tail.iter().map(String::as_str).collect();
                if is_permission_error(&text.join("\n")) {
                    return Err(VideoError::CameraPermissionDenied);
                }
                return Err(VideoError::Source(failure_message(status.code(), &tail)));
            }
            if Instant::now() >= deadline {
                self.kill();
                return Err(VideoError::Source("the camera did not start in time".into()));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Ask ffmpeg to finish (`q` on stdin) and wait up to `timeout`, then kill.
    pub fn stop(mut self, timeout: Duration) -> VideoResult<()> {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.write_all(b"q\n");
            let _ = stdin.flush();
        }
        let deadline = Instant::now() + timeout;
        loop {
            if lock(&self.child).try_wait()?.is_some() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                tracing::warn!("camera ffmpeg did not exit in {timeout:?}; killing it");
                self.kill();
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn kill(&mut self) {
        let mut c = lock(&self.child);
        let _ = c.kill();
        let _ = c.wait();
    }
}

impl Drop for CameraRecorder {
    fn drop(&mut self) {
        let mut c = lock(&self.child);
        if c.try_wait().ok().flatten().is_none() {
            let _ = c.kill();
            let _ = c.wait();
        }
        // ffmpeg is gone (clean stop, kill or drop): no orphan to recover.
        let _ = std::fs::remove_file(pid_file(&self.output));
    }
}

/// `TrackWriter` for the camera track: ffmpeg writes `part` itself; this
/// writer reports progress, syncs the file and finalizes (stop + rename).
pub struct CameraTrackWriter {
    recorder: Option<CameraRecorder>,
    part: PathBuf,
    final_path: PathBuf,
    clock: Arc<dyn RecordingClock>,
    started_ns: u64,
}

impl CameraTrackWriter {
    /// Wrap a started recorder writing `part`, to become `final_path`.
    pub fn new(
        recorder: CameraRecorder,
        part: PathBuf,
        final_path: PathBuf,
        clock: Arc<dyn RecordingClock>,
    ) -> Self {
        let started_ns = clock.now_ns();
        Self { recorder: Some(recorder), part, final_path, clock, started_ns }
    }
}

impl TrackWriter for CameraTrackWriter {
    fn kind(&self) -> TrackKind {
        TrackKind::Camera
    }
    fn path(&self) -> &Path {
        &self.part
    }
    fn bytes_written(&self) -> u64 {
        std::fs::metadata(&self.part).map(|m| m.len()).unwrap_or(0)
    }
    fn media_ns(&self) -> u64 {
        self.clock.now_ns().saturating_sub(self.started_ns)
    }
    fn sync(&mut self) -> io::Result<()> {
        // Write access: Windows cannot flush a read-only handle.
        match std::fs::OpenOptions::new().write(true).open(&self.part) {
            Ok(f) => f.sync_all(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
    fn finalize(mut self: Box<Self>) -> io::Result<FinishedTrack> {
        let duration_ms = self.media_ns() / 1_000_000;
        if let Some(r) = self.recorder.take() {
            r.stop(Duration::from_secs(10))?;
        }
        std::fs::rename(&self.part, &self.final_path)?;
        let bytes = std::fs::metadata(&self.final_path)?.len();
        Ok(FinishedTrack { kind: TrackKind::Camera, path: self.final_path.clone(), bytes, duration_ms })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AVF: &str = "\
[AVFoundation indev @ 0xabac10140] AVFoundation video devices:
[AVFoundation indev @ 0xabac10140] [0] MacBook Pro Camera
[AVFoundation indev @ 0xabac10140] [1] OBS Virtual Camera
[AVFoundation indev @ 0xabac10140] [2] MacBook Pro Desk View Camera
[AVFoundation indev @ 0xabac10140] [3] Capture screen 0
[AVFoundation indev @ 0xabac10140] [4] Capture screen 1
[AVFoundation indev @ 0xabac10140] AVFoundation audio devices:
[AVFoundation indev @ 0xabac10140] [0] MacBook Pro Microphone
[AVFoundation indev @ 0xabac10140] [1] AirPods Pro
[in#0 @ 0xabac10000] Error opening input: Input/output error
Error opening input file .
";

    const DSHOW_NEW: &str = r#"
[dshow @ 000001f0a1b2c3d4] "Integrated Camera" (video)
[dshow @ 000001f0a1b2c3d4]   Alternative name "@device_pnp_\\?\usb#vid_04f2&pid_b6d9&mi_00#6&1"
[dshow @ 000001f0a1b2c3d4] "OBS Virtual Camera" (none)
[dshow @ 000001f0a1b2c3d4] "Logi C920 (HD)" (video)
[dshow @ 000001f0a1b2c3d4] "Microphone Array (Realtek(R) Audio)" (audio)
[dshow @ 000001f0a1b2c3d4]   Alternative name "@device_cm_{33D9A762-90C8-11D0-BD43-00A0C911CE86}\wave_{1}"
dummy: Immediate exit requested
"#;

    const DSHOW_OLD: &str = r#"
[dshow @ 0000000000a1b2c3] DirectShow video devices (some may be both video and audio devices)
[dshow @ 0000000000a1b2c3]  "USB2.0 HD UVC WebCam"
[dshow @ 0000000000a1b2c3]     Alternative name "@device_pnp_\\?\usb#vid_13d3"
[dshow @ 0000000000a1b2c3] DirectShow audio devices
[dshow @ 0000000000a1b2c3]  "Microphone (Realtek High Definition Audio)"
"#;

    #[test]
    fn parses_avfoundation_video_devices_only() {
        let d = parse_avfoundation_devices(AVF);
        assert_eq!(
            d,
            vec![
                CameraDevice { id: "0".into(), name: "MacBook Pro Camera".into() },
                CameraDevice { id: "1".into(), name: "OBS Virtual Camera".into() },
                CameraDevice { id: "2".into(), name: "MacBook Pro Desk View Camera".into() },
            ]
        );
        assert!(parse_avfoundation_devices("").is_empty());
    }

    #[test]
    fn parses_dshow_both_formats() {
        let d = parse_dshow_devices(DSHOW_NEW);
        let names: Vec<&str> = d.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["Integrated Camera", "Logi C920 (HD)"]);
        assert_eq!(d[0].id, "Integrated Camera");
        let d = parse_dshow_devices(DSHOW_OLD);
        assert_eq!(
            d,
            vec![CameraDevice { id: "USB2.0 HD UVC WebCam".into(), name: "USB2.0 HD UVC WebCam".into() }]
        );
    }

    #[test]
    fn lists_v4l2_nodes_with_names() {
        let tmp = tempfile::tempdir().unwrap();
        let (dev, sys) = (tmp.path().join("dev"), tmp.path().join("sys"));
        std::fs::create_dir_all(&dev).unwrap();
        for n in ["video2", "video0", "videoX", "null"] {
            std::fs::write(dev.join(n), b"").unwrap();
        }
        std::fs::create_dir_all(sys.join("video0")).unwrap();
        std::fs::write(sys.join("video0/name"), "HD Webcam\n").unwrap();
        let d = list_v4l2_devices(&dev, &sys);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].name, "HD Webcam");
        assert!(d[0].id.ends_with("video0"));
        assert_eq!(d[1].name, "video2");
    }

    fn s(a: &[OsString]) -> Vec<String> {
        a.iter().map(|x| x.to_string_lossy().into_owned()).collect()
    }

    fn pair(a: &[String], k: &str) -> String {
        a[a.iter().position(|x| x == k).unwrap_or_else(|| panic!("{k} missing in {a:?}")) + 1].clone()
    }

    #[test]
    fn avfoundation_command_line() {
        let c = CameraCapture::new(CameraBackend::AvFoundation, "0", "/v/x-camera.mp4.part")
            .fps(30)
            .size(1280, 720);
        let a = s(&c.args());
        assert_eq!(pair(&a, "-f"), "avfoundation");
        assert_eq!(pair(&a, "-framerate"), "30");
        assert_eq!(pair(&a, "-video_size"), "1280x720");
        assert_eq!(pair(&a, "-i"), "0:none");
        assert_eq!(pair(&a, "-c:v"), "h264_videotoolbox");
        assert_eq!(pair(&a, "-g"), "60");
        assert!(pair(&a, "-movflags").contains("frag_keyframe+empty_moov"));
        assert!(a.contains(&"-an".to_owned()));
        assert!(!a.contains(&"-nostdin".to_owned()), "q on stdin stops ffmpeg");
        assert_eq!(a.last().unwrap(), "/v/x-camera.mp4.part");
        assert_eq!(a[a.len() - 2], "mp4");
    }

    #[test]
    fn dshow_and_v4l2_command_lines() {
        let a = s(&CameraCapture::new(CameraBackend::DShow, "Logi C920 (HD)", "o.mp4").args());
        assert_eq!(pair(&a, "-i"), "video=Logi C920 (HD)");
        assert_eq!(pair(&a, "-c:v"), "libx264");
        assert_eq!(pair(&a, "-preset"), "veryfast");
        assert!(a.contains(&"-rtbufsize".to_owned()));
        let a = s(&CameraCapture::new(CameraBackend::V4l2, "/dev/video0", "o.mp4")
            .fps(15)
            .bitrate_kbps(1500)
            .args());
        assert_eq!(pair(&a, "-f"), "v4l2");
        assert_eq!(pair(&a, "-i"), "/dev/video0");
        assert_eq!(pair(&a, "-b:v"), "1500k");
        assert_eq!(pair(&a, "-g"), "30");
    }

    #[test]
    fn permission_and_size_parsing() {
        assert!(is_permission_error(
            "[AVFoundation indev @ 0x1] Failed to create AV capture input device: Not authorized to use camera"
        ));
        assert!(is_permission_error("Could not open /dev/video0: Permission denied"));
        assert!(!is_permission_error("Input/output error"));
        assert_eq!(parse_size("1280x720"), Some((1280, 720)));
        assert_eq!(parse_size(" 1921 × 1081 "), Some((1920, 1080)));
        assert_eq!(parse_size("abc"), None);
        assert_eq!(parse_size("8x8"), None);
    }

    #[test]
    fn list_args_per_backend() {
        assert!(CameraBackend::AvFoundation.list_args().unwrap().contains(&"-list_devices"));
        assert_eq!(CameraBackend::DShow.list_args().unwrap().last(), Some(&"dummy"));
        assert!(CameraBackend::V4l2.list_args().is_none());
    }

    #[test]
    fn pid_sidecar_name() {
        assert_eq!(pid_file(Path::new("/v/a-camera.mp4.part")), PathBuf::from("/v/a-camera.mp4.part.pid"));
    }

    #[cfg(unix)]
    #[test]
    fn orphan_is_killed_only_when_the_name_matches() {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("cam.mp4.part");
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        // Wrong name: left alone, pid file removed.
        std::fs::write(pid_file(&out), child.id().to_string()).unwrap();
        assert!(!kill_orphan_named(&out, "ffmpeg"));
        assert!(!pid_file(&out).exists());
        assert!(child.try_wait().unwrap().is_none(), "unrelated process survives");
        // Matching name: killed.
        std::fs::write(pid_file(&out), child.id().to_string()).unwrap();
        assert!(kill_orphan_named(&out, "sleep"));
        assert!(child.wait().is_ok());
        assert!(!pid_file(&out).exists());
        // No pid file / garbage / dead pid: nothing to do.
        assert!(!kill_orphan(&out));
        std::fs::write(pid_file(&out), "nope").unwrap();
        assert!(!kill_orphan(&out));
    }

    /// Records two seconds from the first camera (needs ffmpeg, a camera and permission).
    #[test]
    #[ignore = "needs a camera, ffmpeg and camera permission"]
    fn records_from_real_camera() {
        let ffmpeg = crate::find_on_path("ffmpeg").expect("ffmpeg on PATH");
        let backend = CameraBackend::current();
        let dev = list_devices(&ffmpeg, backend).unwrap().into_iter().next().expect("a camera");
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("cam.mp4.part");
        let mut r = CameraRecorder::spawn(&ffmpeg, &CameraCapture::new(backend, dev.id, &out)).unwrap();
        r.wait_started(Duration::from_secs(10)).unwrap();
        std::thread::sleep(Duration::from_secs(2));
        r.stop(Duration::from_secs(10)).unwrap();
        assert!(crate::repair_fmp4(&out).unwrap().fragments >= 1);
    }
}
