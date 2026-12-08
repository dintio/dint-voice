use serde::{Deserialize, Serialize};

/// Order of the text pipeline. Processors run stage by stage, then by
/// priority (lower first) within a stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Whitespace, filler words, spoken punctuation.
    Normalize,
    /// Dictionary terms and snippets.
    Vocabulary,
    /// Formatting and tone per app.
    Style,
    /// LLM / screen-aware correction.
    Correction,
    /// Last chance (e.g. custom post-processing).
    Finalize,
}

/// Result of running the pipeline. Failing processors are skipped (their
/// input is passed on unchanged) and reported here; the user always gets text.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PipelineOutput {
    pub text: String,
    /// Ids of processors that changed the text.
    pub changed_by: Vec<String>,
    /// (processor id, error message)
    pub errors: Vec<(String, String)>,
}
