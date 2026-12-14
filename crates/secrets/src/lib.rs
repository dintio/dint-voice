//! Secret storage (`dint-secrets`): API keys, tokens and device keys.
//!
//! ARCHITECTURE rule 4: secrets never go to SQLite, logs, exports or the webview.
//! SQLite stores at most a [`SecretRef`]; the value lives in a [`SecretStore`]:
//!
//! * [`KeychainStore`]: the OS keychain (macOS Keychain, Windows Credential
//!   Manager, Secret Service on Linux). Primary backend.
//! * [`FileVault`]: XChaCha20-Poly1305 encrypted JSON file, keyed by an argon2id
//!   passphrase or a random 0600 key file. Fallback for Linux without Secret
//!   Service, containers and the server.
//! * [`EnvStore`]: read-only, from environment variables (server/CI).
//! * [`MemoryStore`]: in-memory, for tests.
//!
//! [`open_default`] picks the keychain and falls back to the vault.
//! Values travel as [`SecretString`], which is zeroized on drop and prints as `***`.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use zeroize::Zeroize;

mod keychain;
mod vault;

pub use keychain::KeychainStore;
pub use vault::{FileVault, KdfParams, VaultKeySource};

/// Keychain service name for signed release builds.
pub const SERVICE: &str = dint_core::variant::APP_ID;
/// Keychain service name for unsigned development builds (avoids access prompts on release items).
pub const DEV_SERVICE: &str = "io.dint.voice.dev";
/// File name of the vault inside the data directory.
pub const VAULT_FILE: &str = "secrets.vault";
/// File name of the random vault key inside the data directory (when no passphrase is given).
pub const VAULT_KEY_FILE: &str = "secrets.key";
/// Environment variable naming a file that contains the vault passphrase.
pub const PASSPHRASE_FILE_ENV: &str = "DINT_VOICE_VAULT_PASSPHRASE_FILE";
/// Credential name looked up in systemd's `$CREDENTIALS_DIRECTORY`.
pub const SYSTEMD_CREDENTIAL: &str = "dint-voice-vault-passphrase";
/// Environment variable forcing a backend: `keychain` or `file`.
pub const BACKEND_ENV: &str = "DINT_VOICE_SECRETS_BACKEND";

/// Errors from secret stores.
#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    /// The reference has an empty service or account.
    #[error("invalid secret reference: {0}")]
    InvalidRef(String),
    /// The backend cannot be used on this system (no keychain, no D-Bus, ...).
    #[error("secret store unavailable: {0}")]
    Unavailable(String),
    /// Decryption failed: wrong passphrase/key, or the vault was tampered with.
    #[error("vault could not be decrypted (wrong key or tampered file)")]
    Decrypt,
    /// The vault file is malformed.
    #[error("vault file is corrupt: {0}")]
    Corrupt(String),
    /// The vault was created with another key source (passphrase vs key file).
    #[error("vault key source mismatch: {0}")]
    KeySourceMismatch(String),
    /// A key file is readable by other users.
    #[error("insecure permissions on {0} (must be 0600)")]
    InsecurePermissions(String),
    /// The store does not support writes.
    #[error("secret store is read-only")]
    ReadOnly,
    /// File system error.
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    /// Other backend failure (message never contains secret values).
    #[error("secret backend error: {0}")]
    Backend(String),
}

/// Result type of this crate.
pub type Result<T, E = SecretError> = std::result::Result<T, E>;

/// Where a secret lives: keychain service + account, e.g. `io.dint.voice` / `llm.openai`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct SecretRef {
    /// Keychain service, normally [`SERVICE`] or [`DEV_SERVICE`].
    pub service: String,
    /// Account / key name, e.g. `llm.openai` or `plugin/<id>/<field>`.
    pub account: String,
}

impl SecretRef {
    /// Reference with an explicit service.
    pub fn new(service: impl Into<String>, account: impl Into<String>) -> Self {
        Self { service: service.into(), account: account.into() }
    }

