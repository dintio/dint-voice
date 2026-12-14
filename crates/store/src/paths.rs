use std::path::{Path, PathBuf};

use crate::{Error, Result};

/// Platform data locations:
/// * macOS:   ~/Library/Application Support/io.dint.voice
/// * Windows: %APPDATA%\Dint\Voice
/// * Linux:   $XDG_DATA_HOME/dint-voice (usually ~/.local/share/dint-voice)
#[derive(Debug, Clone)]
pub struct DataDirs {
    root: PathBuf,
}

impl DataDirs {
    pub fn platform() -> Result<Self> {
        let base = directories::BaseDirs::new().ok_or(Error::NoDataDir)?;
        // data_dir(): ~/Library/Application Support, %APPDATA% (roaming), $XDG_DATA_HOME.
        let dir = if cfg!(target_os = "macos") {
            base.data_dir().join(dint_core::variant::APP_ID)
        } else if cfg!(windows) {
            base.data_dir().join("Dint").join(if dint_core::variant::IS_DEV { "Voice Dev" } else { "Voice" })
        } else {
            base.data_dir().join(dint_core::variant::SLUG)
        };
        Ok(Self::at(dir))
    }

    /// Use an explicit root (tests, portable mode, `DINT_VOICE_DATA_DIR`).
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// `DINT_VOICE_DATA_DIR` overrides the platform location.
    pub fn from_env_or_platform() -> Result<Self> {
        match std::env::var_os("DINT_VOICE_DATA_DIR") {
            Some(dir) if !dir.is_empty() => Ok(Self::at(dir)),
            _ => Self::platform(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn database(&self) -> PathBuf {
        self.root.join("voice.db")
    }

    pub fn audio(&self) -> PathBuf {
        self.root.join("audio")
    }

    pub fn models(&self) -> PathBuf {
        self.root.join("models")
    }

    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }

    /// Installed plugins, one subdirectory with a `plugin.toml` each.
    pub fn plugins(&self) -> PathBuf {
        self.root.join("plugins")
    }

    /// Private data directory for one plugin.
    pub fn plugin_data(&self, plugin_id: &str) -> PathBuf {
        self.root.join("plugin-data").join(plugin_id)
    }

    /// Relative path for a new audio file: `YYYY/MM/<id>-<track>.wav`.
    pub fn new_audio_path(at: time::OffsetDateTime, id: uuid::Uuid, track: &str) -> String {
        format!("{:04}/{:02}/{id}-{track}.wav", at.year(), u8::from(at.month()))
    }

    pub fn create_all(&self) -> Result<()> {
        for dir in [self.root.clone(), self.audio(), self.models(), self.logs(), self.plugins()] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_paths_are_bucketed_by_month() {
        let at = time::macros::datetime!(2026-12-09 10:00 UTC);
        let id = uuid::Uuid::nil();
        assert_eq!(
            DataDirs::new_audio_path(at, id, "microphone"),
            "2026/12/00000000-0000-0000-0000-000000000000-microphone.wav"
        );
    }
}
