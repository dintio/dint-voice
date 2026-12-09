//! Encoders: the [`Encoder`] trait and the ffmpeg sidecar implementation.
//!
//! [`FfmpegEncoder`] starts one ffmpeg process per video track, writes raw
//! BGRA frames to its stdin and reads a fragmented MP4 from its stdout
//! (`-movflags +frag_keyframe+empty_moov+default_base_moof`). Rust writes the
//! file, so it sees every fragment boundary, syncs per fragment and controls
//! disk errors; after a crash the file is cut back to its last complete
//! fragment ([`crate::repair_fmp4`]).

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dint_capture::{MediaFile, is_disk_full};
use serde::{Deserialize, Serialize};

use crate::error::{VideoError, VideoResult};
use crate::fmp4::BoxScanner;
use crate::frame::{Fps, PixelFormat, VideoFrame};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Codec {
    #[default]
    H264,
    Hevc,
}

impl Codec {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
        }
    }

    /// ffmpeg encoders in order of preference: hardware first, then software.
    pub fn candidates(self) -> &'static [&'static str] {
        match self {
            Self::H264 => &["h264_videotoolbox", "libx264"],
            Self::Hevc => &["hevc_videotoolbox", "libx265"],
        }
    }
}

pub fn is_hardware_encoder(name: &str) -> bool {
    ["videotoolbox", "nvenc", "qsv", "amf", "vaapi", "_mf"].iter().any(|h| name.contains(h))
}

/// What one encode needs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EncodeJob {
    pub width: u32,
    pub height: u32,
    pub fps: Fps,
    pub pixel_format: PixelFormat,
    pub codec: Codec,
    /// Exact ffmpeg encoder; `None` = best available for `codec`.
    pub encoder: Option<String>,
    /// Target bitrate; `None` = quality mode (CRF / VT quality).
    pub bitrate_kbps: Option<u32>,
    /// Keyframe (= fragment) interval.
    pub keyframe_interval: Duration,
    /// Frames buffered between the caller and ffmpeg's stdin; a full queue
    /// drops frames instead of blocking the capture thread.
    pub queue_frames: usize,
    /// `sync_data` at most this often (on fragment boundaries).
    pub sync_every: Duration,
}

impl EncodeJob {
    pub fn new(width: u32, height: u32, fps: Fps) -> Self {
        Self {
            width,
            height,
            fps,
            pixel_format: PixelFormat::Bgra,
            codec: Codec::H264,
            encoder: None,
            bitrate_kbps: None,
            keyframe_interval: Duration::from_secs(2),
            queue_frames: 8,
            sync_every: Duration::from_secs(2),
        }
    }

    pub fn codec(mut self, codec: Codec) -> Self {
        self.codec = codec;
        self
    }

    pub fn encoder(mut self, name: impl Into<String>) -> Self {
        self.encoder = Some(name.into());
        self
    }

    pub fn bitrate_kbps(mut self, kbps: u32) -> Self {
        self.bitrate_kbps = Some(kbps);
        self
    }

    pub fn frame_bytes(&self) -> usize {
        self.width as usize * self.height as usize * self.pixel_format.bytes_per_pixel()
    }

    /// Keyframe interval in frames (≥ 1).
    pub fn gop_frames(&self) -> u64 {
        let ns = u64::try_from(self.keyframe_interval.as_nanos()).unwrap_or(u64::MAX);
        self.fps.index_at(ns).max(1)
    }

    pub fn validate(&self) -> VideoResult<()> {
        if self.width == 0
            || self.height == 0
            || !self.width.is_multiple_of(2)
            || !self.height.is_multiple_of(2)
        {
            return Err(VideoError::Config(format!(
                "size {}x{} must be even and non-zero",
                self.width, self.height
            )));
        }
        if self.queue_frames == 0 {
            return Err(VideoError::Config("queue_frames must be > 0".into()));
        }
        Ok(())
    }
}

/// What an encoder can do on this machine.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EncoderCaps {
    /// Encoders found (only those we know how to drive).
    pub encoders: Vec<String>,
    pub fragmented_mp4: bool,
    pub version: Option<String>,
}

