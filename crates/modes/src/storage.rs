//! Persisting modes and rules in `dint-store`.
//!
//! Modes live in the `voice_modes` table (config = the mode as JSON); rules in
//! the user-scoped setting [`RULES_KEY`] (`modes.rules`).

use dint_store::{SettingKey, Store, StoredVoiceMode, keys};

use crate::builtin::{BUILTIN_IDS, builtin_mode, builtin_modes, default_rules};
use crate::mode::VoiceMode;
use crate::rules::AppRule;
use crate::{Result, validate};

/// Setting with the app rules; defaults to [`default_rules`].
pub static RULES_KEY: SettingKey<Vec<AppRule>> = SettingKey::user("modes.rules", default_rules);

/// Insert built-in modes that are missing (never overwrites user edits or
/// tombstones). Returns how many were added.
pub fn ensure_builtins(store: &Store) -> Result<usize> {
    let existing = store.voice_modes_with_tombstones()?;
    let mut added = 0;
    for (pos, mode) in builtin_modes().into_iter().enumerate() {
        if existing.iter().any(|e| e.id == mode.id) {
            continue;
        }
        store.upsert_voice_mode(&to_row(&mode, true, pos as i64)?)?;
        added += 1;
    }
    Ok(added)
}

/// Save (insert or update) a mode. Keeps its position if it exists.
pub fn save_mode(store: &Store, mode: &VoiceMode) -> Result<()> {
    validate(mode)?;
    let existing = store.voice_mode(&mode.id)?;
    let position = match &existing {
        Some(e) => e.position,
        None => store.voice_modes_with_tombstones()?.iter().map(|m| m.position + 1).max().unwrap_or(0),
    };
    let builtin = BUILTIN_IDS.contains(&mode.id.as_str());
    store.upsert_voice_mode(&to_row(mode, builtin, position)?)?;
    Ok(())
}

/// All live modes in picker order. Rows that no longer parse are skipped (logged by the caller).
pub fn load_modes(store: &Store) -> Result<Vec<VoiceMode>> {
    Ok(store.voice_modes()?.into_iter().filter_map(|r| serde_json::from_value(r.config).ok()).collect())
}

/// Mode by id from the store, else the built-in, else the `default` built-in.
pub fn mode_or_default(store: &Store, id: &str) -> Result<VoiceMode> {
    if let Some(row) = store.voice_mode(id)?
        && let Ok(m) = serde_json::from_value::<VoiceMode>(row.config)
    {
        return Ok(m);
    }
    Ok(builtin_mode(id).or_else(|| builtin_mode(crate::DEFAULT)).expect("default built-in exists"))
}

pub fn load_rules(store: &Store) -> Result<Vec<AppRule>> {
    Ok(store.get(&RULES_KEY)?)
}

pub fn save_rules(store: &Store, rules: &[AppRule]) -> Result<()> {
    store.set(&RULES_KEY, &rules.to_vec())?;
    Ok(())
}

/// Default mode id from settings (`modes.default`).
pub fn default_mode_id(store: &Store) -> Result<String> {
    Ok(store.get(&keys::MODES_DEFAULT)?)
}

fn to_row(mode: &VoiceMode, builtin: bool, position: i64) -> Result<StoredVoiceMode> {
    Ok(StoredVoiceMode {
        id: mode.id.clone(),
        name: mode.name.en.clone(),
        config: serde_json::to_value(mode)?,
        builtin,
        position,
        updated_at: time::OffsetDateTime::now_utc(),
        deleted_at: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::{AppMatch, TargetInfo, select_mode};

    #[test]
    fn builtins_seeded_once_and_user_edits_survive() {
        let s = Store::open_in_memory().unwrap();
        assert_eq!(ensure_builtins(&s).unwrap(), 6);
        assert_eq!(ensure_builtins(&s).unwrap(), 0);

        let mut email = mode_or_default(&s, "email").unwrap();
        email.name.nl = "Mail (formeel)".into();
        save_mode(&s, &email).unwrap();
        ensure_builtins(&s).unwrap();
        assert_eq!(mode_or_default(&s, "email").unwrap().name.nl, "Mail (formeel)");

        s.delete_voice_mode("code").unwrap();
        assert_eq!(ensure_builtins(&s).unwrap(), 0, "deleted built-ins stay deleted");
        // Falls back to the built-in definition when asked by id.
        assert_eq!(mode_or_default(&s, "code").unwrap().id, "code");
        assert_eq!(mode_or_default(&s, "nope").unwrap().id, "default");

        let jira = VoiceMode::new("jira", "Jira", "Jira");
        save_mode(&s, &jira).unwrap();
        let ids: Vec<String> = load_modes(&s).unwrap().into_iter().map(|m| m.id).collect();
        assert_eq!(ids.last().map(String::as_str), Some("jira"));
        assert_eq!(ids.len(), 6);
        assert_eq!(default_mode_id(&s).unwrap(), "default");
    }

    #[test]
    fn rules_persist() {
        let s = Store::open_in_memory().unwrap();
        assert_eq!(load_rules(&s).unwrap(), default_rules());
        let rules = vec![AppRule::new(AppMatch::UrlHost("*.atlassian.net".into()), "jira")];
        save_rules(&s, &rules).unwrap();
        let loaded = load_rules(&s).unwrap();
        let t = TargetInfo::browser("com.apple.Safari", "dint.atlassian.net");
        assert_eq!(select_mode(Some(&t), &loaded, None, "default").mode, "jira");
    }
}
