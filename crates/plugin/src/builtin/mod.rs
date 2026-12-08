//! Plugins that ship with the app. They use exactly the same API as
//! third-party plugins, which keeps that API honest.

mod commands;
mod markdown;
mod normalize;
mod vocabulary;

pub use commands::BasicCommands;
pub use markdown::MarkdownExport;
pub use normalize::Normalize;
pub use vocabulary::{Vocabulary, VocabularyData};
