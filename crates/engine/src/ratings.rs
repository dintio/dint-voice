//! Public accuracy ratings of the speech models in [`crate::catalog`].
//!
//! Word error rate (WER, % of words wrong; lower is better) on the five
//! English test sets the Hugging Face Open ASR Leaderboard and NVIDIA's model
//! cards share: AMI (meetings), Earnings22 (calls), GigaSpeech, SPGISpeech
//! and VoxPopuli, all in the leaderboard's "cleaned" versions. Using the same
//! five sets keeps models that are not on the leaderboard comparable.
//!
//! The leaderboard has no public API, so the numbers are pinned here with
//! their date; update them when the catalog changes.

/// Where a rating comes from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpeechRating {
    /// Average WER (%) over the five English sets, in the mode the app uses
    /// the model (streaming models: their live setting).
    pub english_wer: f32,
    /// WER (%) on Dutch (leaderboard multilingual tab), when measured.
    pub dutch_wer: Option<f32>,
    /// Place on the English leaderboard and the number of models on it.
    pub leaderboard_rank: Option<(u32, u32)>,
    pub source: &'static str,
    pub source_url: &'static str,
    /// Date of the numbers.
    pub as_of: &'static str,
}

pub const LEADERBOARD: &str = "Open ASR Leaderboard";
pub const LEADERBOARD_URL: &str = "https://huggingface.co/spaces/hf-audio/open_asr_leaderboard";
const AS_OF: &str = "2026-12-12";

/// The five shared English sets, for the UI.
pub const ENGLISH_SETS: &str = "AMI, Earnings22, GigaSpeech, SPGISpeech, VoxPopuli";

/// Mean of the five per-set WERs.
fn avg(sets: [f32; 5]) -> f32 {
    sets.iter().sum::<f32>() / 5.0
}

/// Rating of catalog model `id`.
pub fn rating(id: &str) -> Option<SpeechRating> {
    let board = |english: [f32; 5], dutch: Option<f32>, rank: u32| SpeechRating {
        english_wer: avg(english),
        dutch_wer: dutch,
        leaderboard_rank: Some((rank, 80)),
        source: LEADERBOARD,
        source_url: LEADERBOARD_URL,
        as_of: AS_OF,
    };
    // Not on the leaderboard: NVIDIA's model card, same cleaned sets.
    let unified_card = |english: [f32; 5]| SpeechRating {
        english_wer: avg(english),
        dutch_wer: None,
        leaderboard_rank: None,
        source: "NVIDIA model card",
        source_url: "https://huggingface.co/nvidia/nemotron-labs-unified-asr-0.6b",
        as_of: AS_OF,
    };
    Some(match id {
        // Live setting (1.12 s latency); offline it scores 5.7. The compact
        // 4-bit build is not measured anywhere, so it gets no rating.
        "nemotron-unified-0.6b-q8" => unified_card([8.47, 9.65, 8.70, 2.28, 3.67]),
        "parakeet-ultra-q8" => board([8.42, 5.77, 7.64, 3.34, 3.10], Some(6.69), 34),
        "nemotron-en-streaming-0.6b-q8" => board([8.84, 9.45, 7.90, 2.69, 2.40], None, 61),
        "nemotron-3.5-streaming-0.6b-q8" => board([13.43, 15.30, 9.86, 3.27, 4.24], Some(14.43), 78),
        // Older, uncleaned versions of the sets: a little pessimistic.
        "parakeet-110m-q8" => SpeechRating {
            english_wer: avg([15.88, 12.42, 10.52, 2.54, 6.91]),
            dutch_wer: None,
            leaderboard_rank: None,
            source: "NVIDIA model card",
            source_url: "https://huggingface.co/nvidia/parakeet-tdt_ctc-110m",
            as_of: AS_OF,
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_measured_speech_model_has_a_rating() {
        for m in crate::catalog() {
            if m.id == "nemotron-unified-0.6b-q4" {
                assert!(rating(m.id).is_none(), "the 4-bit build was never measured");
                continue;
            }
            let r = rating(m.id).unwrap_or_else(|| panic!("no rating for {}", m.id));
            assert!(r.english_wer > 1.0 && r.english_wer < 20.0, "{}", m.id);
            assert!(r.source_url.starts_with("https://huggingface.co/"), "{}", m.id);
            if let Some((rank, of)) = r.leaderboard_rank {
                assert!(rank >= 1 && rank <= of, "{}", m.id);
            }
            // Dutch is only claimed for models that transcribe Dutch.
            assert!(r.dutch_wer.is_none() || m.languages.contains(&"nl"), "{}", m.id);
        }
        assert!(rating("nope").is_none());
    }

    #[test]
    fn ratings_order_matches_the_leaderboard() {
        let wer = |id| rating(id).unwrap().english_wer;
        assert!((wer("parakeet-ultra-q8") - 5.654).abs() < 0.01);
        assert!(wer("parakeet-ultra-q8") < wer("nemotron-en-streaming-0.6b-q8"));
        assert!(wer("nemotron-en-streaming-0.6b-q8") < wer("nemotron-3.5-streaming-0.6b-q8"));
        assert!(wer("nemotron-unified-0.6b-q8") < wer("parakeet-110m-q8"));
    }
}
