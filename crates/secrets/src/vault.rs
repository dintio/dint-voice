//! Encrypted file vault (fallback when no OS keychain is available).
//!
//! File format (JSON, version 1):
//!
//! ```json
//! { "version": 1,
//!   "kdf": { "type": "argon2id", "m_cost": 19456, "t_cost": 2, "p_cost": 1, "salt": "<hex>" }
//!          | { "type": "key_file" },
//!   "nonce": "<hex, 24 bytes>",
//!   "ciphertext": "<hex>" }
//! ```
//!
//! The ciphertext is XChaCha20-Poly1305 over a JSON list of entries; the
//! serialized `version` + `kdf` header is the associated data, so changing KDF
//! parameters or the key source is detected as tampering. Every write uses a
//! fresh random nonce and is atomic (temp file + rename) with 0600 permissions.
//!
//! The vault is meant for one process; concurrent writers would overwrite each other.

use std::collections::HashMap;
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::{Backend, Result, SecretError, SecretRef, SecretStore, SecretString};

const VERSION: u32 = 1;
const KEY_LEN: usize = 32;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;

/// Argon2id cost parameters for passphrase vaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    /// Memory in KiB.
    pub m_cost: u32,
    /// Iterations.
    pub t_cost: u32,
    /// Parallelism.
    pub p_cost: u32,
}

impl Default for KdfParams {
    /// OWASP-recommended argon2id minimum (19 MiB, 2 iterations, 1 lane).
    fn default() -> Self {
        Self {
            m_cost: argon2::Params::DEFAULT_M_COST,
            t_cost: argon2::Params::DEFAULT_T_COST,
            p_cost: argon2::Params::DEFAULT_P_COST,
        }
    }
}

/// How the vault key is obtained.
pub enum VaultKeySource {
    /// Derived with argon2id from a passphrase (salt stored in the vault header).
    Passphrase(SecretString),
    /// 32 random bytes in a file with 0600 permissions, created if missing.
    KeyFile(PathBuf),
}

impl fmt::Debug for VaultKeySource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Passphrase(_) => f.write_str("Passphrase(***)"),
            Self::KeyFile(p) => f.debug_tuple("KeyFile").field(p).finish(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Kdf {
    Argon2id {
        #[serde(flatten)]
        params: KdfParams,
        salt: String,
    },
    KeyFile,
}

#[derive(Serialize)]
struct Header<'a> {
    version: u32,
    kdf: &'a Kdf,
}

#[derive(Serialize, Deserialize)]
struct VaultFile {
    version: u32,
    kdf: Kdf,
    nonce: String,
    ciphertext: String,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    service: String,
    account: String,
    value: String,
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}

struct State {
    values: HashMap<SecretRef, SecretString>,
}

/// XChaCha20-Poly1305 encrypted secrets file.
pub struct FileVault {
    path: PathBuf,
    kdf: Kdf,
    key: Zeroizing<[u8; KEY_LEN]>,
    state: Mutex<State>,
}

impl fmt::Debug for FileVault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileVault")
            .field("path", &self.path)
            .field("kdf", &self.kdf_kind())
            .finish_non_exhaustive()
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str, what: &str) -> Result<Vec<u8>> {
    let corrupt = || SecretError::Corrupt(format!("invalid hex in {what}"));
    if !s.len().is_multiple_of(2) {
        return Err(corrupt());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| s.get(i..i + 2).and_then(|b| u8::from_str_radix(b, 16).ok()).ok_or_else(corrupt))
        .collect()
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf)
        .map_err(|e| SecretError::Backend(format!("OS random generator failed: {e}")))?;
    Ok(buf)
}

fn derive(passphrase: &SecretString, params: KdfParams, salt: &[u8]) -> Result<Zeroizing<[u8; KEY_LEN]>> {
    let params = argon2::Params::new(params.m_cost, params.t_cost, params.p_cost, Some(KEY_LEN))
        .map_err(|e| SecretError::Corrupt(format!("argon2 parameters: {e}")))?;
    let argon = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    argon
        .hash_password_into(passphrase.expose().as_bytes(), salt, key.as_mut())
        .map_err(|e| SecretError::Backend(format!("argon2: {e}")))?;
    Ok(key)
}