    /// Reference under the app's release service [`SERVICE`].
    pub fn app(account: impl Into<String>) -> Self {
        Self::new(SERVICE, account)
    }

    /// Reject empty parts and control characters.
    pub fn validate(&self) -> Result<()> {
        for (what, value) in [("service", &self.service), ("account", &self.account)] {
            if value.trim().is_empty() {
                return Err(SecretError::InvalidRef(format!("empty {what}")));
            }
            if value.chars().any(char::is_control) {
                return Err(SecretError::InvalidRef(format!("control character in {what}")));
            }
        }
        Ok(())
    }
}

impl fmt::Display for SecretRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.service, self.account)
    }
}

/// A secret value in memory. Zeroized on drop; `Debug` and `Display` print `***`.
///
/// Call [`SecretString::expose`] only at the point of use (e.g. building an HTTP header).
#[derive(Clone, Default)]
pub struct SecretString(String);

impl SecretString {
    /// Wrap a value (takes ownership, so no unzeroized copy is left behind).
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// The secret value. Do not log or store the result.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Whether the value is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for SecretString {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl PartialEq for SecretString {
    /// Length-independent-time comparison of the bytes (best effort).
    fn eq(&self, other: &Self) -> bool {
        let (a, b) = (self.0.as_bytes(), other.0.as_bytes());
        a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
    }
}

impl Eq for SecretString {}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Which kind of store is active (shown in Settings → About).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    /// OS keychain.
    Keychain,
    /// Encrypted file vault.
    FileVault,
    /// Environment variables (read-only).
    Env,
    /// In-memory (tests).
    Memory,
}

impl Backend {
    /// Human-readable label, platform-specific for the keychain.
    pub fn label(self) -> &'static str {
        match self {
            Backend::Keychain if cfg!(target_os = "macos") => "macOS Keychain",
            Backend::Keychain if cfg!(windows) => "Windows Credential Manager",
            Backend::Keychain => "Secret Service",
            Backend::FileVault => "Encrypted file",
            Backend::Env => "Environment variables",
            Backend::Memory => "In memory",
        }
    }
}

/// Storage for secrets. Implementations never log values.
pub trait SecretStore: Send + Sync {
    /// The value, or `None` if no secret is stored under `secret`.
    fn get(&self, secret: &SecretRef) -> Result<Option<SecretString>>;
    /// Store or replace the value.
    fn set(&self, secret: &SecretRef, value: &SecretString) -> Result<()>;
    /// Remove the value; returns whether something was deleted.
    fn delete(&self, secret: &SecretRef) -> Result<bool>;
    /// Kind of store.
    fn backend(&self) -> Backend;

    /// Whether a value exists (for UI "key is set" indicators; no value leaves the store).
    fn exists(&self, secret: &SecretRef) -> Result<bool> {
        Ok(self.get(secret)?.is_some())
    }
}

/// In-memory store for tests.
#[derive(Default)]
pub struct MemoryStore {
    values: Mutex<HashMap<SecretRef, SecretString>>,
}

impl fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryStore").field("len", &self.lock().len()).finish()
    }
}

impl MemoryStore {
    /// Empty store.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<SecretRef, SecretString>> {
        self.values.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl SecretStore for MemoryStore {
    fn get(&self, secret: &SecretRef) -> Result<Option<SecretString>> {
        secret.validate()?;
        Ok(self.lock().get(secret).cloned())
    }

    fn set(&self, secret: &SecretRef, value: &SecretString) -> Result<()> {
        secret.validate()?;
        self.lock().insert(secret.clone(), value.clone());
        Ok(())
    }

    fn delete(&self, secret: &SecretRef) -> Result<bool> {
        secret.validate()?;
        Ok(self.lock().remove(secret).is_some())
    }

    fn backend(&self) -> Backend {
        Backend::Memory
    }
}

/// Read-only store over environment variables, for the server and CI.
///
/// The variable name is `prefix` + the account upper-cased with every
/// non-alphanumeric character replaced by `_`; the service is ignored.
/// Example: `llm.openai` → `DINT_SECRET_LLM_OPENAI`.
#[derive(Debug, Clone)]
pub struct EnvStore {
    prefix: String,
}

impl Default for EnvStore {
    fn default() -> Self {
        Self::new("DINT_SECRET_")
    }
}

impl EnvStore {
    /// Store with a custom variable prefix.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self { prefix: prefix.into() }
    }

