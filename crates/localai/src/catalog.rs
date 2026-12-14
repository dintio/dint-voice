//! The curated list of local chat models (GGUF, Q4_K_M) and what each is good for.
//!
//! Every entry is pinned to a Hugging Face revision and a SHA-256, so a
//! download is reproducible and verified. Sizes and digests come from the
//! Hugging Face LFS metadata of that revision.

/// An LLM task Dint runs (`dint_store::keys::LLM_TASKS`).
pub const TASKS: [&str; 3] = ["cleanup", "autocorrect", "summary"];

/// Owned so models found online ([`crate::online`]) use the same type.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LocalModel {
    /// Stable id; also the model name the local server answers to.
    pub id: String,
    pub name: String,
    /// Model family / maker, shown as a tag.
    pub family: String,
    pub file: String,
    pub url: String,
    pub size_bytes: u64,
    pub sha256: String,
    /// Context window the server gives this model (tokens).
    pub ctx: u32,
    /// Memory (GB) the computer should have to run it comfortably.
    pub min_ram_gb: u32,
    /// Tasks it is good at, best first.
    pub good_for: Vec<String>,
    pub description: String,
    pub license: String,
}

macro_rules! hf {
    ($repo:literal, $rev:literal, $file:literal) => {
        concat!("https://huggingface.co/unsloth/", $repo, "/resolve/", $rev, "/", $file)
    };
}

const RECOMMENDED: &str = "qwen3.5-2b";

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

pub fn catalog() -> Vec<LocalModel> {
    vec![
        LocalModel {
            id: "qwen3.5-0.8b".into(),
            name: "Qwen3.5 0.8B".into(),
            family: "Qwen".into(),
            file: "Qwen3.5-0.8B-Q4_K_M.gguf".into(),
            url: hf!(
                "Qwen3.5-0.8B-GGUF",
                "6ab461498e2023f6e3c1baea90a8f0fe38ab64d0",
                "Qwen3.5-0.8B-Q4_K_M.gguf"
            )
            .into(),
            size_bytes: 532_517_120,
            sha256: "bd258782e35f7f458f8aced1adc053e6e92e89bc735ba3be89d38a06121dc517".into(),
            ctx: 32_768,
            min_ram_gb: 4,
            good_for: strs(&["cleanup", "autocorrect"]),
            description: "Smallest and fastest. Light cleanup on older or low-memory computers.".into(),
            license: "Apache-2.0".into(),
        },
        LocalModel {
            id: "gemma-3-1b".into(),
            name: "Gemma 3 1B".into(),
            family: "Google".into(),
            file: "gemma-3-1b-it-Q4_K_M.gguf".into(),
            url: hf!(
                "gemma-3-1b-it-GGUF",
                "f0b45be0aac41bd6a100a4b5734cad5f67255bfb",
                "gemma-3-1b-it-Q4_K_M.gguf"
            )
            .into(),
            size_bytes: 806_058_272,
            sha256: "8270790f3ab69fdfe860b7b64008d9a19986d8df7e407bb018184caa08798ebd".into(),
            ctx: 32_768,
            min_ram_gb: 4,
            good_for: strs(&["cleanup", "autocorrect"]),
            description: "Small and quick. Punctuation and filler-word cleanup.".into(),
            license: "Gemma Terms of Use".into(),
        },
        LocalModel {
            id: RECOMMENDED.into(),
            name: "Qwen3.5 2B".into(),
            family: "Qwen".into(),
            file: "Qwen3.5-2B-Q4_K_M.gguf".into(),
            url: hf!("Qwen3.5-2B-GGUF", "f6d5376be1edb4d416d56da11e5397a961aca8ae", "Qwen3.5-2B-Q4_K_M.gguf")
                .into(),
            size_bytes: 1_280_835_840,
            sha256: "aaf42c8b7c3cab2bf3d69c355048d4a0ee9973d48f16c731c0520ee914699223".into(),
            ctx: 32_768,
            min_ram_gb: 8,
            good_for: strs(&["cleanup", "autocorrect", "summary"]),
            description:
                "Best balance of speed and quality. Fast enough for every dictation, good short summaries."
                    .into(),
            license: "Apache-2.0".into(),
        },
        LocalModel {
            id: "llama-3.2-3b".into(),
            name: "Llama 3.2 3B".into(),
            family: "Meta".into(),
            file: "Llama-3.2-3B-Instruct-Q4_K_M.gguf".into(),
            url: hf!(
                "Llama-3.2-3B-Instruct-GGUF",
                "e7d0997e49c9cb00d88b4c1a6a16aa894b0bbc31",
                "Llama-3.2-3B-Instruct-Q4_K_M.gguf"
            )
            .into(),
            size_bytes: 2_019_377_600,
            sha256: "6c99cc00ae910f6a532a80022cb4bc1939094527a089c29294b841c0bd87f74d".into(),
            ctx: 16_384,
            min_ram_gb: 8,
            good_for: strs(&["cleanup", "autocorrect", "summary"]),
            description: "Solid all-rounder, strongest in English.".into(),
            license: "Llama 3.2 Community License".into(),
        },
        LocalModel {
            id: "gemma-3-4b".into(),
            name: "Gemma 3 4B".into(),
            family: "Google".into(),
            file: "gemma-3-4b-it-Q4_K_M.gguf".into(),
            url: hf!(
                "gemma-3-4b-it-GGUF",
                "5a3566e716d80f709ed7b79817eaf7733d2a1fce",
                "gemma-3-4b-it-Q4_K_M.gguf"
            )
            .into(),
            size_bytes: 2_489_894_016,
            sha256: "04a43a22e8d2003deda5acc262f68ec1005fa76c735a9962a8c77042a74a7d19".into(),
            ctx: 32_768,
            min_ram_gb: 8,
            good_for: strs(&["summary", "cleanup", "autocorrect"]),
            description: "Good writing in many languages. Meeting summaries and rewrites.".into(),
            license: "Gemma Terms of Use".into(),
        },
        LocalModel {
            id: "qwen3.5-4b".into(),
            name: "Qwen3.5 4B".into(),
            family: "Qwen".into(),
            file: "Qwen3.5-4B-Q4_K_M.gguf".into(),
            url: hf!("Qwen3.5-4B-GGUF", "e87f176479d0855a907a41277aca2f8ee7a09523", "Qwen3.5-4B-Q4_K_M.gguf")
                .into(),
            size_bytes: 2_740_937_888,
            sha256: "00fe7986ff5f6b463e62455821146049db6f9313603938a70800d1fb69ef11a4".into(),
            ctx: 32_768,
            min_ram_gb: 8,
            good_for: strs(&["summary", "cleanup", "autocorrect"]),
            description: "Better summaries and long meetings, still quick on Apple Silicon.".into(),
            license: "Apache-2.0".into(),
        },
        LocalModel {
            id: "qwen3.5-9b".into(),
            name: "Qwen3.5 9B".into(),
            family: "Qwen".into(),
            file: "Qwen3.5-9B-Q4_K_M.gguf".into(),
            url: hf!("Qwen3.5-9B-GGUF", "3885219b6810b007914f3a7950a8d1b469d598a5", "Qwen3.5-9B-Q4_K_M.gguf")
                .into(),
            size_bytes: 5_680_522_464,
            sha256: "03b74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8".into(),
            ctx: 32_768,
            min_ram_gb: 16,
            good_for: strs(&["summary"]),
            description: "Highest quality. Best for meeting summaries; too slow for every dictation.".into(),
            license: "Apache-2.0".into(),
        },
    ]
}