/// Write `data` to `path` with 0600 permissions, atomically (temp file + rename).
fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut file = open_private(&tmp, true)?;
        file.write_all(data)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn open_private(path: &Path, truncate: bool) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true);
    if truncate {
        options.create(true).truncate(true);
    } else {
        options.create_new(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

/// Fail if a key file is accessible by group or others (Unix only).
fn check_private(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(path)?.permissions().mode() & 0o077 != 0 {
            return Err(SecretError::InsecurePermissions(path.display().to_string()));
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn load_or_create_key_file(path: &Path) -> Result<Zeroizing<[u8; KEY_LEN]>> {
    match std::fs::read(path) {
        Ok(mut bytes) => {
            check_private(path)?;
            let result = <[u8; KEY_LEN]>::try_from(bytes.as_slice()).map(Zeroizing::new).map_err(|_| {
                SecretError::Corrupt(format!("key file {} must hold {KEY_LEN} bytes", path.display()))
            });
            bytes.zeroize();
            result
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let key = Zeroizing::new(random::<KEY_LEN>()?);
            if let Some(dir) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir)?;
            }
            let mut file = open_private(path, false)?;
            file.write_all(key.as_ref())?;
            file.sync_all()?;
            Ok(key)
        }
        Err(err) => Err(err.into()),
    }
}

impl FileVault {
    /// Open (or create) the vault at `path` with default argon2 parameters.
    ///
    /// Fails with [`SecretError::Decrypt`] for a wrong key or a tampered file, and
    /// [`SecretError::KeySourceMismatch`] if the vault uses another key source.
    pub fn open(path: impl Into<PathBuf>, source: VaultKeySource) -> Result<Self> {
        Self::open_with_params(path, source, KdfParams::default())
    }

    /// Like [`FileVault::open`], with explicit argon2 parameters for *new* vaults
    /// (existing vaults use the parameters stored in their header).
    pub fn open_with_params(
        path: impl Into<PathBuf>,
        source: VaultKeySource,
        params: KdfParams,
    ) -> Result<Self> {
        let path = path.into();
        let existing = match std::fs::read(&path) {
            Ok(raw) => Some(
                serde_json::from_slice::<VaultFile>(&raw).map_err(|e| SecretError::Corrupt(e.to_string()))?,
            ),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => return Err(err.into()),
        };
        if let Some(file) = &existing
            && file.version != VERSION
        {
            return Err(SecretError::Corrupt(format!("unsupported vault version {}", file.version)));
        }

        let (kdf, key) = match (source, existing.as_ref().map(|f| &f.kdf)) {
            (VaultKeySource::Passphrase(pass), Some(kdf @ Kdf::Argon2id { params, salt })) => {
                let key = derive(&pass, *params, &unhex(salt, "salt")?)?;
                (kdf.clone(), key)
            }
            (VaultKeySource::Passphrase(pass), None) => {
                let salt = random::<SALT_LEN>()?;
                let key = derive(&pass, params, &salt)?;
                (Kdf::Argon2id { params, salt: hex(&salt) }, key)
            }
            (VaultKeySource::KeyFile(key_path), Some(Kdf::KeyFile) | None) => {
                if existing.is_some() && !key_path.exists() {
                    return Err(SecretError::Unavailable(format!(
                        "vault exists but key file {} is missing",
                        key_path.display()
                    )));
                }
                (Kdf::KeyFile, load_or_create_key_file(&key_path)?)
            }
            (VaultKeySource::Passphrase(_), Some(Kdf::KeyFile)) => {
                return Err(SecretError::KeySourceMismatch("vault uses a key file, got a passphrase".into()));
            }
            (VaultKeySource::KeyFile(_), Some(Kdf::Argon2id { .. })) => {
                return Err(SecretError::KeySourceMismatch("vault uses a passphrase, got a key file".into()));
            }
        };

        let vault = Self { path, kdf, key, state: Mutex::new(State { values: HashMap::new() }) };
        match existing {
            Some(file) => {
                let values = vault.decrypt(&file)?;
                vault.lock().values = values;
            }
            None => vault.persist(&HashMap::new())?,
        }
        Ok(vault)
    }

    /// Path of the vault file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `"argon2id"` or `"key_file"`.
    pub fn kdf_kind(&self) -> &'static str {
        match self.kdf {
            Kdf::Argon2id { .. } => "argon2id",
            Kdf::KeyFile => "key_file",
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn cipher(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new(&(*self.key).into())
    }

    fn aad(kdf: &Kdf) -> Result<Vec<u8>> {
        serde_json::to_vec(&Header { version: VERSION, kdf }).map_err(|e| SecretError::Backend(e.to_string()))
    }

    fn decrypt(&self, file: &VaultFile) -> Result<HashMap<SecretRef, SecretString>> {
        let nonce: [u8; NONCE_LEN] = unhex(&file.nonce, "nonce")?
            .try_into()
            .map_err(|_| SecretError::Corrupt("nonce must be 24 bytes".into()))?;
        let ciphertext = unhex(&file.ciphertext, "ciphertext")?;
        let aad = Self::aad(&file.kdf)?;
        let plaintext = Zeroizing::new(
            self.cipher()
                .decrypt(&XNonce::from(nonce), Payload { msg: &ciphertext, aad: &aad })
                .map_err(|_| SecretError::Decrypt)?,
        );
        let entries: Vec<Entry> = serde_json::from_slice(&plaintext)
            .map_err(|_| SecretError::Corrupt("invalid vault payload".into()))?;
        Ok(entries
            .into_iter()
            .map(|mut e| {
                let value = SecretString::new(std::mem::take(&mut e.value));
                (SecretRef::new(std::mem::take(&mut e.service), std::mem::take(&mut e.account)), value)
            })
            .collect())
    }

    fn persist(&self, values: &HashMap<SecretRef, SecretString>) -> Result<()> {
        let mut entries: Vec<Entry> = values
            .iter()
            .map(|(r, v)| Entry {
                service: r.service.clone(),
                account: r.account.clone(),
                value: v.expose().to_owned(),
            })
            .collect();
        entries.sort_by(|a, b| (&a.service, &a.account).cmp(&(&b.service, &b.account)));
        let plaintext =
            Zeroizing::new(serde_json::to_vec(&entries).map_err(|e| SecretError::Backend(e.to_string()))?);
        drop(entries);
        let nonce = random::<NONCE_LEN>()?;
        let aad = Self::aad(&self.kdf)?;
        let ciphertext = self
            .cipher()
            .encrypt(&XNonce::from(nonce), Payload { msg: &plaintext, aad: &aad })
            .map_err(|_| SecretError::Backend("encryption failed".into()))?;
        let file = VaultFile {
            version: VERSION,
            kdf: self.kdf.clone(),
            nonce: hex(&nonce),
            ciphertext: hex(&ciphertext),
        };
        let json = serde_json::to_vec_pretty(&file).map_err(|e| SecretError::Backend(e.to_string()))?;
        write_private(&self.path, &json)
    }
}

impl SecretStore for FileVault {
    fn get(&self, secret: &SecretRef) -> Result<Option<SecretString>> {
        secret.validate()?;
        Ok(self.lock().values.get(secret).cloned())
    }

    fn set(&self, secret: &SecretRef, value: &SecretString) -> Result<()> {
        secret.validate()?;
        let mut state = self.lock();
        let mut next = state.values.clone();
        next.insert(secret.clone(), value.clone());
        self.persist(&next)?;
        state.values = next;
        Ok(())
    }

    fn delete(&self, secret: &SecretRef) -> Result<bool> {
        secret.validate()?;
        let mut state = self.lock();
        if !state.values.contains_key(secret) {
            return Ok(false);
        }
        let mut next = state.values.clone();
        next.remove(secret);
        self.persist(&next)?;
        state.values = next;
        Ok(true)
    }

    fn backend(&self) -> Backend {
        Backend::FileVault
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cheap argon2 parameters so tests stay fast.
    const FAST: KdfParams = KdfParams { m_cost: 64, t_cost: 1, p_cost: 1 };

    fn pass(p: &str) -> VaultKeySource {
        VaultKeySource::Passphrase(p.into())
    }

    fn openai() -> SecretRef {
        SecretRef::app("llm.openai")
    }

    #[test]
    fn passphrase_round_trip_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets.vault");
        let vault = FileVault::open_with_params(&path, pass("hunter2"), FAST).unwrap();
        assert_eq!(vault.kdf_kind(), "argon2id");
        vault.set(&openai(), &"sk-canary-1".into()).unwrap();
        vault.set(&SecretRef::app("llm.anthropic"), &"sk-ant-2".into()).unwrap();
        assert!(vault.delete(&SecretRef::app("llm.anthropic")).unwrap());
        assert!(!vault.delete(&SecretRef::app("llm.anthropic")).unwrap());

        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("sk-canary") && !raw.contains("llm.openai"));

        let again = FileVault::open(&path, pass("hunter2")).unwrap();
        assert_eq!(again.get(&openai()).unwrap().unwrap().expose(), "sk-canary-1");
        assert_eq!(again.get(&SecretRef::app("llm.anthropic")).unwrap(), None);
    }

    #[test]
    fn key_file_round_trip_and_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let (path, key) = (dir.path().join("v"), dir.path().join("k"));
        let vault = FileVault::open(&path, VaultKeySource::KeyFile(key.clone())).unwrap();
        vault.set(&openai(), &"sk-1".into()).unwrap();
        assert_eq!(std::fs::read(&key).unwrap().len(), KEY_LEN);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in [&path, &key] {
                assert_eq!(std::fs::metadata(p).unwrap().permissions().mode() & 0o777, 0o600, "{p:?}");
            }
        }
        let again = FileVault::open(&path, VaultKeySource::KeyFile(key)).unwrap();
        assert_eq!(again.get(&openai()).unwrap().unwrap().expose(), "sk-1");
    }

    #[test]
    fn wrong_passphrase_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v");
        FileVault::open_with_params(&path, pass("right"), FAST).unwrap().set(&openai(), &"x".into()).unwrap();
        assert!(matches!(FileVault::open(&path, pass("wrong")), Err(SecretError::Decrypt)));
    }

    #[test]
    fn wrong_key_file_fails() {
        let dir = tempfile::tempdir().unwrap();
        let (path, key) = (dir.path().join("v"), dir.path().join("k"));
        FileVault::open(&path, VaultKeySource::KeyFile(key.clone()))
            .unwrap()
            .set(&openai(), &"x".into())
            .unwrap();
        std::fs::remove_file(&key).unwrap();
        let other = dir.path().join("other");
        load_or_create_key_file(&other).unwrap();
        assert!(matches!(FileVault::open(&path, VaultKeySource::KeyFile(other)), Err(SecretError::Decrypt)));
        // Missing key file for an existing vault: refuse instead of generating a new key.
        assert!(matches!(
            FileVault::open(&path, VaultKeySource::KeyFile(key)),
            Err(SecretError::Unavailable(_))
        ));
    }

    fn edit(path: &Path, f: impl FnOnce(&mut VaultFile)) {
        let mut file: VaultFile = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        f(&mut file);
        std::fs::write(path, serde_json::to_vec(&file).unwrap()).unwrap();
    }

    #[test]
    fn tampering_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v");
        FileVault::open_with_params(&path, pass("p"), FAST)
            .unwrap()
            .set(&openai(), &"secret".into())
            .unwrap();
        let pristine = std::fs::read(&path).unwrap();

        let flip = |s: &mut String, i: usize| {
            let mut bytes = unhex(s, "t").unwrap();
            bytes[i] ^= 0x01;
            *s = hex(&bytes);
        };
        edit(&path, |f| flip(&mut f.ciphertext, 0));
        assert!(matches!(FileVault::open(&path, pass("p")), Err(SecretError::Decrypt)));

        std::fs::write(&path, &pristine).unwrap();
        edit(&path, |f| {
            let n = unhex(&f.ciphertext, "t").unwrap().len();
            flip(&mut f.ciphertext, n - 1)
        });
        assert!(matches!(FileVault::open(&path, pass("p")), Err(SecretError::Decrypt)));

        std::fs::write(&path, &pristine).unwrap();
        edit(&path, |f| flip(&mut f.nonce, 3));
        assert!(matches!(FileVault::open(&path, pass("p")), Err(SecretError::Decrypt)));

        // Truncated ciphertext (tag cut short).
        std::fs::write(&path, &pristine).unwrap();
        edit(&path, |f| f.ciphertext.truncate(f.ciphertext.len() - 2));
        assert!(matches!(FileVault::open(&path, pass("p")), Err(SecretError::Decrypt)));

        std::fs::write(&path, b"{not json").unwrap();
        assert!(matches!(FileVault::open(&path, pass("p")), Err(SecretError::Corrupt(_))));

        std::fs::write(&path, &pristine).unwrap();
        assert_eq!(
            FileVault::open(&path, pass("p")).unwrap().get(&openai()).unwrap().unwrap().expose(),
            "secret"
        );
    }

    #[test]
    fn header_is_authenticated() {
        // Same key, different header: AAD mismatch must fail decryption.
        let dir = tempfile::tempdir().unwrap();
        let (path, key) = (dir.path().join("v"), dir.path().join("k"));
        FileVault::open(&path, VaultKeySource::KeyFile(key.clone()))
            .unwrap()
            .set(&openai(), &"s".into())
            .unwrap();
        let file: VaultFile = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let vault = FileVault::open(&path, VaultKeySource::KeyFile(key)).unwrap();
        let forged =
            VaultFile { version: VERSION, kdf: Kdf::Argon2id { params: FAST, salt: hex(&[0; 16]) }, ..file };
        assert!(matches!(vault.decrypt(&forged), Err(SecretError::Decrypt)));
    }

    #[test]
    fn key_source_mismatch_and_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v");
        FileVault::open(&path, VaultKeySource::KeyFile(dir.path().join("k"))).unwrap();
        assert!(matches!(FileVault::open(&path, pass("p")), Err(SecretError::KeySourceMismatch(_))));
        edit(&path, |f| f.version = 99);
        assert!(matches!(
            FileVault::open(&path, VaultKeySource::KeyFile(dir.path().join("k"))),
            Err(SecretError::Corrupt(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn world_readable_key_file_is_rejected() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("k");
        load_or_create_key_file(&key).unwrap();
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(load_or_create_key_file(&key), Err(SecretError::InsecurePermissions(_))));
    }

    #[test]
    fn debug_never_leaks() {
        let dir = tempfile::tempdir().unwrap();
        let source = pass("my-passphrase");
        assert!(!format!("{source:?}").contains("my-passphrase"));
        let vault = FileVault::open_with_params(dir.path().join("v"), source, FAST).unwrap();
        vault.set(&openai(), &"sk-canary".into()).unwrap();
        let rendered = format!("{vault:?} {:?}", vault.get(&openai()).unwrap());
        assert!(!rendered.contains("sk-canary") && !rendered.contains("my-passphrase"));
    }

    #[test]
    fn hex_round_trip() {
        assert_eq!(unhex(&hex(&[0, 15, 255]), "t").unwrap(), vec![0, 15, 255]);
        assert!(unhex("abc", "t").is_err());
        assert!(unhex("zz", "t").is_err());
    }
}