impl EncoderCaps {
    /// Best encoder for `codec`, preferring hardware.
    pub fn choose(&self, codec: Codec) -> Option<&str> {
        codec.candidates().iter().find(|c| self.encoders.iter().any(|e| e == *c)).copied()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backpressure {
    Queued,
    /// Queue full: frame dropped (the pacer repeats the next one).
    Dropped,
}

/// Summary of a finished encode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncodedTrack {
    pub encoder: String,
    pub frames: u64,
    pub dropped_frames: u64,
    pub bytes: u64,
    pub fragments: u64,
    pub duration_ns: u64,
}

/// One running encode.
pub trait EncodeSession: Send {
    /// Queue a frame; never blocks.
    fn push(&mut self, frame: &VideoFrame) -> VideoResult<Backpressure>;
    /// Frames accepted so far.
    fn frames(&self) -> u64;
    /// Bytes of complete fragments on disk.
    fn bytes_written(&self) -> u64;
    /// Force everything written so far to disk.
    fn sync(&mut self) -> io::Result<()>;
    /// Flush, wait for the encoder and close the output.
    fn finish(self: Box<Self>) -> VideoResult<EncodedTrack>;
}

/// A video encoder backend.
pub trait Encoder: Send + Sync {
    /// Capability id, e.g. `io.dint.ffmpeg-encoder`.
    fn name(&self) -> &str;
    fn probe(&self) -> VideoResult<EncoderCaps>;
    /// Start encoding `job` into `output` (the host decides the path).
    fn start(&self, job: &EncodeJob, output: Box<dyn MediaFile>) -> VideoResult<Box<dyn EncodeSession>>;
}

/// Encoder names from `ffmpeg -hide_banner -encoders` output.
pub fn parse_encoders(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|l| {
            let mut parts = l.split_whitespace();
            let flags = parts.next()?;
            let name = parts.next()?;
            (flags.len() == 6 && flags.starts_with('V') && name != "=").then(|| name.to_string())
        })
        .collect()
}

/// Full ffmpeg argv (without the program) for `job` with `encoder`.
pub fn ffmpeg_args(job: &EncodeJob, encoder: &str) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    let mut push = |s: &[&str]| a.extend(s.iter().map(|s| s.to_string()));
    push(&["-hide_banner", "-loglevel", "error", "-y"]);
    // Input: raw frames on stdin at a constant rate (the pacer guarantees CFR).
    push(&["-f", "rawvideo", "-pix_fmt", job.pixel_format.ffmpeg_name()]);
    push(&["-video_size", &format!("{}x{}", job.width, job.height)]);
    push(&["-framerate", &job.fps.ffmpeg(), "-i", "pipe:0", "-an"]);
    push(&["-c:v", encoder]);
    let gop = job.gop_frames().to_string();
    match encoder {
        "h264_videotoolbox" | "hevc_videotoolbox" => {
            push(&["-realtime", "1", "-allow_sw", "1", "-prio_speed", "1"]);
            if encoder.starts_with("h264") {
                push(&["-profile:v", "high"]);
            }
            match job.bitrate_kbps {
                Some(k) => push(&["-b:v", &format!("{k}k")]),
                None => push(&["-q:v", "60"]),
            }
        }
        "libx264" => {
            push(&["-preset", "veryfast", "-tune", "zerolatency", "-profile:v", "high"]);
            match job.bitrate_kbps {
                Some(k) => push(&[
                    "-b:v",
                    &format!("{k}k"),
                    "-maxrate",
                    &format!("{}k", k * 3 / 2),
                    "-bufsize",
                    &format!("{}k", k * 2),
                ]),
                None => push(&["-crf", "23"]),
            }
            push(&["-x264-params", &format!("keyint={gop}:min-keyint={gop}:scenecut=0")]);
        }
        "libx265" => {
            push(&["-preset", "fast"]);
            match job.bitrate_kbps {
                Some(k) => push(&["-b:v", &format!("{k}k")]),
                None => push(&["-crf", "28"]),
            }
            push(&["-x265-params", &format!("log-level=error:keyint={gop}:min-keyint={gop}:scenecut=0")]);
        }
        _ => {
            if let Some(k) = job.bitrate_kbps {
                push(&["-b:v", &format!("{k}k")]);
            }
        }
    }
    if job.codec == Codec::Hevc {
        // Plays in QuickTime/Safari.
        push(&["-tag:v", "hvc1"]);
    }
    // Fixed GOP = fragment length: every fragment starts with a keyframe.
    push(&["-g", &gop, "-keyint_min", &gop, "-force_key_frames", &format!("expr:gte(n,n_forced*{gop})")]);
    push(&["-pix_fmt", "yuv420p", "-fps_mode", "passthrough"]);
    push(&["-movflags", "+frag_keyframe+empty_moov+default_base_moof"]);
    push(&["-f", "mp4", "pipe:1"]);
    a
}

