//! Encoder tests: a fake ffmpeg shell script (always), and a real 30-frame
//! encode when `ffmpeg` is on PATH (skipped otherwise).

// The fake ffmpeg is a shell script, so most tests (and their helpers) are
// unix-only; keep the shared imports quiet on Windows.
#![cfg_attr(not(unix), allow(unused_imports, dead_code))]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use dint_capture::testing::faulty_files;
use dint_capture::{RecordingSession, SessionConfig, TrackSpec, TrackWriter, real_files};
use dint_core::{FakeClock, RecordingClock, RecordingState, StopReason, Track, TrackKind};
use dint_video::*;

fn box_bytes(kind: &[u8; 4], payload: usize) -> Vec<u8> {
    let mut v = ((payload + 8) as u32).to_be_bytes().to_vec();
    v.extend_from_slice(kind);
    v.extend(std::iter::repeat_n(0u8, payload));
    v
}

/// Fake ffmpeg: logs argv, answers `-encoders`, and for an encode reads
/// stdin until EOF and writes ftyp+moov then one moof+mdat per `frame_bytes`
/// of input. Behaviour switches via env-free script variants.
fn fake_ffmpeg(dir: &Path, mode: &str) -> PathBuf {
    let init: Vec<u8> = [box_bytes(b"ftyp", 16), box_bytes(b"moov", 32)].concat();
    let frag: Vec<u8> = [box_bytes(b"moof", 16), box_bytes(b"mdat", 64)].concat();
    std::fs::write(dir.join("init.bin"), init).unwrap();
    std::fs::write(dir.join("frag.bin"), frag).unwrap();
    let body = match mode {
        // Exit after the first frame with an error message.
        "crash" => {
            r#"head -c "$FRAME" >/dev/null; cat "$D/init.bin"; echo "boom: encoder exploded" >&2; exit 3"#
        }
        // Write a partial box before dying mid-fragment.
        "partial" => {
            r#"cat "$D/init.bin"; head -c "$FRAME" >/dev/null; cat "$D/frag.bin"; head -c 20 "$D/frag.bin"; exit 1"#
        }
        _ => {
            r#"cat "$D/init.bin"
IN="$D/in-$$.bin"
cat > "$IN"
n=$(( $(wc -c < "$IN") / FRAME ))
i=0
while [ "$i" -lt "$n" ]; do i=$((i+1)); cat "$D/frag.bin"; done
echo "$n" > "$D/frames.txt"
exit 0"#
        }
    };
    let script = format!(
        r#"#!/bin/sh
D="{dir}"
echo "$@" >> "$D/argv.txt"
case " $* " in
  *" -encoders "*) printf ' V....D libx264              x264\n V....D h264_videotoolbox    VT\n A....D aac   AAC\n'; exit 0;;
  *" -version "*) echo "ffmpeg version fake-1.0"; exit 0;;
esac
SIZE=$(echo "$@" | sed -n 's/.*-video_size \([0-9]*\)x\([0-9]*\).*/\1 \2/p')
set -- $SIZE
FRAME=$(( $1 * $2 * 4 ))
{body}
"#,
        dir = dir.display()
    );
    let path = dir.join(format!("ffmpeg-{mode}"));
    std::fs::write(&path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        wait_until_executable(&path);
    }
    path
}

/// Linux: a child forked by a parallel test may still hold the script's write
/// handle until it execs, and exec-ing it meanwhile fails with ETXTBSY. Wait
/// until a trial run (`-version` exits at once) no longer hits that.
#[cfg(unix)]
fn wait_until_executable(path: &Path) {
    for _ in 0..200 {
        match std::process::Command::new(path).arg("-version").output() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => break,
        }
    }
    // The trial run appended to argv.txt; tests assert on its contents.
    let _ = std::fs::remove_file(path.parent().unwrap().join("argv.txt"));
}

fn frames(n: u64, w: u32, h: u32) -> Vec<VideoFrame> {
    (0..n).map(|i| test_pattern(i, w, h, i * 33_333_333, false)).collect()
}

fn file(path: &Path) -> Box<dyn dint_capture::MediaFile> {
    (real_files())(path).unwrap()
}