    /// Environment variable name for `secret`.
    pub fn var_name(&self, secret: &SecretRef) -> String {
        let suffix: String = secret
            .account
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' })
            .collect();
        format!("{}{suffix}", self.prefix)
    }
}

impl SecretStore for EnvStore {
    fn get(&self, secret: &SecretRef) -> Result<Option<SecretString>> {
        secret.validate()?;
        Ok(std::env::var(self.var_name(secret)).ok().filter(|v| !v.is_empty()).map(SecretString::new))
    }

    fn set(&self, _: &SecretRef, _: &SecretString) -> Result<()> {
        Err(SecretError::ReadOnly)
    }

    fn delete(&self, _: &SecretRef) -> Result<bool> {
        Err(SecretError::ReadOnly)
    }

    fn backend(&self) -> Backend {
        Backend::Env
    }
}

/// Read the vault passphrase from [`PASSPHRASE_FILE_ENV`] or systemd credentials.
/// Trailing newlines are stripped. `Ok(None)` when neither is configured.
pub fn passphrase_from_env() -> Result<Option<SecretString>> {
    let path = match std::env::var_os(PASSPHRASE_FILE_ENV) {
        Some(p) => Some(std::path::PathBuf::from(p)),
        None => std::env::var_os("CREDENTIALS_DIRECTORY")
            .map(|dir| Path::new(&dir).join(SYSTEMD_CREDENTIAL))
            .filter(|p| p.is_file()),
    };
    let Some(path) = path else { return Ok(None) };
    let mut raw = std::fs::read_to_string(&path)?;
    let trimmed = SecretString::from(raw.trim_end_matches(['\r', '\n']));
    raw.zeroize();
    if trimmed.is_empty() {
        return Err(SecretError::Backend(format!("passphrase file {} is empty", path.display())));
    }
    Ok(Some(trimmed))
}

/// Open the default store for the app.
///
/// 1. The OS keychain, if it answers a probe (unless [`BACKEND_ENV`]`=file`).
/// 2. Otherwise a [`FileVault`] at `data_dir/`[`VAULT_FILE`], keyed by the passphrase
///    from [`passphrase_from_env`] if configured, else by a random key file
///    `data_dir/`[`VAULT_KEY_FILE`] (0600) created on first use.
///
/// Fails only when the vault cannot be opened (wrong passphrase, tampering, I/O).
pub fn open_default(data_dir: &Path) -> Result<Box<dyn SecretStore>> {
    let forced = std::env::var(BACKEND_ENV).ok();
    let keychain_ok = match forced.as_deref() {
        Some("file") => false,
        Some("keychain") => true,
        _ => KeychainStore::is_available(),
    };
    open_with(data_dir, keychain_ok, passphrase_from_env()?)
}