/// Find `program` on `PATH`.
pub fn find_on_path(program: &str) -> Option<PathBuf> {
    let p = Path::new(program);
    if p.components().count() > 1 {
        return p.is_file().then(|| p.to_path_buf());
    }
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(program)).find(|c| c.is_file())
}

/// ffmpeg sidecar encoder.
#[derive(Debug, Clone)]
pub struct FfmpegEncoder {
    program: PathBuf,
    finish_timeout: Duration,
}

impl FfmpegEncoder {
    pub const NAME: &'static str = "io.dint.ffmpeg-encoder";

    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self { program: program.into(), finish_timeout: Duration::from_secs(30) }
    }

    /// `ffmpeg` from `PATH`.
    pub fn from_path() -> VideoResult<Self> {
        find_on_path("ffmpeg").map(Self::new).ok_or_else(|| VideoError::FfmpegNotFound("not on PATH".into()))
    }

    /// Kill ffmpeg if it does not exit this long after stdin closes.
    pub fn with_finish_timeout(mut self, d: Duration) -> Self {
        self.finish_timeout = d;
        self
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    fn command(&self) -> Command {
        Command::new(&self.program)
    }

    fn spawn_error(&self, e: io::Error) -> VideoError {
        if e.kind() == io::ErrorKind::NotFound {
            VideoError::FfmpegNotFound(self.program.display().to_string())
        } else {
            VideoError::Io(e)
        }
    }
}

impl Encoder for FfmpegEncoder {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn probe(&self) -> VideoResult<EncoderCaps> {
        let out = self
            .command()
            .args(["-hide_banner", "-encoders"])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| self.spawn_error(e))?;
        let text = String::from_utf8_lossy(&out.stdout);
        let known: Vec<&str> =
            [Codec::H264, Codec::Hevc].iter().flat_map(|c| c.candidates().iter().copied()).collect();
        let encoders = parse_encoders(&text).into_iter().filter(|e| known.contains(&e.as_str())).collect();
        let version = self
            .command()
            .arg("-version")
            .stdin(Stdio::null())
            .output()
            .ok()
            .and_then(|o| String::from_utf8_lossy(&o.stdout).lines().next().map(str::to_string));
        Ok(EncoderCaps { encoders, fragmented_mp4: true, version })
    }

    fn start(&self, job: &EncodeJob, output: Box<dyn MediaFile>) -> VideoResult<Box<dyn EncodeSession>> {
        job.validate()?;
        let encoder = match &job.encoder {
            Some(e) => e.clone(),
            None => {
                let caps = self.probe()?;
                caps.choose(job.codec).map(str::to_string).ok_or_else(|| VideoError::NoEncoder {
                    codec: job.codec.as_str(),
                    available: caps.encoders.join(", "),
                })?
            }
        };
        let args = ffmpeg_args(job, &encoder);
        tracing::debug!(program = %self.program.display(), ?args, "starting ffmpeg");
        let mut child = self
            .command()
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| self.spawn_error(e))?;
        let stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");

        let shared = Arc::new(Mutex::new(Shared::default()));
        let stderr_buf = Arc::new(Mutex::new(String::new()));
        let err_thread = {
            let buf = stderr_buf.clone();
            std::thread::Builder::new()
                .name("ffmpeg-stderr".into())
                .spawn(move || read_stderr(stderr, &buf))?
        };
        let reader = {
            let shared = shared.clone();
            let sync_every = job.sync_every;
            std::thread::Builder::new()
                .name("ffmpeg-stdout".into())
                .spawn(move || read_output(stdout, output, &shared, sync_every))?
        };
        let (tx, rx) = sync_channel::<VideoFrame>(job.queue_frames);
        let writer = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("ffmpeg-stdin".into())
                .spawn(move || write_frames(stdin, rx, &shared))?
        };
        Ok(Box::new(FfmpegSession {
            job: job.clone(),
            encoder,
            child: Some(child),
            tx: Some(tx),
            writer: Some(writer),
            reader: Some(reader),
            err_thread: Some(err_thread),
            shared,
            stderr: stderr_buf,
            frames: 0,
            dropped: 0,
            finish_timeout: self.finish_timeout,
        }))
    }
}

