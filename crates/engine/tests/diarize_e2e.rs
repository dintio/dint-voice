//! End-to-end: download the diarization model and tell two synthetic voices apart.
//!
//! Ignored by default (downloads ~109 MB, needs macOS `say`). Run with:
//! `cargo test -p dint-engine --test diarize_e2e -- --ignored --nocapture`
//! Models go to `/tmp/dv-models` (override with `DV_MODELS_DIR`), never the app's data dir.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

use dint_engine::diarize::{diarize, speaker_count};
use dint_engine::{SAMPLE_RATE, assign_speakers, default_diarize_model_id, download};

fn models_dir() -> PathBuf {
    std::env::var_os("DV_MODELS_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp/dv-models"))
}

/// 16 kHz mono f32 speech from `say` (raw sample data after the WAV header).
fn say(voice: &str, text: &str, out: &Path) -> Vec<f32> {
    let status = Command::new("say")
        .args(["-v", voice, "-o"])
        .arg(out)
        .args(["--data-format=LEF32@16000", text])
        .status()
        .expect("macOS `say` is required");
    assert!(status.success(), "say -v {voice} failed");
    let data = std::fs::read(out).unwrap();
    let pos = data.windows(4).position(|w| w == b"data").expect("data chunk");
    data[pos + 8..].as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect()
}

#[test]
#[ignore = "downloads ~109 MB and needs macOS `say`"]
fn tells_two_voices_apart() {
    let dir = models_dir();
    assert!(!dir.to_string_lossy().contains("io.dint.voice"), "never use the real app data dir in tests");
    download(&dir, default_diarize_model_id(), &mut |_, _| {}, &AtomicBool::new(false)).expect("download");

    let tmp = std::env::temp_dir();
    let a = say(
        "Samantha",
        "Good morning everyone. Let us start with the planning for next quarter and the budget.",
        &tmp.join("dv-diar-a.wav"),
    );
    let b = say(
        "Daniel",
        "Thanks. I think we should first look at the numbers from last month before we decide anything.",
        &tmp.join("dv-diar-b.wav"),
    );
    // A, pause, B, pause, A again.
    let gap = vec![0.0f32; SAMPLE_RATE as usize / 2];
    let mut audio = Vec::new();
    let mut spans = Vec::new();
    for part in [&a, &b, &a] {
        let start = audio.len() as u64 * 1000 / u64::from(SAMPLE_RATE);
        audio.extend_from_slice(part);
        let end = audio.len() as u64 * 1000 / u64::from(SAMPLE_RATE);
        spans.push((start, end));
        audio.extend_from_slice(&gap);
    }

    let turns = diarize(&dir, default_diarize_model_id(), &audio, None).expect("diarize");
    println!("turns: {turns:?}");
    assert!(speaker_count(&turns) >= 2, "expected two speakers, got {turns:?}");
    let assigned = assign_speakers(&spans, &turns);
    println!("assigned: {assigned:?}");
    assert_eq!(assigned, vec![Some(1), Some(2), Some(1)]);
}
