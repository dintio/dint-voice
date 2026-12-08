//! End-to-end: download the default model and transcribe a Dutch phrase.
//!
//! Ignored by default (downloads ~740 MB, needs macOS `say`). Run with:
//! `cargo test -p dint-engine --test e2e -- --ignored --nocapture`
//! Models go to `/tmp/dv-models` (override with `DV_MODELS_DIR`), never the app's data dir.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use dint_engine::{SAMPLE_RATE, TranscribeCpp, default_model_id, download};
use dint_plugin::{AudioChunk, Registry, TranscribeOptions};

fn models_dir() -> PathBuf {
    std::env::var_os("DV_MODELS_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp/dv-models"))
}

/// Reads a mono 32-bit float WAV (format 3, or extensible with float subformat).
fn read_f32_wav(path: &Path) -> (u32, Vec<f32>) {
    let data = std::fs::read(path).unwrap();
    assert_eq!(&data[0..4], b"RIFF");
    assert_eq!(&data[8..12], b"WAVE");
    let mut pos = 12;
    let (mut rate, mut channels, mut bits) = (0u32, 0u16, 0u16);
    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let len = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let body = &data[pos + 8..(pos + 8 + len).min(data.len())];
        if id == b"fmt " {
            channels = u16::from_le_bytes(body[2..4].try_into().unwrap());
            rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
            bits = u16::from_le_bytes(body[14..16].try_into().unwrap());
        } else if id == b"data" {
            assert_eq!((channels, bits), (1, 32), "expected mono f32 WAV");
            let samples = body.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
            return (rate, samples);
        }
        pos += 8 + len + (len & 1);
    }
    panic!("no data chunk in {}", path.display());
}

fn dutch_voice() -> Option<String> {
    let out = Command::new("say").args(["-v", "?"]).output().ok()?;
    let list = String::from_utf8_lossy(&out.stdout);
    let pick = |loc: &str| {
        list.lines().find(|l| l.contains(loc)).and_then(|l| l.split("  ").next()).map(|s| s.trim().to_owned())
    };
    pick(" nl_NL").or_else(|| pick(" nl_BE"))
}

#[test]
#[ignore = "downloads ~740 MB and needs macOS `say`"]
fn transcribes_dutch_phrase() {
    let dir = models_dir();
    assert!(!dir.to_string_lossy().contains("io.dint.voice"), "never use the real app data dir in tests");

    let wav = std::env::temp_dir().join("dv-e2e-nl.wav");
    let mut cmd = Command::new("say");
    if let Some(v) = dutch_voice() {
        cmd.args(["-v", &v]);
    }
    let status = cmd
        .args(["-o"])
        .arg(&wav)
        .args(["--data-format=LEF32@16000", "hallo dit is een test"])
        .status()
        .expect("macOS `say` is required");
    assert!(status.success());
    let (rate, samples) = read_f32_wav(&wav);
    assert_eq!(rate, SAMPLE_RATE);

    let id = default_model_id();
    let mut last_pct = 0;
    download(
        &dir,
        id,
        &mut |done, total| {
            if let Some(t) = total {
                let pct = done * 100 / t.max(1);
                if pct >= last_pct + 10 {
                    last_pct = pct;
                    eprintln!("download {pct}%");
                }
            }
        },
        &AtomicBool::new(false),
    )
    .unwrap();

    let plugin = Arc::new(TranscribeCpp::new(dir));
    let t = std::time::Instant::now();
    plugin.preload(id).unwrap();
    eprintln!("load: {:?}", t.elapsed());

    let mut reg = Registry::new();
    reg.load(plugin.clone()).unwrap();
    let engine = reg.speech_engine("io.dint.transcribe-cpp/local").unwrap();
    assert!(engine.models().iter().any(|m| m.id == id));

    let opts = TranscribeOptions { languages: vec!["nl".into()], ..Default::default() };
    let audio = AudioChunk { sample_rate: rate, samples: samples.clone() };
    let t = std::time::Instant::now();
    let segments = engine.transcribe(id, &audio, &opts).unwrap();
    eprintln!("transcribe ({:?}): {segments:#?}", t.elapsed());
    let text: String = segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join(" ").to_lowercase();
    assert!(text.contains("test"), "unexpected transcript: {text}");

    // Live stream in 100 ms chunks (with 1 s of trailing silence).
    let mut stream = engine.stream(id, &opts).unwrap().expect("default model streams");
    let mut committed = String::new();
    let mut padded = samples;
    padded.extend(std::iter::repeat_n(0.0, SAMPLE_RATE as usize));
    for chunk in padded.chunks(1600) {
        let u = stream.push(chunk).unwrap();
        committed.push_str(&u.committed);
        if !u.committed.is_empty() || !u.tentative.is_empty() {
            eprintln!("live: committed={committed:?} tentative={:?}", u.tentative);
        }
    }
    let u = stream.finish().unwrap();
    committed.push_str(&u.committed);
    eprintln!("live final: {committed:?}");
    assert!(committed.to_lowercase().contains("test"), "unexpected live transcript: {committed}");
}