#[cfg(unix)]
#[test]
fn fake_ffmpeg_probe_and_argv() {
    let dir = tempfile::tempdir().unwrap();
    let ff = fake_ffmpeg(dir.path(), "ok");
    let enc = FfmpegEncoder::new(&ff);
    let caps = enc.probe().unwrap();
    assert_eq!(caps.encoders, ["libx264", "h264_videotoolbox"]);
    assert_eq!(caps.version.as_deref(), Some("ffmpeg version fake-1.0"));
    // No explicit encoder: probe picks VideoToolbox.
    let out = dir.path().join("a.mp4");
    let job = EncodeJob::new(32, 16, Fps::new(30));
    let mut s = enc.start(&job, file(&out)).unwrap();
    for f in frames(5, 32, 16) {
        // A tiny queue could drop on a slow machine; retry until queued.
        while s.push(&f).unwrap() == Backpressure::Dropped {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    let r = s.finish().unwrap();
    assert_eq!(r.encoder, "h264_videotoolbox");
    assert_eq!((r.frames, r.fragments, r.dropped_frames), (5, 5, 0));
    assert_eq!(r.duration_ns, Fps::new(30).pts_ns(5));
    assert_eq!(std::fs::read_to_string(dir.path().join("frames.txt")).unwrap().trim(), "5");
    let len = std::fs::metadata(&out).unwrap().len();
    assert_eq!(len, 24 + 40 + 5 * (24 + 72));
    assert_eq!(r.bytes, len);
    let argv = std::fs::read_to_string(dir.path().join("argv.txt")).unwrap();
    let encode_line = argv.lines().last().unwrap();
    assert!(encode_line.contains("-c:v h264_videotoolbox"), "{encode_line}");
    assert!(encode_line.contains("-movflags +frag_keyframe+empty_moov+default_base_moof"));
    assert!(encode_line.contains("-f rawvideo -pix_fmt bgra -video_size 32x16 -framerate 30 -i pipe:0"));
    assert!(encode_line.ends_with("-f mp4 pipe:1"));
}

#[cfg(unix)]
#[test]
fn fake_ffmpeg_hevc_and_libx264_argv() {
    let dir = tempfile::tempdir().unwrap();
    let enc = FfmpegEncoder::new(fake_ffmpeg(dir.path(), "ok"));
    let job = EncodeJob::new(32, 16, Fps::new(30)).encoder("libx264");
    enc.start(&job, file(&dir.path().join("a.mp4"))).unwrap().finish().unwrap();
    // HEVC: fake ffmpeg has no HEVC encoder → clear error.
    let err =
        enc.start(&EncodeJob::new(32, 16, Fps::new(30)).codec(Codec::Hevc), file(&dir.path().join("b.mp4")));
    let Err(err) = err else { panic!("expected an error") };
    assert_eq!(err.code(), "E_NO_ENCODER");
    let argv = std::fs::read_to_string(dir.path().join("argv.txt")).unwrap();
    assert!(argv.contains("-c:v libx264"));
    assert!(argv.contains("-x264-params keyint=60:min-keyint=60:scenecut=0"));
}

#[cfg(unix)]
#[test]
fn encoder_crash_is_reported_with_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let enc = FfmpegEncoder::new(fake_ffmpeg(dir.path(), "crash"));
    let mut s = enc
        .start(&EncodeJob::new(32, 16, Fps::new(30)).encoder("libx264"), file(&dir.path().join("c.mp4")))
        .unwrap();
    let mut err = None;
    for f in frames(200, 32, 16) {
        match s.push(&f) {
            Ok(_) => std::thread::sleep(Duration::from_millis(2)),
            Err(e) => {
                err = Some(e);
                break;
            }
        }
    }
    let e = match err {
        Some(e) => e,
        None => s.finish().unwrap_err(),
    };
    assert_eq!(e.code(), "E_ENCODER", "{e}");
}

#[cfg(unix)]
#[test]
fn partial_fragment_from_dying_encoder_is_cut() {
    let dir = tempfile::tempdir().unwrap();
    let enc = FfmpegEncoder::new(fake_ffmpeg(dir.path(), "partial"));
    let out = dir.path().join("p.mp4");
    let mut s = enc.start(&EncodeJob::new(32, 16, Fps::new(30)).encoder("libx264"), file(&out)).unwrap();
    let _ = s.push(&frames(1, 32, 16)[0]);
    assert_eq!(s.finish().unwrap_err().code(), "E_ENCODER");
    // ftyp+moov+one complete fragment; the 20 trailing bytes are gone.
    assert_eq!(std::fs::metadata(&out).unwrap().len(), 24 + 40 + 24 + 72);
}

#[cfg(unix)]
#[test]
fn disk_full_while_writing_video_keeps_complete_fragments() {
    let dir = tempfile::tempdir().unwrap();
    let enc = FfmpegEncoder::new(fake_ffmpeg(dir.path(), "ok"));
    let out = dir.path().join("d.mp4");
    let limit = 64 + 2 * 96 + 50; // init + 2 fragments + half of the third
    let mut s = enc
        .start(&EncodeJob::new(32, 16, Fps::new(30)).encoder("libx264"), faulty_files(limit)(&out).unwrap())
        .unwrap();
    let mut failed = None;
    for f in frames(20, 32, 16) {
        if let Err(e) = s.push(&f) {
            failed = Some(e);
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let e = failed.unwrap_or_else(|| s.finish().unwrap_err());
    assert!(is_disk_full_error(&e), "{e}");
    assert_eq!(e.code(), "E_DISK_FULL");
    let len = std::fs::metadata(&out).unwrap().len();
    assert_eq!(len, 64 + 2 * 96, "cut back to the last complete fragment");
}

#[test]
fn wrong_frame_size_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        let enc = FfmpegEncoder::new(fake_ffmpeg(dir.path(), "ok"));
        let mut s = enc
            .start(&EncodeJob::new(32, 16, Fps::new(30)).encoder("libx264"), file(&dir.path().join("w.mp4")))
            .unwrap();
        assert!(matches!(s.push(&frames(1, 16, 16)[0]), Err(VideoError::FrameSize { .. })));
        s.finish().unwrap();
    }
    let missing = FfmpegEncoder::new(dir.path().join("nope"));
    let r = missing
        .start(&EncodeJob::new(32, 16, Fps::new(30)).encoder("libx264"), file(&dir.path().join("m.mp4")));
    assert!(matches!(r, Err(VideoError::FfmpegNotFound(_))));
}

/// Video track inside a RecordingSession, driven by a fake clock.
#[cfg(unix)]
#[test]
fn video_track_in_recording_session_with_pause() {
    let dir = tempfile::tempdir().unwrap();
    let enc = FfmpegEncoder::new(fake_ffmpeg(dir.path(), "ok"));
    let clock = FakeClock::new(1_000_000_000);
    let shared_clock: Arc<dyn RecordingClock> = Arc::new(clock.clone());
    let src = SyntheticSource::new(32, 16, shared_clock.clone());
    let job = EncodeJob::new(32, 16, Fps::new(10)).encoder("libx264");
    let writer = VideoTrackWriter::create(
        TrackKind::Screen,
        dir.path().join("media/rec-screen.mp4"),
        &job,
        &enc,
        &{
            std::fs::create_dir_all(dir.path().join("media")).unwrap();
            real_files()
        },
        shared_clock.clone(),
    )
    .unwrap();
    let mut sink = writer.frame_sink();
    let mic = dint_capture::testing::ScriptedSource::new(Track::Microphone, &[("builtin", true)]);
    let mut cfg = SessionConfig::new("rec", dir.path().join("media"), dir.path().join("run.lock"));
    cfg.sample_rate = 1000;
    cfg.free_space = dint_capture::testing::FakeSpace::new(1 << 40).free_fn();
    let mut session = RecordingSession::new(
        cfg,
        vec![TrackSpec::new(TrackKind::Microphone, "mic", Arc::new(mic.clone()))],
        shared_clock.clone(),
    )
    .unwrap();

    // The writer is shared with the session; keep a handle to pump it.
    struct Shared(Arc<std::sync::Mutex<Option<VideoTrackWriter>>>);
    impl TrackWriter for Shared {
        fn kind(&self) -> TrackKind {
            TrackKind::Screen
        }
        fn path(&self) -> &Path {
            Path::new("")
        }
        fn bytes_written(&self) -> u64 {
            self.0.lock().unwrap().as_ref().map_or(0, |w| w.bytes_written())
        }
        fn media_ns(&self) -> u64 {
            self.0.lock().unwrap().as_ref().map_or(0, |w| w.media_ns())
        }
        fn sync(&mut self) -> std::io::Result<()> {
            self.0.lock().unwrap().as_mut().map_or(Ok(()), |w| w.sync())
        }
        fn finalize(self: Box<Self>) -> std::io::Result<dint_capture::FinishedTrack> {
            let w = self.0.lock().unwrap().take().unwrap();
            Box::new(w).finalize()
        }
        fn pause(&mut self) {
            if let Some(w) = self.0.lock().unwrap().as_mut() {
                w.pause();
            }
        }
        fn resume(&mut self) {
            if let Some(w) = self.0.lock().unwrap().as_mut() {
                w.resume();
            }
        }
    }
    let handle = Arc::new(std::sync::Mutex::new(Some(writer)));
    session.attach_writer(Box::new(Shared(handle.clone())), SyntheticSource::NAME).unwrap();

    session.start().unwrap();
    clock.advance_ms(10);
    mic.push(&[0.1; 10]);
    session.tick().unwrap();
    assert_eq!(session.state(), RecordingState::Recording);
    let t0 = clock.now_ns();
    handle.lock().unwrap().as_ref().unwrap().start(t0);

    let step = |ms: u64, n: &mut u64, sink: &mut FrameSink, session: &mut RecordingSession| {
        for _ in 0..ms / 10 {
            clock.advance_ms(10);
            mic.push(&[0.1; 10]);
            src.emit(sink, *n, 1);
            *n += 1;
            session.tick().unwrap();
            handle.lock().unwrap().as_ref().unwrap().pump();
        }
    };
    let mut n = 0;
    step(1000, &mut n, &mut sink, &mut session);
    session.pause().unwrap();
    clock.advance_ms(5000);
    session.resume().unwrap();
    step(1000, &mut n, &mut sink, &mut session);
    let done = session.stop(StopReason::User).unwrap();
    assert_eq!(done.state, RecordingState::Done);
    let screen = done.tracks.iter().find(|t| t.kind == TrackKind::Screen).unwrap();
    assert!(screen.path.exists() && screen.path.extension().unwrap() == "mp4");
    // 2 s active at 10 fps → ~21 frames (frame 0 at t0), pause cut out.
    assert!((20..=22).contains(&(screen.duration_ms / 100)), "{}", screen.duration_ms);
    let mic_t = done.tracks.iter().find(|t| t.kind == TrackKind::Microphone).unwrap();
    let off = sync::offset_ns(screen.duration_ms * 1_000_000, mic_t.duration_ms * 1_000_000);
    assert!(off.unsigned_abs() <= 100_000_000, "a/v offset {off}");
}

/// Real ffmpeg: 30 frames of the test pattern → playable fragmented MP4.
#[test]
fn real_ffmpeg_encodes_30_frames() {
    let Ok(enc) = FfmpegEncoder::from_path() else {
        eprintln!("skipping: ffmpeg not on PATH");
        return;
    };
    let caps = match enc.probe() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("skipping: ffmpeg probe failed: {e}");
            return;
        }
    };
    // Prefer libx264 for determinism in CI; VideoToolbox otherwise.
    let Some(name) =
        ["libx264", "h264_videotoolbox"].into_iter().find(|n| caps.encoders.iter().any(|e| e == n))
    else {
        eprintln!("skipping: no H.264 encoder in {:?}", caps.encoders);
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("real.mp4");
    let mut job = EncodeJob::new(320, 240, Fps::new(30)).encoder(name);
    job.keyframe_interval = Duration::from_millis(500);
    job.queue_frames = 64;
    let mut s = enc.start(&job, file(&out)).unwrap();
    for f in frames(30, 320, 240) {
        assert_eq!(s.push(&f).unwrap(), Backpressure::Queued);
    }
    let r = match s.finish() {
        Ok(r) => r,
        Err(e) if name == "h264_videotoolbox" => {
            eprintln!("skipping: VideoToolbox unavailable here: {e}");
            return;
        }
        Err(e) => panic!("{e}"),
    };
    assert_eq!(r.frames, 30);
    assert!(r.fragments >= 2, "keyframe every 15 frames → several fragments: {r:?}");
    let bytes = std::fs::read(&out).unwrap();
    assert_eq!(&bytes[4..8], b"ftyp");
    let mut sc = BoxScanner::new();
    let boxes = sc.push(&bytes);
    assert!(boxes.iter().any(|b| &b.kind == b"moov"));
    assert!(boxes.iter().any(|b| &b.kind == b"moof"));
    assert_eq!(sc.safe_end(), bytes.len() as u64);
    // Truncating mid-file and repairing leaves a playable prefix.
    let cut = bytes.len() - 10;
    std::fs::write(&out, &bytes[..cut]).unwrap();
    let rep = repair_fmp4(&out).unwrap();
    assert!(rep.fragments >= 1 && rep.len < cut as u64);
    // Decode with ffprobe if present.
    if let Some(ffprobe) = find_on_path("ffprobe") {
        std::fs::write(&out, &bytes).unwrap();
        let o = std::process::Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-count_frames",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=nb_read_frames,width,height",
                "-of",
                "csv=p=0",
            ])
            .arg(&out)
            .output()
            .unwrap();
        let s = String::from_utf8_lossy(&o.stdout);
        assert_eq!(s.trim(), "320,240,30", "{s}");
    }
}
