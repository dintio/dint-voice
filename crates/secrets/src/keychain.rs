//! OS keychain backend via the `keyring` crate (v3).
//!
//! macOS: Keychain (`apple-native`), Windows: Credential Manager (`windows-native`),
//! Linux: Secret Service over D-Bus (`sync-secret-service`). On other targets the
//! store reports [`SecretError::Unavailable`].

use crate::{Backend, Result, SecretError, SecretRef, SecretStore, SecretString};

/// Secret store backed by the OS keychain. Stateless; each call talks to the OS.
#[derive(Debug, Clone, Copy, Default)]
pub struct KeychainStore;

impl KeychainStore {
    /// Handle to the OS keychain (no I/O yet).
    pub fn new() -> Self {
        Self
    }

    /// Probe whether the keychain answers (a lookup of a non-existent item).
    /// On Linux this fails without a D-Bus session or Secret Service provider.
    pub fn is_available() -> bool {
        match Self.get(&SecretRef::app("dint.probe")) {
            Ok(_) => true,
            Err(err) => {
                tracing::info!(%err, "OS keychain unavailable");
                false
            }
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
mod imp {
    use super::*;
    use keyring::{Entry, Error};

    fn map(err: Error) -> SecretError {
        match err {
            Error::NoStorageAccess(e) => SecretError::Unavailable(e.to_string()),
            Error::PlatformFailure(e) => SecretError::Backend(e.to_string()),
            // Never include `BadEncoding` bytes or `Ambiguous` credentials in messages.
            Error::BadEncoding(_) => SecretError::Backend("stored secret is not valid UTF-8".into()),
            Error::Ambiguous(_) => SecretError::Backend("multiple keychain items match".into()),
            other => SecretError::Backend(other.to_string()),
        }
    }

    fn entry(secret: &SecretRef) -> Result<Entry> {
        secret.validate()?;
        Entry::new(&secret.service, &secret.account).map_err(map)
    }

    pub(super) fn get(secret: &SecretRef) -> Result<Option<SecretString>> {
        match entry(secret)?.get_password() {
            Ok(value) => Ok(Some(SecretString::new(value))),
            Err(Error::NoEntry) => Ok(None),
            Err(err) => Err(map(err)),
        }
    }

    pub(super) fn set(secret: &SecretRef, value: &SecretString) -> Result<()> {
        entry(secret)?.set_password(value.expose()).map_err(map)
    }

    pub(super) fn delete(secret: &SecretRef) -> Result<bool> {
        match entry(secret)?.delete_credential() {
            Ok(()) => Ok(true),
            Err(Error::NoEntry) => Ok(false),
            Err(err) => Err(map(err)),
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
mod imp {
    use super::*;

    fn unavailable() -> SecretError {
        SecretError::Unavailable("no OS keychain support on this platform".into())
    }

    pub(super) fn get(_: &SecretRef) -> Result<Option<SecretString>> {
        Err(unavailable())
    }

    pub(super) fn set(_: &SecretRef, _: &SecretString) -> Result<()> {
        Err(unavailable())
    }

    pub(super) fn delete(_: &SecretRef) -> Result<bool> {
        Err(unavailable())
    }
}

impl SecretStore for KeychainStore {
    fn get(&self, secret: &SecretRef) -> Result<Option<SecretString>> {
        imp::get(secret)
    }

    fn set(&self, secret: &SecretRef, value: &SecretString) -> Result<()> {
        imp::set(secret, value)
    }

    fn delete(&self, secret: &SecretRef) -> Result<bool> {
        imp::delete(secret)
    }

    fn backend(&self) -> Backend {
        Backend::Keychain
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "MANUAL: writes to the real OS keychain (may prompt); cleans up afterwards"]
    fn real_keychain_round_trip() {
        let store = KeychainStore::new();
        assert!(KeychainStore::is_available());
        let r = SecretRef::new(crate::DEV_SERVICE, format!("test.roundtrip.{}", std::process::id()));
        assert_eq!(store.get(&r).unwrap(), None);
        store.set(&r, &"sk-test-1".into()).unwrap();
        store.set(&r, &"sk-test-2".into()).unwrap();
        assert_eq!(store.get(&r).unwrap().unwrap().expose(), "sk-test-2");
        assert!(store.delete(&r).unwrap());
        assert!(!store.delete(&r).unwrap());
        assert_eq!(store.get(&r).unwrap(), None);
    }

    #[test]
    fn invalid_ref_fails_before_touching_keychain() {
        assert!(matches!(KeychainStore.get(&SecretRef::new("", "x")), Err(SecretError::InvalidRef(_))));
    }
}