#[derive(Default)]
struct Shared {
    /// stdin closed by ffmpeg (process died or rejected input).
    input_error: Option<String>,
    /// Output file write failed (disk full).
    output_error: Option<io::Error>,
    safe_bytes: u64,
    fragments: u64,
    /// Set by [`EncodeSession::sync`]; the reader syncs on the next chunk.
    sync_requested: bool,
}

const STDERR_CAP: usize = 16 * 1024;

fn read_stderr(mut r: impl Read, buf: &Mutex<String>) {
    let mut chunk = [0u8; 4096];
    while let Ok(n) = r.read(&mut chunk) {
        if n == 0 {
            break;
        }
        let mut b = buf.lock().unwrap();
        if b.len() < STDERR_CAP {
            b.push_str(&String::from_utf8_lossy(&chunk[..n]));
        }
    }
}

fn write_frames(mut stdin: ChildStdin, rx: Receiver<VideoFrame>, shared: &Mutex<Shared>) {
    for frame in rx {
        if let Err(e) = stdin.write_all(&frame.packed()) {
            // push() uses try_send and sees the error (or a closed channel).
            shared.lock().unwrap().input_error = Some(e.to_string());
            return;
        }
    }
    let _ = stdin.flush();
    // Dropping stdin sends EOF: ffmpeg writes the last fragment and exits.
}

/// Copy ffmpeg's stdout to the file, tracking fragment boundaries.
fn read_output(
    mut r: impl Read,
    mut out: Box<dyn MediaFile>,
    shared: &Mutex<Shared>,
    sync_every: Duration,
) -> Box<dyn MediaFile> {
    let mut scanner = BoxScanner::new();
    let mut chunk = vec![0u8; 256 * 1024];
    let mut written = 0u64;
    let mut failed = false;
    let mut last_sync = Instant::now();
    loop {
        let n = match r.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        if failed {
            continue; // drain so ffmpeg does not block on a full pipe
        }
        let frags_before = scanner.fragments();
        scanner.push(&chunk[..n]);
        if let Err(e) = out.write_all(&chunk[..n]) {
            failed = true;
            // Keep only complete fragments: the file stays playable.
            let _ = out.set_len(scanner.safe_end().min(written));
            let _ = out.sync_data();
            shared.lock().unwrap().output_error = Some(e);
            continue;
        }
        written += n as u64;
        let mut sh = shared.lock().unwrap();
        if scanner.fragments() > frags_before {
            sh.safe_bytes = scanner.safe_end();
            sh.fragments = scanner.fragments();
            let due = last_sync.elapsed() >= sync_every || sh.sync_requested;
            drop(sh);
            if due {
                let _ = out.flush();
                if let Err(e) = out.sync_data() {
                    tracing::warn!("sync of video fragment failed: {e}");
                }
                last_sync = Instant::now();
                shared.lock().unwrap().sync_requested = false;
            }
        } else if sh.sync_requested {
            sh.sync_requested = false;
            drop(sh);
            let _ = out.flush();
            let _ = out.sync_data();
        }
    }
    if !failed {
        let mut sh = shared.lock().unwrap();
        sh.safe_bytes = scanner.safe_end();
        sh.fragments = scanner.fragments();
        if written > scanner.safe_end() {
            // Trailing partial box (ffmpeg crashed mid-fragment).
            let _ = out.set_len(scanner.safe_end());
        }
    }
    let _ = out.flush();
    let _ = out.sync_data();
    out
}

type OutputFile = Box<dyn MediaFile>;

struct FfmpegSession {
    job: EncodeJob,
    encoder: String,
    child: Option<Child>,
    tx: Option<SyncSender<VideoFrame>>,
    writer: Option<JoinHandle<()>>,
    reader: Option<JoinHandle<Box<dyn MediaFile>>>,
    err_thread: Option<JoinHandle<()>>,
    shared: Arc<Mutex<Shared>>,
    stderr: Arc<Mutex<String>>,
    frames: u64,
    dropped: u64,
    finish_timeout: Duration,
}

impl FfmpegSession {
    fn died(&self, exit: Option<i32>) -> VideoError {
        VideoError::EncoderDied { exit, stderr: self.stderr.lock().unwrap().trim().to_string() }
    }

