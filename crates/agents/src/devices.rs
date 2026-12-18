//! Paired devices: each phone gets its own random token; only its SHA-256 is stored, so the
//! file leaks nothing usable. Revoking a device deletes its entry.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// A paired device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub name: String,
    /// Lower-case hex SHA-256 of the token.
    pub token_sha256: String,
    pub created_ms: u64,
}

/// The device list, stored as JSON (owner-only on Unix).
#[derive(Debug)]
pub struct Devices {
    path: PathBuf,
    list: Vec<Device>,
    /// Modification time + size of the file when it was read (to notice `pair` / `revoke`).
    stamp: Option<(std::time::SystemTime, u64)>,
}

fn stamp(path: &Path) -> Option<(std::time::SystemTime, u64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 of a token, hex.
pub fn token_hash(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

/// Compares in constant time (same length inputs).
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A new random token: 32 bytes, hex.
pub fn new_token() -> Result<String, String> {
    let mut buf = [0u8; 32];
    getrandom::fill(&mut buf).map_err(|e| format!("no randomness: {e}"))?;
    Ok(hex(&buf))
}

impl Devices {
    /// Loads the list (missing file = empty).
    pub fn load(path: &Path) -> Result<Self, String> {
        let list = match std::fs::read_to_string(path) {
            Ok(t) => serde_json::from_str(&t).map_err(|e| format!("bad {}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        Ok(Self { path: path.to_path_buf(), list, stamp: stamp(path) })
    }

    /// Reads the file again when another process changed it (`dint-agents pair` / `revoke` while
    /// `serve` runs). A file that cannot be read means no devices: fail closed.
    pub fn refresh(&mut self) {
        let now = stamp(&self.path);
        if now == self.stamp {
            return;
        }
        match Devices::load(&self.path) {
            Ok(d) => *self = d,
            Err(e) => {
                tracing::warn!(error = %e, "devices.json unreadable; refusing all devices");
                self.list.clear();
                self.stamp = now;
            }
        }
    }

    /// The devices.
    pub fn list(&self) -> &[Device] {
        &self.list
    }

    /// Pairs a device and returns its token (shown once). Replaces a device with the same name.
    pub fn pair(&mut self, name: &str, now_ms: u64) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() || name.len() > 64 || name.chars().any(char::is_control) {
            return Err("device name must be 1-64 printable characters".into());
        }
        let token = new_token()?;
        self.list.retain(|d| d.name != name);
        self.list.push(Device { name: name.into(), token_sha256: token_hash(&token), created_ms: now_ms });
        self.save()?;
        Ok(token)
    }

    /// Removes a device; `false` when there was none with that name.
    pub fn revoke(&mut self, name: &str) -> Result<bool, String> {
        let before = self.list.len();
        self.list.retain(|d| d.name != name);
        if self.list.len() == before {
            return Ok(false);
        }
        self.save()?;
        Ok(true)
    }

    /// The device a token belongs to.
    pub fn check(&self, token: &str) -> Option<&Device> {
        let h = token_hash(token);
        // check all entries so timing does not depend on the position
        let mut found = None;
        for d in &self.list {
            if same(&d.token_sha256, &h) && found.is_none() {
                found = Some(d);
            }
        }
        found
    }

    fn save(&self) -> Result<(), String> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(&self.list).map_err(|e| e.to_string())?;
        {
            use std::io::Write;
            let mut o = std::fs::OpenOptions::new();
            o.create(true).write(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                o.mode(0o600);
            }
            let mut f = o.open(&tmp).map_err(|e| e.to_string())?;
            f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
            f.sync_all().map_err(|e| e.to_string())?;
        }
        std::fs::rename(&tmp, &self.path).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pair_check_revoke() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let mut d = Devices::load(&path).unwrap();
        let t1 = d.pair("phone", 1).unwrap();
        let t2 = d.pair("tablet", 2).unwrap();
        assert_eq!(t1.len(), 64);
        assert_ne!(t1, t2);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&t1), "only the hash is stored");

        let d = Devices::load(&path).unwrap();
        assert_eq!(d.check(&t1).unwrap().name, "phone");
        assert!(d.check("wrong").is_none());

        let mut d = d;
        let t3 = d.pair("phone", 3).unwrap();
        assert!(d.check(&t1).is_none(), "re-pairing replaces the old token");
        assert!(d.check(&t3).is_some());
        assert!(d.revoke("tablet").unwrap());
        assert!(!d.revoke("tablet").unwrap());
        assert!(Devices::load(&path).unwrap().check(&t2).is_none());
        assert!(d.pair("", 4).is_err());

        // a running server notices pair / revoke done by another process
        let mut serving = Devices::load(&path).unwrap();
        let mut other = Devices::load(&path).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        other.revoke("phone").unwrap();
        assert!(serving.check(&t3).is_some(), "not reloaded yet");
        serving.refresh();
        assert!(serving.check(&t3).is_none(), "revoked without a restart");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
}
