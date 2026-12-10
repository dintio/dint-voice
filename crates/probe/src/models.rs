//! Memory-based model recommendations (onboarding step 4).
//!
//! Model ids match the catalog in `crates/engine/src/models.rs`; this crate does
//! not depend on the engine, so the ids are plain strings. GPU/VRAM refinements
//! happen in the engine once `probe_gpu()` exists.

use serde::{Deserialize, Serialize};

use crate::{Arch, OsFamily, SystemProfile};

/// Hardware tier derived from RAM (and Apple Silicon unified memory).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum ModelTier {
    /// < 8 GB RAM: small models only.
    Low,
    /// 8–16 GB.
    Medium,
    /// ≥ 16 GB (or Apple Silicon with ≥ 16 GB unified memory).
    High,
}

/// Recommended models for a profile, best first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ModelRecommendation {
    pub tier: ModelTier,
    /// Model for live dictation (streaming).
    pub live: &'static str,
    /// Model for the accurate pass after recording.
    pub accurate: &'static str,
    /// Further acceptable models, in order.
    pub alternatives: Vec<&'static str>,
}

const LOW_RAM_GB: f64 = 8.0;
const HIGH_RAM_GB: f64 = 16.0;

/// Tier from RAM. Values just under the boundary (e.g. 7.8 GiB reported for 8 GB) round up.
pub fn tier_for(profile: &SystemProfile) -> ModelTier {
    // Reported totals are a bit below the marketing size (firmware/GPU reservations).
    let ram = profile.ram_gb + 0.5;
    if ram < LOW_RAM_GB {
        ModelTier::Low
    } else if ram < HIGH_RAM_GB {
        ModelTier::Medium
    } else {
        ModelTier::High
    }
}

/// Memory-based recommendation. Unknown RAM (0) is treated as `Low`.
pub fn recommend_models(profile: &SystemProfile) -> ModelRecommendation {
    let tier = tier_for(profile);
    let apple_silicon = profile.os == OsFamily::Macos && profile.arch == Arch::Aarch64;
    match tier {
        ModelTier::Low => ModelRecommendation {
            tier,
            live: "nemotron-unified-0.6b-q4",
            accurate: "nemotron-unified-0.6b-q4",
            alternatives: vec!["parakeet-110m-q8"],
        },
        ModelTier::Medium => ModelRecommendation {
            tier,
            live: "nemotron-unified-0.6b-q8",
            accurate: "nemotron-unified-0.6b-q8",
            alternatives: vec!["nemotron-unified-0.6b-q4", "parakeet-ultra-q8"],
        },
        ModelTier::High => ModelRecommendation {
            tier,
            live: if apple_silicon { "nemotron-3.5-streaming-0.6b-q8" } else { "nemotron-unified-0.6b-q8" },
            accurate: "parakeet-ultra-q8",
            alternatives: vec!["nemotron-unified-0.6b-q8", "nemotron-3.5-streaming-0.6b-q8"],
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_ram(os: OsFamily, arch: Arch, ram_gb: f64) -> SystemProfile {
        let mut p = SystemProfile::synthetic(os, "15.0");
        p.arch = arch;
        p.ram_gb = ram_gb;
        p
    }

    #[test]
    fn tiers_follow_memory() {
        assert_eq!(tier_for(&with_ram(OsFamily::Linux, Arch::X86_64, 4.0)), ModelTier::Low);
        assert_eq!(tier_for(&with_ram(OsFamily::Linux, Arch::X86_64, 7.7)), ModelTier::Medium);
        assert_eq!(tier_for(&with_ram(OsFamily::Linux, Arch::X86_64, 12.0)), ModelTier::Medium);
        assert_eq!(tier_for(&with_ram(OsFamily::Linux, Arch::X86_64, 15.6)), ModelTier::High);
        assert_eq!(tier_for(&with_ram(OsFamily::Linux, Arch::X86_64, 0.0)), ModelTier::Low);
    }

    #[test]
    fn small_machine_gets_smaller_model_than_big_mac() {
        let small = recommend_models(&with_ram(OsFamily::Windows, Arch::X86_64, 6.0));
        let mac = recommend_models(&with_ram(OsFamily::Macos, Arch::Aarch64, 32.0));
        assert_ne!(small.live, mac.live);
        assert_ne!(small.accurate, mac.accurate);
        assert_eq!(mac.accurate, "parakeet-ultra-q8");
        assert_eq!(small.live, "nemotron-unified-0.6b-q4");
        assert!(small.tier < mac.tier);
    }

    #[test]
    fn eight_gb_without_gpu_differs_from_32gb_mac() {
        let eight = recommend_models(&with_ram(OsFamily::Linux, Arch::X86_64, 7.8));
        let mac = recommend_models(&with_ram(OsFamily::Macos, Arch::Aarch64, 32.0));
        assert_ne!(eight, mac);
    }
}