fn open_with(
    data_dir: &Path,
    keychain: bool,
    passphrase: Option<SecretString>,
) -> Result<Box<dyn SecretStore>> {
    if keychain {
        return Ok(Box::new(KeychainStore::new()));
    }
    let vault = data_dir.join(VAULT_FILE);
    let source = match passphrase {
        Some(passphrase) => VaultKeySource::Passphrase(passphrase),
        None => VaultKeySource::KeyFile(data_dir.join(VAULT_KEY_FILE)),
    };
    tracing::info!(path = %vault.display(), "OS keychain unavailable; using encrypted file vault");
    Ok(Box::new(FileVault::open(vault, source)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_and_display_never_leak() {
        let secret = SecretString::from("sk-live-canary-123");
        assert_eq!(format!("{secret:?}"), "***");
        assert_eq!(format!("{secret}"), "***");
        assert_eq!(format!("{:?}", Some(secret.clone())), "Some(***)");
        assert_eq!(secret.expose(), "sk-live-canary-123");
        let store = MemoryStore::new();
        store.set(&SecretRef::app("llm.openai"), &secret).unwrap();
        assert!(!format!("{store:?}").contains("canary"));
        let err = SecretError::Decrypt;
        assert!(!format!("{err:?} {err}").contains("canary"));
    }

    #[test]
    fn secret_equality() {
        assert_eq!(SecretString::from("a"), SecretString::from("a"));
        assert_ne!(SecretString::from("a"), SecretString::from("b"));
        assert_ne!(SecretString::from("a"), SecretString::from("aa"));
    }

    #[test]
    fn memory_store_round_trip() {
        let store = MemoryStore::new();
        let r = SecretRef::app("llm.openai");
        assert_eq!(store.get(&r).unwrap(), None);
        assert!(!store.exists(&r).unwrap());
        store.set(&r, &"one".into()).unwrap();
        store.set(&r, &"two".into()).unwrap();
        assert_eq!(store.get(&r).unwrap().unwrap().expose(), "two");
        assert!(store.get(&SecretRef::new(DEV_SERVICE, "llm.openai")).unwrap().is_none());
        assert!(store.delete(&r).unwrap());
        assert!(!store.delete(&r).unwrap());
        assert_eq!(store.backend(), Backend::Memory);
    }

    #[test]
    fn invalid_refs_are_rejected() {
        let store = MemoryStore::new();
        for bad in [SecretRef::new("", "a"), SecretRef::new("s", " "), SecretRef::new("s", "a\nb")] {
            assert!(matches!(store.set(&bad, &"x".into()), Err(SecretError::InvalidRef(_))));
        }
        assert_eq!(SecretRef::app("llm.openai").to_string(), "io.dint.voice/llm.openai");
    }

    #[test]
    fn env_store_names_and_read_only() {
        let store = EnvStore::new("DINT_TEST_SECRET_");
        let r = SecretRef::app("llm.open-ai/key");
        assert_eq!(store.var_name(&r), "DINT_TEST_SECRET_LLM_OPEN_AI_KEY");
        assert!(store.get(&r).unwrap().is_none());
        assert!(matches!(store.set(&r, &"x".into()), Err(SecretError::ReadOnly)));
        assert!(matches!(store.delete(&r), Err(SecretError::ReadOnly)));
    }

    #[test]
    fn fallback_uses_key_file_vault() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_with(dir.path(), false, None).unwrap();
        assert_eq!(store.backend(), Backend::FileVault);
        store.set(&SecretRef::app("llm.openai"), &"sk-1".into()).unwrap();
        assert!(dir.path().join(VAULT_FILE).is_file());
        assert!(dir.path().join(VAULT_KEY_FILE).is_file());
        let again = open_with(dir.path(), false, None).unwrap();
        assert_eq!(again.get(&SecretRef::app("llm.openai")).unwrap().unwrap().expose(), "sk-1");
    }

    #[test]
    fn fallback_uses_passphrase_when_given() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_with(dir.path(), false, Some("correct horse".into())).unwrap();
        store.set(&SecretRef::app("a"), &"v".into()).unwrap();
        assert!(!dir.path().join(VAULT_KEY_FILE).exists());
        assert!(matches!(open_with(dir.path(), false, Some("wrong".into())), Err(SecretError::Decrypt)));
        // A passphrase vault is never silently reopened with a key file.
        assert!(matches!(open_with(dir.path(), false, None), Err(SecretError::KeySourceMismatch(_))));
    }

    #[test]
    fn keychain_choice_returns_keychain_store() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(open_with(dir.path(), true, None).unwrap().backend(), Backend::Keychain);
        assert!(!dir.path().join(VAULT_FILE).exists());
    }
}
