//! Allowlist of approved tools with cached checksum verification.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::{
    BASE_ENV_ALLOWLIST, E_TOOL_CHECKSUM, ExecError, ManagedChild, Result, SpawnOptions, sha256_file,
};

/// Tool id: `dint-engine`, `cliproxy`, `ffmpeg`, `plugin:<id>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ToolId(pub String);

impl From<&str> for ToolId {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}
impl From<String> for ToolId {
    fn from(s: String) -> Self {
        Self(s)
    }
}
impl fmt::Display for ToolId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A program the user (or the build) approved, pinned by checksum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovedTool {
    pub id: ToolId,
    /// Absolute path of the binary.
    pub path: PathBuf,
    /// Lower-case hex SHA-256.
    pub sha256: String,
    pub version: Option<String>,
    /// Extra env var names (beyond [`BASE_ENV_ALLOWLIST`]) passed through from the parent.
    #[serde(default)]
    pub env_passthrough: Vec<String>,
    /// Env var names callers may set via [`SpawnOptions::env`]. Empty = any.
    #[serde(default)]
    pub env_settable: Vec<String>,
}

impl ApprovedTool {
    pub fn new(id: impl Into<ToolId>, path: impl Into<PathBuf>, sha256: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            path: path.into(),
            sha256: sha256.into().to_ascii_lowercase(),
            version: None,
            env_passthrough: Vec::new(),
            env_settable: Vec::new(),
        }
    }

    pub fn with_version(mut self, version: Option<String>) -> Self {
        self.version = version;
        self
    }

    pub fn with_env_passthrough(mut self, vars: &[&str]) -> Self {
        self.env_passthrough = vars.iter().map(|s| s.to_string()).collect();
        self
    }

    pub fn with_env_settable(mut self, vars: &[&str]) -> Self {
        self.env_settable = vars.iter().map(|s| s.to_string()).collect();
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FileStamp {
    path: PathBuf,
    mtime: Option<SystemTime>,
    len: u64,
}

impl FileStamp {
    fn of(path: &Path) -> std::io::Result<Self> {
        let m = std::fs::metadata(path)?;
        Ok(Self { path: path.to_path_buf(), mtime: m.modified().ok(), len: m.len() })
    }
}

/// The allowlist. Shared by engine, cliproxy, plugin host and import.
#[derive(Default)]
pub struct ToolRegistry {
    tools: Mutex<HashMap<ToolId, ApprovedTool>>,
    /// Verified checksums keyed by path + mtime + size.
    verified: Mutex<HashMap<FileStamp, String>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds or replaces a tool. Relative paths are rejected.
    pub fn register(&self, tool: ApprovedTool) -> Result<()> {
        if !tool.path.is_absolute() {
            return Err(ExecError::RelativePath { id: tool.id.0.clone(), path: tool.path.clone() });
        }
        self.tools.lock().unwrap_or_else(|p| p.into_inner()).insert(tool.id.clone(), tool);
        Ok(())
    }

    /// Removes a tool (e.g. a disabled plugin after a checksum failure).
    pub fn remove(&self, id: &ToolId) -> Option<ApprovedTool> {
        self.tools.lock().unwrap_or_else(|p| p.into_inner()).remove(id)
    }

    pub fn get(&self, id: &ToolId) -> Option<ApprovedTool> {
        self.tools.lock().unwrap_or_else(|p| p.into_inner()).get(id).cloned()
    }

    pub fn ids(&self) -> Vec<ToolId> {
        let mut v: Vec<_> = self.tools.lock().unwrap_or_else(|p| p.into_inner()).keys().cloned().collect();
        v.sort();
        v
    }

    /// Verifies the checksum of a registered tool.
    pub fn verify(&self, id: &ToolId) -> Result<ApprovedTool> {
        let tool = self.get(id).ok_or_else(|| ExecError::UnknownTool(id.0.clone()))?;
        self.verify_tool(&tool)?;
        Ok(tool)
    }

    /// Verifies an [`ApprovedTool`] against the file on disk (cached on path + mtime + size).
    pub fn verify_tool(&self, tool: &ApprovedTool) -> Result<()> {
        let io = |source| ExecError::Io { id: tool.id.0.clone(), source };
        let stamp = FileStamp::of(&tool.path).map_err(io)?;
        let cached = self.verified.lock().unwrap_or_else(|p| p.into_inner()).get(&stamp).cloned();
        let actual = match cached {
            Some(sum) => sum,
            None => {
                let sum = sha256_file(&tool.path).map_err(io)?;
                let mut cache = self.verified.lock().unwrap_or_else(|p| p.into_inner());
                cache.retain(|k, _| k.path != stamp.path);
                cache.insert(stamp, sum.clone());
                sum
            }
        };
        if actual != tool.sha256 {
            tracing::error!(
                tool = %tool.id,
                path = %tool.path.display(),
                error.code = E_TOOL_CHECKSUM,
                "tool checksum mismatch; refusing to start"
            );
            return Err(ExecError::ChecksumMismatch {
                id: tool.id.0.clone(),
                expected: tool.sha256.clone(),
                actual,
            });
        }
        Ok(())
    }

    /// Verifies and starts a tool. No shell; cleared environment.
    pub fn spawn(&self, id: &ToolId, args: &[OsString], opts: SpawnOptions) -> Result<ManagedChild> {
        let tool = self.verify(id)?;
        for (k, _) in &opts.env {
            let name = k.to_string_lossy();
            if !tool.env_settable.is_empty() && !tool.env_settable.iter().any(|v| *v == name) {
                return Err(ExecError::EnvNotAllowed { id: id.0.clone(), var: name.into_owned() });
            }
        }
        let passthrough: Vec<&str> = BASE_ENV_ALLOWLIST
            .iter()
            .copied()
            .chain(tool.env_passthrough.iter().map(String::as_str))
            .collect();
        ManagedChild::start(&tool, args, opts, &passthrough)
    }
}
