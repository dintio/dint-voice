//! Live insertion into the focused field, without activating any application.
//!
//! The host (including Tauri hosts) must keep its own windows unfocused while
//! dictating, serialize committed chunks, and stop on focus changes. macOS also
//! checks the frontmost app before insertion; no OS offers an atomic focus-and-type
//! operation. Success means the OS accepted the request, not that the app rendered it.
//! Clipboard fallback is for final text, not live chunks: it is busy during its
//! 300 ms restoration window. Do not retry a possibly partially delivered chunk.
//!
//! `replace_last` intentionally returns `Ok(false)`: without a verified insertion
//! range and unchanged field snapshot, deleting characters could destroy user edits.
//! Windows UIA and Linux IBus/AT-SPI (including secure-field detection and target
//! verification) remain TODO. The enigo backend currently supports Windows and X11;
//! native Wayland is not supported. Linux needs libxkbcommon (development package
//! `libxkbcommon-dev` to link) and an X server with XTEST.

use std::sync::Arc;

use dint_plugin::{Permission, Plugin, PluginError, PluginManifest, Registrar, Result, TargetApp};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(target_os = "macos"))]
mod portable;

#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(not(target_os = "macos"))]
use portable as platform;

pub const PLUGIN_ID: &str = "io.dint.insertion";

pub struct Insertion {
    manifest: PluginManifest,
}

impl Default for Insertion {
    fn default() -> Self {
        Self { manifest: PluginManifest::builtin(PLUGIN_ID, "Text insertion", &[Permission::InsertText]) }
    }
}

impl Plugin for Insertion {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }

    fn register(&self, r: &mut Registrar<'_>) -> Result<()> {
        #[cfg(target_os = "macos")]
        {
            r.text_inserter("accessibility", 0, Arc::new(macos::Accessibility))?;
            r.text_inserter("paste", 20, Arc::new(macos::Paste))?;
        }
        r.text_inserter("keystrokes", 10, Arc::new(platform::Keystrokes::new()))
    }
}

/// Frontmost macOS application, without activating it. Other platforms return None.
pub fn focused_target() -> Option<TargetApp> {
    platform::focused_target()
}

/// macOS Accessibility permission; `prompt` optionally opens the system prompt.
/// Other platforms return false (not implemented, not an enigo availability check).
pub fn accessibility_trusted(prompt: bool) -> bool {
    platform::accessibility_trusted(prompt)
}

/// Whether macOS reports a secure field. False also means unknown/unsupported;
/// callers must not treat it as proof that capturing field contents is safe.
pub fn secure_field_focused() -> bool {
    platform::secure_field_focused()
}

/// Presses Return once in the focused field of `target`, e.g. to submit a spoken reply that was
/// just typed into a terminal agent's prompt (Claude Code, Codex, pi).
///
/// macOS: refuses without post-event (Accessibility) access, when focus is not on `target` (or
/// on the host app itself), when `target` names a window ([`TargetApp::window_title`]) and the
/// app's focused window has another (or no) title, or when a secure field is focused.
/// Windows/Linux: always an error, nothing is pressed: the target window cannot be verified
/// there yet, and Return in the wrong window could submit something else.
pub fn press_enter(target: &TargetApp) -> Result<()> {
    platform::press_enter(target)
}

/// Whether the focused window is the expected one: no expected title means any window is fine;
/// otherwise the focused window's title must be known and equal.
#[cfg(any(target_os = "macos", test))]
fn same_window(expected: Option<&str>, actual: Option<&str>) -> bool {
    expected.is_none_or(|e| actual == Some(e))
}

fn failed(message: impl Into<String>) -> PluginError {
    PluginError::Failed(message.into())
}

/// Split on scalar boundaries, so no event ends with half a surrogate pair.
#[cfg(any(target_os = "macos", test))]
fn utf16_chunks(text: &str) -> Vec<Vec<u16>> {
    let mut result = Vec::new();
    let mut chunk = Vec::with_capacity(20);
    for c in text.chars() {
        if chunk.len() + c.len_utf16() > 20 {
            result.push(std::mem::replace(&mut chunk, Vec::with_capacity(20)));
        }
        chunk.extend_from_slice(c.encode_utf16(&mut [0; 2]));
    }
    if !chunk.is_empty() {
        result.push(chunk);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_boundaries_and_round_trip() {
        for text in [String::new(), "a".repeat(40), format!("{}😀é\n🦀", "a".repeat(19)), "🦀".repeat(21)]
        {
            let chunks = utf16_chunks(&text);
            assert!(chunks.iter().all(|c| !c.is_empty() && c.len() <= 20));
            let decoded: String = chunks.iter().map(|c| String::from_utf16(c).unwrap()).collect();
            assert_eq!(decoded, text);
        }
        assert_eq!(utf16_chunks(&format!("{}😀", "a".repeat(19)))[0].len(), 19);
        assert!(utf16_chunks("").is_empty());
    }

    #[test]
    fn plugin_registers_without_os_access() {
        let plugin = Insertion::default();
        assert_eq!(plugin.manifest().id, PLUGIN_ID);
        assert!(plugin.manifest().has(Permission::InsertText));
        let mut registry = dint_plugin::Registry::new();
        registry.load(Arc::new(plugin)).unwrap();
    }

    #[test]
    fn same_window_only_when_the_expected_title_matches() {
        assert!(same_window(None, None));
        assert!(same_window(None, Some("anything")));
        assert!(same_window(Some("zsh — repo"), Some("zsh — repo")));
        assert!(!same_window(Some("zsh — repo"), Some("zsh — other")));
        assert!(!same_window(Some("zsh — repo"), None), "unknown window is not the target");
        assert!(!same_window(Some(""), Some("x")));
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn press_enter_refuses_without_window_verification() {
        // Hardware-free: the portable backend refuses before touching enigo.
        let err = press_enter(&TargetApp::default()).unwrap_err();
        assert!(err.to_string().contains("only supported on macOS"), "{err}");
    }

    #[test]
    fn replacement_is_conservatively_unsupported() {
        use dint_plugin::TextInserter;
        assert!(!platform::Keystrokes::new().replace_last(&TargetApp::default(), 3, "new").unwrap());
    }

    #[test]
    #[ignore = "MANUAL: focus a disposable editor within five seconds; this types into it"]
    fn manual_type() {
        use dint_plugin::TextInserter;
        std::thread::sleep(std::time::Duration::from_secs(5));
        let target = focused_target().unwrap_or_default();
        platform::Keystrokes::new().insert(&target, "Dint: café 🦀").unwrap();
    }
}