    fn wait_child(&mut self) -> io::Result<Option<i32>> {
        let Some(child) = self.child.as_mut() else { return Ok(None) };
        let deadline = Instant::now() + self.finish_timeout;
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(status.code());
            }
            if Instant::now() >= deadline {
                tracing::warn!("ffmpeg did not exit in {:?}; killing it", self.finish_timeout);
                let _ = child.kill();
                return Ok(child.wait()?.code());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn shutdown(&mut self) -> io::Result<(Option<i32>, Option<OutputFile>)> {
        drop(self.tx.take());
        if let Some(w) = self.writer.take() {
            let _ = w.join();
        }
        let code = self.wait_child()?;
        let out = self.reader.take().and_then(|r| r.join().ok());
        if let Some(t) = self.err_thread.take() {
            let _ = t.join();
        }
        Ok((code, out))
    }
}

impl EncodeSession for FfmpegSession {
    fn push(&mut self, frame: &VideoFrame) -> VideoResult<Backpressure> {
        if frame.width != self.job.width || frame.height != self.job.height {
            return Err(VideoError::FrameSize {
                got_w: frame.width,
                got_h: frame.height,
                want_w: self.job.width,
                want_h: self.job.height,
            });
        }
        {
            let mut sh = self.shared.lock().unwrap();
            if let Some(e) = sh.output_error.take() {
                return Err(VideoError::Io(e));
            }
            if sh.input_error.is_some() {
                drop(sh);
                let code =
                    self.child.as_mut().and_then(|c| c.try_wait().ok().flatten()).and_then(|s| s.code());
                return Err(self.died(code));
            }
        }
        let Some(tx) = self.tx.as_ref() else { return Err(self.died(None)) };
        match tx.try_send(frame.clone()) {
            Ok(()) => {
                self.frames += 1;
                Ok(Backpressure::Queued)
            }
            Err(TrySendError::Full(_)) => {
                self.dropped += 1;
                Ok(Backpressure::Dropped)
            }
            Err(TrySendError::Disconnected(_)) => Err(self.died(None)),
        }
    }

    fn frames(&self) -> u64 {
        self.frames
    }

    fn bytes_written(&self) -> u64 {
        self.shared.lock().unwrap().safe_bytes
    }

