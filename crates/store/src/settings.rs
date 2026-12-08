use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::Store;
use crate::convert::ts;
use crate::{Error, Result};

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
        Ok(())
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
}
