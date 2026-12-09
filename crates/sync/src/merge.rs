//! Conflict resolution for synced data.
//!
//! * Settings and voice modes: **last writer wins** on `updated_at`; ties go
//!   to the larger serialized value so every device converges on the same result.
//!   Only `scope = user` settings merge; device settings and secret-looking
//!   values are never exported or applied.
//! * Vocabulary: **union**. Terms match case-insensitively, variants are united,
//!   and an entry stays "learned" only if both sides learned it (a hand-made
//!   entry wins).

use std::collections::BTreeMap;

use dint_core::DictionaryEntry;
use dint_store::{Scope, Store, StoredSetting, StoredVoiceMode, keys, looks_like_secret};
use time::OffsetDateTime;

/// Pick the winner of two timestamped values (LWW with deterministic tie-break).
pub fn lww<'a, T: serde::Serialize>(
    local: (&'a T, OffsetDateTime),
    remote: (&'a T, OffsetDateTime),
) -> &'a T {
    use std::cmp::Ordering::*;
    match remote.1.cmp(&local.1) {
        Greater => remote.0,
        Less => local.0,
        Equal => {
            let l = serde_json::to_string(local.0).unwrap_or_default();
            let r = serde_json::to_string(remote.0).unwrap_or_default();
            if r > l { remote.0 } else { local.0 }
        }
    }
}

/// Whether a setting may leave this device.
pub fn is_syncable_setting(s: &StoredSetting) -> bool {
    keys::scope_of(&s.key) == Scope::User && !contains_secret(&s.value)
}

fn contains_secret(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::String(s) => looks_like_secret(s),
        serde_json::Value::Array(a) => a.iter().any(contains_secret),
        serde_json::Value::Object(o) => o.values().any(contains_secret),
        _ => false,
    }
}

/// Settings to upload: user-scoped, no secrets.
pub fn export_settings(store: &Store) -> dint_store::Result<Vec<StoredSetting>> {
    Ok(store.stored_settings()?.into_iter().filter(is_syncable_setting).collect())
}

/// Pure LWW merge of two setting sets (union of keys, newest value per key).
pub fn merge_settings(local: &[StoredSetting], remote: &[StoredSetting]) -> Vec<StoredSetting> {
    let mut out: BTreeMap<&str, &StoredSetting> = local.iter().map(|s| (s.key.as_str(), s)).collect();
    for r in remote.iter().filter(|s| is_syncable_setting(s)) {
        match out.get(r.key.as_str()) {
            Some(l) => {
                let w = lww((&l.value, l.updated_at), (&r.value, r.updated_at));
                if std::ptr::eq(w, &r.value) {
                    out.insert(&r.key, r);
                }
            }
            None => {
                out.insert(&r.key, r);
            }
        }
    }
    out.into_values().cloned().collect()
}

/// Apply remote settings to the store (LWW). Returns how many changed.
pub fn apply_settings(store: &Store, remote: &[StoredSetting]) -> dint_store::Result<usize> {
    let mut n = 0;
    for s in remote.iter().filter(|s| is_syncable_setting(s)) {
        if store.merge_setting(s)? {
            n += 1;
        }
    }
    Ok(n)
}

/// Apply remote voice modes (LWW, tombstones included). Returns how many changed.
pub fn apply_voice_modes(store: &Store, remote: &[StoredVoiceMode]) -> dint_store::Result<usize> {
    let mut n = 0;
    for m in remote {
        if store.merge_voice_mode(m)? {
            n += 1;
        }
    }
    Ok(n)
}

/// Union merge of two vocabularies; result sorted by term (case-insensitive).
pub fn merge_vocabulary(local: &[DictionaryEntry], remote: &[DictionaryEntry]) -> Vec<DictionaryEntry> {
    let mut out: BTreeMap<String, DictionaryEntry> = BTreeMap::new();
    for e in local.iter().chain(remote) {
        let k = e.term.to_lowercase();
        match out.get_mut(&k) {
            None => {
                let mut e = e.clone();
                e.variants = normalize_variants(&e.term, e.variants.iter());
                out.insert(k, e);
            }
            Some(cur) => {
                // Spelling of the newest edit wins (e.g. "sevi" → "Sevi").
                if e.updated_at > cur.updated_at {
                    cur.term = e.term.clone();
                }
                cur.variants = normalize_variants(&cur.term, cur.variants.iter().chain(&e.variants));
                cur.learned = cur.learned && e.learned;
                cur.updated_at = cur.updated_at.max(e.updated_at);
            }
        }
    }
    out.into_values().collect()
}

fn normalize_variants<'a>(term: &str, it: impl Iterator<Item = &'a String>) -> Vec<String> {
    let mut seen = BTreeMap::new();
    for v in it {
        let v = v.trim();
        if v.is_empty() || v.eq_ignore_ascii_case(term) {
            continue;
        }
        // Deterministic spelling regardless of merge order.
        let slot = seen.entry(v.to_lowercase()).or_insert_with(|| v.to_owned());
        if v < slot.as_str() {
            *slot = v.to_owned();
        }
    }
    seen.into_values().collect()
}

