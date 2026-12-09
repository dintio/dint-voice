//! Non-secret settings, stored as JSON in the `settings` table (the single
//! source of truth for preferences).
//!
//! Two layers:
//! * untyped: [`Store::setting`] / [`Store::set_setting`] (kept for existing callers);
//! * typed: [`SettingKey`] constants in [`keys`], read with [`Store::get`]
//!   (falls back to the key's default) and written with [`Store::set`].
//!
//! Every write is broadcast to [`Store::subscribe_settings`] receivers so a
//! change is active without restart.

pub mod keys;

use std::borrow::Cow;
use std::fmt;
use std::sync::mpsc;

use rusqlite::{OptionalExtension, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::Store;
use crate::convert::{from_ts, ts};
use crate::{Error, Result};

/// Whether a setting follows the user to other devices (sync) or stays on this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Synced between devices (language, modes, retention...).
    User,
    /// Never synced (microphone, shortcuts, window bounds, model paths...).
    Device,
}

/// A typed settings key with its default value.
///
/// ```
/// use dint_store::{Store, keys};
/// let s = Store::open_in_memory().unwrap();
/// assert_eq!(s.get(&keys::RETENTION_VIDEO_DAYS).unwrap(), Some(30));
/// s.set(&keys::RETENTION_VIDEO_DAYS, &Some(7)).unwrap();
/// assert_eq!(s.get(&keys::RETENTION_VIDEO_DAYS).unwrap(), Some(7));
/// ```
pub struct SettingKey<T> {
    pub key: Cow<'static, str>,
    pub default: fn() -> T,
    pub scope: Scope,
}

impl<T> SettingKey<T> {
    /// Synced key.
    pub const fn user(key: &'static str, default: fn() -> T) -> Self {
        Self { key: Cow::Borrowed(key), default, scope: Scope::User }
    }

    /// Device-only key.
    pub const fn device(key: &'static str, default: fn() -> T) -> Self {
        Self { key: Cow::Borrowed(key), default, scope: Scope::Device }
    }

    /// Key built at runtime, e.g. `window.<label>` or `notifications.<kind>.enabled`.
    pub fn dynamic(key: String, default: fn() -> T, scope: Scope) -> Self {
        Self { key: Cow::Owned(key), default, scope }
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn default_value(&self) -> T {
        (self.default)()
    }
}

impl<T> fmt::Debug for SettingKey<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SettingKey").field("key", &self.key).field("scope", &self.scope).finish()
    }
}

/// Type-erased view of a [`SettingKey`], for listing all keys (UI, sync, tests).
pub trait AnySettingKey: Sync {
    fn key(&self) -> &str;
    fn scope(&self) -> Scope;
    fn default_json(&self) -> serde_json::Value;
}

impl<T: Serialize> AnySettingKey for SettingKey<T>
where
    SettingKey<T>: Sync,
{
    fn key(&self) -> &str {
        &self.key
    }
    fn scope(&self) -> Scope {
        self.scope
    }
    fn default_json(&self) -> serde_json::Value {
        serde_json::to_value(self.default_value()).unwrap_or(serde_json::Value::Null)
    }
}

/// Broadcast after a write: which keys changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsChanged {
    pub keys: Vec<String>,
}

/// A raw stored setting with its timestamp (used by sync merges).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredSetting {
    pub key: String,
    pub value: serde_json::Value,
    pub updated_at: time::OffsetDateTime,
}

/// True when a string looks like an API key or token. Such values never go into `settings`.
pub fn looks_like_secret(s: &str) -> bool {
    const PREFIXES: &[&str] = &["sk-", "sk-ant-", "AIza", "ghp_", "gho_", "github_pat_", "xoxb-", "xoxp-"];
    let s = s.trim();
    PREFIXES.iter().any(|p| s.starts_with(p) && s.len() >= p.len() + 16)
}

fn contains_secret(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::String(s) => looks_like_secret(s),
        serde_json::Value::Array(a) => a.iter().any(contains_secret),
        serde_json::Value::Object(o) => o.values().any(contains_secret),
        _ => false,
    }
}