    fn sync(&mut self) -> io::Result<()> {
        // The output file is owned by the reader thread; it syncs on its next chunk.
        self.shared.lock().unwrap().sync_requested = true;
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> VideoResult<EncodedTrack> {
        let (code, out) = self.shutdown()?;
        drop(out);
        let mut sh = self.shared.lock().unwrap();
        if let Some(e) = sh.output_error.take() {
            return Err(VideoError::Io(e));
        }
        let (bytes, fragments) = (sh.safe_bytes, sh.fragments);
        let input_error = sh.input_error.take();
        drop(sh);
        if code != Some(0) || input_error.is_some() {
            return Err(self.died(code));
        }
        Ok(EncodedTrack {
            encoder: self.encoder.clone(),
            frames: self.frames,
            dropped_frames: self.dropped,
            bytes,
            fragments,
            duration_ns: self.job.fps.pts_ns(self.frames),
        })
    }
}

impl Drop for FfmpegSession {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            drop(self.tx.take());
            if c.try_wait().ok().flatten().is_none() {
                // Give ffmpeg a moment to write the last fragment, then kill.
                let deadline = Instant::now() + Duration::from_secs(2);
                while c.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(10));
                }
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
}

/// `true` when `e` came from a full disk.
pub fn is_disk_full_error(e: &VideoError) -> bool {
    matches!(e, VideoError::Io(io) if is_disk_full(io))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_encoder_list() {
        let out = "Encoders:\n V..... = Video\n A..... = Audio\n ------\n V....D libx264              libx264 H.264\n V....D h264_videotoolbox    VideoToolbox H.264 Encoder (codec h264)\n A....D aac                  AAC\n V..... hevc_videotoolbox    VideoToolbox H.265\n";
        assert_eq!(parse_encoders(out), ["libx264", "h264_videotoolbox", "hevc_videotoolbox"]);
        let caps = EncoderCaps { encoders: parse_encoders(out), ..Default::default() };
        assert_eq!(caps.choose(Codec::H264), Some("h264_videotoolbox"));
        assert_eq!(caps.choose(Codec::Hevc), Some("hevc_videotoolbox"));
        let sw = EncoderCaps { encoders: vec!["libx264".into()], ..Default::default() };
        assert_eq!(sw.choose(Codec::H264), Some("libx264"));
        assert_eq!(sw.choose(Codec::Hevc), None);
        assert!(is_hardware_encoder("h264_videotoolbox") && !is_hardware_encoder("libx264"));
    }

    fn has_pair(a: &[String], k: &str, v: &str) -> bool {
        a.windows(2).any(|w| w[0] == k && w[1] == v)
    }

    #[test]
    fn argv_for_videotoolbox() {
        let job = EncodeJob::new(1920, 1080, Fps::new(30)).bitrate_kbps(6000);
        let a = ffmpeg_args(&job, "h264_videotoolbox");
        assert!(has_pair(&a, "-f", "rawvideo"));
        assert!(has_pair(&a, "-pix_fmt", "bgra"));
        assert!(has_pair(&a, "-video_size", "1920x1080"));
        assert!(has_pair(&a, "-framerate", "30"));
        assert!(has_pair(&a, "-i", "pipe:0"));
        assert!(has_pair(&a, "-c:v", "h264_videotoolbox"));
        assert!(has_pair(&a, "-realtime", "1"));
        assert!(has_pair(&a, "-b:v", "6000k"));
        assert!(has_pair(&a, "-g", "60"));
        assert!(has_pair(&a, "-movflags", "+frag_keyframe+empty_moov+default_base_moof"));
        assert!(has_pair(&a, "-pix_fmt", "yuv420p"));
        assert_eq!(a[a.len() - 3..], ["-f", "mp4", "pipe:1"]);
        assert!(!a.contains(&"-tag:v".to_string()));
        // Input options come before -i, output options after.
        let i = a.iter().position(|x| x == "-i").unwrap();
        let c = a.iter().position(|x| x == "-c:v").unwrap();
        assert!(i < c);
    }

    #[test]
    fn argv_for_libx264_fallback() {
        let job = EncodeJob::new(1280, 720, Fps::ratio(30_000, 1001).unwrap());
        let a = ffmpeg_args(&job, "libx264");
        assert!(has_pair(&a, "-c:v", "libx264"));
        assert!(has_pair(&a, "-preset", "veryfast"));
        assert!(has_pair(&a, "-crf", "23"));
        assert!(has_pair(&a, "-framerate", "30000/1001"));
        assert!(has_pair(&a, "-x264-params", "keyint=59:min-keyint=59:scenecut=0"));
        assert!(!a.contains(&"-realtime".to_string()));
        let a = ffmpeg_args(&job.clone().bitrate_kbps(4000), "libx264");
        assert!(has_pair(&a, "-maxrate", "6000k"));
    }

    #[test]
    fn argv_for_hevc() {
        let job = EncodeJob::new(3024, 1964, Fps::new(60)).codec(Codec::Hevc);
        let a = ffmpeg_args(&job, "hevc_videotoolbox");
        assert!(has_pair(&a, "-c:v", "hevc_videotoolbox"));
        assert!(has_pair(&a, "-tag:v", "hvc1"));
        assert!(has_pair(&a, "-q:v", "60"));
        assert!(has_pair(&a, "-g", "120"));
        assert!(!a.contains(&"-profile:v".to_string()));
        let a = ffmpeg_args(&job, "libx265");
        assert!(has_pair(&a, "-x265-params", "log-level=error:keyint=120:min-keyint=120:scenecut=0"));
        assert!(has_pair(&a, "-tag:v", "hvc1"));
    }

    #[test]
    fn job_validation() {
        assert!(EncodeJob::new(1920, 1080, Fps::new(30)).validate().is_ok());
        assert!(EncodeJob::new(1921, 1080, Fps::new(30)).validate().is_err());
        assert!(EncodeJob::new(0, 1080, Fps::new(30)).validate().is_err());
        let mut j = EncodeJob::new(2, 2, Fps::new(1));
        assert_eq!(j.gop_frames(), 2);
        j.keyframe_interval = Duration::ZERO;
        assert_eq!(j.gop_frames(), 1);
        j.queue_frames = 0;
        assert!(j.validate().is_err());
        assert_eq!(EncodeJob::new(4, 2, Fps::new(1)).frame_bytes(), 32);
    }

    #[test]
    fn missing_ffmpeg_is_reported() {
        let enc = FfmpegEncoder::new("/nonexistent/ffmpeg-dint");
        assert!(matches!(enc.probe(), Err(VideoError::FfmpegNotFound(_))));
        assert_eq!(enc.probe().unwrap_err().code(), "E_FFMPEG_MISSING");
        assert!(find_on_path("definitely-not-a-program-dint").is_none());
    }
}