/// Union-merge remote entries into the store. Returns how many rows changed.
pub fn apply_vocabulary(store: &Store, remote: &[DictionaryEntry]) -> dint_store::Result<usize> {
    let local = store.dictionary()?;
    let merged = merge_vocabulary(&local, remote);
    let mut n = 0;
    for e in &merged {
        let unchanged = local.iter().any(|l| {
            l.term.eq_ignore_ascii_case(&e.term)
                && l.term == e.term
                && l.variants == e.variants
                && l.learned == e.learned
        });
        if !unchanged {
            // Keep the local id when the term already exists.
            let mut e = e.clone();
            if let Some(l) = local.iter().find(|l| l.term.eq_ignore_ascii_case(&e.term)) {
                e.id = l.id;
                if l.term != e.term {
                    store.delete_dictionary_entry(l.id)?;
                }
            }
            store.upsert_dictionary_entry(&e)?;
            n += 1;
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dint_core::Id;
    use time::Duration;

    fn at(s: i64) -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(1_800_000_000 + s).unwrap()
    }

    fn setting(k: &str, v: serde_json::Value, t: i64) -> StoredSetting {
        StoredSetting { key: k.into(), value: v, updated_at: at(t) }
    }

    fn word(term: &str, variants: &[&str], learned: bool, t: i64) -> DictionaryEntry {
        DictionaryEntry {
            id: Id::new(),
            term: term.into(),
            variants: variants.iter().map(|s| s.to_string()).collect(),
            learned,
            updated_at: at(t),
        }
    }

    #[test]
    fn lww_is_symmetric() {
        let a = (&1, at(0));
        let b = (&2, at(0));
        assert_eq!(*lww(a, b), *lww(b, a));
        assert_eq!(*lww((&1, at(5)), (&2, at(1))), 1);
    }

    #[test]
    fn settings_lww_skips_device_keys_and_secrets() {
        let local = vec![setting("modes.default", "email".into(), 10), setting("hotkey", "F5".into(), 10)];
        let remote = vec![
            setting("modes.default", "code".into(), 20),
            setting("hotkey", "F6".into(), 30),
            setting("llm.providers.x", serde_json::json!({"secret_ref": "sk-abcdefghijklmnopqrstuvwx"}), 30),
        ];
        let merged = merge_settings(&local, &remote);
        let get = |k: &str| merged.iter().find(|s| s.key == k).map(|s| s.value.clone());
        assert_eq!(get("modes.default"), Some("code".into()));
        assert_eq!(get("hotkey"), Some("F5".into()), "device key is not taken from remote");
        assert_eq!(get("llm.providers.x"), None);

        let s = Store::open_in_memory().unwrap();
        s.set(&keys::MODES_DEFAULT, &"email".to_string()).unwrap();
        let newer = setting("modes.default", "code".into(), 0);
        let mut newer = newer;
        newer.updated_at = OffsetDateTime::now_utc() + Duration::hours(1);
        assert_eq!(apply_settings(&s, &[newer.clone()]).unwrap(), 1);
        assert_eq!(s.get(&keys::MODES_DEFAULT).unwrap(), "code");
        newer.value = "message".into();
        newer.updated_at = OffsetDateTime::now_utc() - Duration::days(1);
        assert_eq!(apply_settings(&s, &[newer]).unwrap(), 0, "older remote loses");
        assert!(export_settings(&s).unwrap().iter().all(|s| s.key != "hotkey"));
    }

    #[test]
    fn vocabulary_union() {
        let local = vec![word("Sevi", &["sevvy"], false, 1), word("Nemotron", &[], true, 1)];
        let remote = vec![word("sevi", &["Sevvy", "seffie"], true, 2), word("Dint", &["dent"], true, 1)];
        let m = merge_vocabulary(&local, &remote);
        let terms: Vec<&str> = m.iter().map(|e| e.term.as_str()).collect();
        assert_eq!(terms, ["Dint", "Nemotron", "sevi"]);
        let sevi = &m[2];
        assert_eq!(sevi.variants, ["seffie", "Sevvy"]);
        assert!(!sevi.learned, "hand-made entry wins over learned");
        assert_eq!(sevi.updated_at, at(2));
        // Commutative on content.
        let m2 = merge_vocabulary(&remote, &local);
        let strip = |v: &[DictionaryEntry]| {
            v.iter().map(|e| (e.term.clone(), e.variants.clone(), e.learned)).collect::<Vec<_>>()
        };
        assert_eq!(strip(&m), strip(&m2));

        let s = Store::open_in_memory().unwrap();
        for e in &local {
            s.upsert_dictionary_entry(e).unwrap();
        }
        assert_eq!(apply_vocabulary(&s, &remote).unwrap(), 2);
        assert_eq!(apply_vocabulary(&s, &remote).unwrap(), 0, "idempotent");
        assert_eq!(s.dictionary().unwrap().len(), 3);
    }
}