impl Store {
    /// Read a non-secret setting stored as JSON.
    pub fn setting<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let raw: Option<String> = self
            .conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0))
            .optional()?;
        raw.map(|s| serde_json::from_str(&s).map_err(Error::from)).transpose()
    }

    pub fn set_setting<T: Serialize + ?Sized>(&self, key: &str, value: &T) -> Result<()> {
        let json = serde_json::to_string(value)?;
        self.conn.execute(
            "INSERT INTO settings (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![key, json, ts(dint_core::now())],
        )?;
        self.notify_settings(vec![key.to_owned()]);
        Ok(())
    }

    /// Typed read. Missing keys, and stored values that no longer match the
    /// type (e.g. after a schema change), yield the key's default.
    pub fn get<T: DeserializeOwned>(&self, key: &SettingKey<T>) -> Result<T> {
        let raw: Option<String> = self
            .conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key.key()], |r| r.get(0))
            .optional()?;
        let Some(raw) = raw else { return Ok(key.default_value()) };
        match serde_json::from_str(&raw) {
            Ok(v) => Ok(v),
            Err(e) => {
                tracing::warn!(key = key.key(), error = %e, "stored setting has wrong type, using default");
                Ok(key.default_value())
            }
        }
    }

    /// Typed write. Refuses values that look like API keys or tokens
    /// ([`Error::SecretInSettings`]): those belong in the OS keychain.
    pub fn set<T: Serialize>(&self, key: &SettingKey<T>, value: &T) -> Result<()> {
        let json = serde_json::to_value(value)?;
        if contains_secret(&json) {
            return Err(Error::SecretInSettings { key: key.key().to_owned() });
        }
        self.set_setting(key.key(), &json)
    }

    /// Remove a stored value so the default applies again.
    pub fn reset_setting(&self, key: &str) -> Result<()> {
        self.conn.execute("DELETE FROM settings WHERE key = ?1", [key])?;
        self.notify_settings(vec![key.to_owned()]);
        Ok(())
    }

    /// All stored settings with timestamps (sync, export, diagnostics).
    pub fn stored_settings(&self) -> Result<Vec<StoredSetting>> {
        let mut stmt =
            self.conn.prepare_cached("SELECT key, value, updated_at FROM settings ORDER BY key")?;
        let rows = stmt.query_map([], |r| {
            let value: String = r.get(1)?;
            Ok(StoredSetting {
                key: r.get(0)?,
                value: serde_json::from_str(&value).unwrap_or(serde_json::Value::Null),
                updated_at: from_ts(r.get(2)?),
            })
        })?;
        rows.collect::<rusqlite::Result<_>>().map_err(Error::from)
    }

    /// Write a setting with an explicit timestamp, only if it is newer than the
    /// stored one (last-writer-wins, used when applying synced settings).
    /// Returns whether the value was applied.
    pub fn merge_setting(&self, s: &StoredSetting) -> Result<bool> {
        let n = self.conn.execute(
            "INSERT INTO settings (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at
             WHERE excluded.updated_at > settings.updated_at",
            params![s.key, serde_json::to_string(&s.value)?, ts(s.updated_at)],
        )?;
        if n > 0 {
            self.notify_settings(vec![s.key.clone()]);
        }
        Ok(n > 0)
    }

    /// Receive a [`SettingsChanged`] after every settings write through this handle.
    pub fn subscribe_settings(&self) -> mpsc::Receiver<SettingsChanged> {
        let (tx, rx) = mpsc::channel();
        self.watchers.lock().unwrap_or_else(|e| e.into_inner()).push(tx);
        rx
    }

    fn notify_settings(&self, keys: Vec<String>) {
        let mut w = self.watchers.lock().unwrap_or_else(|e| e.into_inner());
        if w.is_empty() {
            return;
        }
        let msg = SettingsChanged { keys };
        w.retain(|tx| tx.send(msg.clone()).is_ok());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_roundtrip() {
        let s = Store::open_in_memory().unwrap();
        assert_eq!(s.setting::<String>("hotkey").unwrap(), None);
        s.set_setting("hotkey", "RightOption").unwrap();
        s.set_setting("languages", &["nl", "en"]).unwrap();
        s.set_setting("hotkey", "Fn").unwrap();
        assert_eq!(s.setting::<String>("hotkey").unwrap().as_deref(), Some("Fn"));
        assert_eq!(s.setting::<Vec<String>>("languages").unwrap().unwrap(), ["nl", "en"]);
    }

    #[test]
    fn typed_get_set_defaults_and_wrong_types() {
        let s = Store::open_in_memory().unwrap();
        assert!(!s.get(&keys::AUTOSTART_ENABLED).unwrap());
        assert_eq!(s.get(&keys::LANGUAGE_ENABLED).unwrap(), ["nl", "en"]);
        s.set(&keys::AUTOSTART_ENABLED, &true).unwrap();
        assert!(s.get(&keys::AUTOSTART_ENABLED).unwrap());
        // Same table as the untyped API.
        assert_eq!(s.setting::<bool>("autostart.enabled").unwrap(), Some(true));

        s.set_setting(keys::LLM_CLEANUP_BUDGET_MS.key(), "not a number").unwrap();
        assert_eq!(s.get(&keys::LLM_CLEANUP_BUDGET_MS).unwrap(), 2500);

        s.reset_setting("autostart.enabled").unwrap();
        assert!(!s.get(&keys::AUTOSTART_ENABLED).unwrap());

        let win = keys::window("main");
        assert_eq!(win.key(), "window.main");
        assert_eq!(s.get(&win).unwrap(), None);
        s.set(&win, &Some(serde_json::json!({ "x": 1, "y": 2 }))).unwrap();
        assert_eq!(s.get(&win).unwrap().unwrap()["x"], 1);
    }

    #[test]
    fn secrets_are_refused() {
        let s = Store::open_in_memory().unwrap();
        let key = keys::llm_provider("openai");
        let mut cfg = keys::LlmProviderConfig {
            base_url: Some("https://api.openai.com/v1".into()),
            ..Default::default()
        };
        s.set(&key, &Some(cfg.clone())).unwrap();
        cfg.secret_ref = Some("sk-proj-abcdefghijklmnopqrstuvwxyz".into());
        assert!(matches!(s.set(&key, &Some(cfg)), Err(Error::SecretInSettings { .. })));
        assert!(looks_like_secret("AIzaSyA1234567890abcdefghijk"));
        assert!(!looks_like_secret("sk-"));
        assert!(!looks_like_secret("llm/openai/api_key"));
    }

    #[test]
    fn watchers_see_changes() {
        let s = Store::open_in_memory().unwrap();
        let rx = s.subscribe_settings();
        s.set(&keys::OVERLAY_ANCHOR, &keys::OverlayAnchor::BottomCenter).unwrap();
        assert_eq!(rx.try_recv().unwrap().keys, ["overlay.anchor"]);
        drop(rx);
        s.set(&keys::OVERLAY_ANCHOR, &keys::OverlayAnchor::Caret).unwrap();
        assert!(s.watchers.lock().unwrap().is_empty(), "closed receivers are dropped");
    }

    #[test]
    fn merge_is_last_writer_wins() {
        let s = Store::open_in_memory().unwrap();
        s.set_setting("ui.theme", "dark").unwrap();
        let old = StoredSetting {
            key: "ui.theme".into(),
            value: "light".into(),
            updated_at: dint_core::now() - time::Duration::hours(1),
        };
        assert!(!s.merge_setting(&old).unwrap());
        let newer = StoredSetting { updated_at: dint_core::now() + time::Duration::hours(1), ..old };
        assert!(s.merge_setting(&newer).unwrap());
        assert_eq!(s.setting::<String>("ui.theme").unwrap().as_deref(), Some("light"));
        assert_eq!(s.stored_settings().unwrap().len(), 1);
    }
}