/// The model suggested for most computers.
pub fn recommended_id() -> &'static str {
    RECOMMENDED
}

/// The model that fits a computer with `ram_gb` of memory (onboarding):
/// < 8 GB the smallest, 8–16 GB the balanced default, ≥ 16 GB the 4B with
/// better summaries. Unknown memory (0) gets the smallest.
pub fn suggested_for_ram(ram_gb: f64) -> &'static str {
    // Reported totals are a bit below the marketing size (8 GB → 7.8 GiB).
    let ram = ram_gb + 0.5;
    if ram < 8.0 {
        "qwen3.5-0.8b"
    } else if ram < 16.0 {
        RECOMMENDED
    } else {
        "qwen3.5-4b"
    }
}

/// A built-in model by id (models found online: [`crate::LocalAi::find`]).
pub fn find(id: &str) -> Option<LocalModel> {
    catalog().into_iter().find(|m| m.id == id)
}

/// Only ASCII letters, digits, `.` and `-`: the id is an INI section name
/// and a file-name part.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_is_consistent() {
        let all = catalog();
        assert!(all.iter().any(|m| m.id == recommended_id()));
        for ram in [0.0, 4.0, 7.8, 8.0, 15.5, 16.0, 64.0] {
            let id = suggested_for_ram(ram);
            let m = find(id).unwrap_or_else(|| panic!("{id}"));
            assert!(m.good_for.iter().any(|t| t == "cleanup"), "{id}");
            assert!(ram == 0.0 || f64::from(m.min_ram_gb) <= ram + 0.5, "{id} on {ram} GB");
        }
        assert_eq!(suggested_for_ram(7.8), RECOMMENDED);
        assert_eq!(suggested_for_ram(3.8), "qwen3.5-0.8b");
        assert_eq!(suggested_for_ram(32.0), "qwen3.5-4b");
        let mut ids: Vec<_> = all.iter().map(|m| m.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), all.len(), "ids are unique");
        for m in &all {
            assert_eq!(m.sha256.len(), 64, "{}", m.id);
            assert!(m.url.ends_with(&m.file), "{}", m.id);
            assert!(m.url.starts_with("https://huggingface.co/"), "{}", m.id);
            assert!(
                !m.good_for.is_empty() && m.good_for.iter().all(|t| TASKS.contains(&t.as_str())),
                "{}",
                m.id
            );
            assert!(m.ctx >= 8192);
            // The id is used as an INI section name.
            assert!(valid_id(&m.id), "{}", m.id);
        }
    }
}
