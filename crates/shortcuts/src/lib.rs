//! Global keyboard shortcuts for Dint Voice (built-in shortcut-source plugin).
//!
//! Registers the [`ShortcutSource`] `"global"` (full id
//! `io.dint.shortcuts/global`). Push-to-talk needs modifier-only bindings
//! (`fn`, `right_option`) and key-up events, which the Tauri global-shortcut
//! plugin cannot provide, so this uses the low-level keyboard listener of
//! [`handy-keys`](https://github.com/handy-computer/handy-keys):
//!
//! - macOS: a `CGEventTap` (needs the Accessibility permission).
//! - Windows: a low-level keyboard hook (no permission).
//! - Linux: evdev (`/dev/input/event*`, needs read access, e.g. the `input`
//!   group or a udev `uaccess` rule). Works on X11 and Wayland.
//!
//! Events are observed, not swallowed: the binding still reaches the focused
//! app. Raw events go through a small pure state machine that reports one
//! `Pressed` per hold and one `Released` when the key or one of its
//! modifiers goes up, so auto-repeat never leaks through.

mod binding;
mod permission;
mod state;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use dint_plugin::{
    Permission, Plugin, PluginError, PluginManifest, Registrar, Result, ShortcutEvent, ShortcutListener,
    ShortcutSink, ShortcutSource,
};

pub use binding::{Binding, parse_binding};
pub use permission::{has_permission, request_permission};

use state::{PressState, RawKey};

pub const PLUGIN_ID: &str = "io.dint.shortcuts";
/// Id of the shortcut source inside the plugin.
pub const SOURCE_ID: &str = "global";

/// Default push-to-talk binding for this platform.
pub fn default_binding() -> &'static str {
    if cfg!(target_os = "macos") { "right_option" } else { "ctrl+alt+space" }
}

pub struct GlobalShortcuts {
    manifest: PluginManifest,
}

impl Default for GlobalShortcuts {
    fn default() -> Self {
        Self { manifest: PluginManifest::builtin(PLUGIN_ID, "Global shortcuts", &[Permission::Shortcuts]) }
    }
}

impl Plugin for GlobalShortcuts {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }
    fn register(&self, r: &mut Registrar<'_>) -> Result<()> {
        r.shortcut_source(SOURCE_ID, Arc::new(GlobalShortcutSource))
    }
}

/// The [`ShortcutSource`] registered by [`GlobalShortcuts`]. Public so the
/// host can use it directly (e.g. in tests or a settings "record" flow).
#[derive(Debug, Default, Clone, Copy)]
pub struct GlobalShortcutSource;

impl ShortcutSource for GlobalShortcutSource {
    fn name(&self) -> &str {
        "Global shortcuts"
    }

    fn validate(&self, binding: &str) -> Result<()> {
        check(binding).map(|_| ())
    }

    fn listen(&self, binding: &str, sink: ShortcutSink) -> Result<Box<dyn ShortcutListener>> {
        let binding = check(binding)?;
        let listener = handy_keys::KeyboardListener::new().map_err(platform_error)?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let thread = std::thread::Builder::new()
            .name("dint-shortcuts".into())
            .spawn(move || run(listener, binding, sink, &thread_stop))
            .map_err(PluginError::Io)?;
        tracing::debug!(%binding, "listening for global shortcut");
        Ok(Box::new(GlobalListener { stop, thread: Some(thread) }))
    }
}

/// Parse and check that this platform can report the binding.
fn check(binding: &str) -> Result<Binding> {
    let b = parse_binding(binding)?;
    if b.uses_fn() && !cfg!(target_os = "macos") {
        return Err(PluginError::Failed(format!(
            "shortcut {binding:?}: the fn key is only available on macOS"
        )));
    }
    if b.hotkey().modifiers.is_empty()
        && matches!(b.hotkey().key, Some(handy_keys::Key::MouseLeft | handy_keys::Key::MouseRight))
    {
        return Err(PluginError::Failed(format!(
            "shortcut {binding:?}: a plain mouse click cannot be a shortcut"
        )));
    }
    Ok(b)
}

fn platform_error(e: handy_keys::Error) -> PluginError {
    match e {
        handy_keys::Error::AccessibilityNotGranted => PluginError::Failed(
            "global shortcuts need the Accessibility permission (System Settings > Privacy & Security > Accessibility)"
                .into(),
        ),
        other => PluginError::Failed(format!("global shortcuts unavailable: {other}")),
    }
}

const POLL: Duration = Duration::from_millis(50);

fn run(listener: handy_keys::KeyboardListener, binding: Binding, mut sink: ShortcutSink, stop: &AtomicBool) {
    let mut state = PressState::new(binding);
    let mut active = false;
    while !stop.load(Ordering::SeqCst) {
        match listener.recv_timeout(POLL) {
            Ok(ev) => {
                if let Some(edge) = state.on_event(RawKey::from(ev)) {
                    active = edge == ShortcutEvent::Pressed;
                    sink(edge);
                }
            }
            Err(handy_keys::Error::Timeout) => {}
            Err(e) => {
                tracing::warn!(error = %e, "global shortcut listener stopped");
                break;
            }
        }
    }
    // Never leave the host thinking the key is still held.
    if active {
        sink(ShortcutEvent::Released);
    }
    // Dropping the listener removes the event tap/hook and joins its thread.
    drop(listener);
}

struct GlobalListener {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl GlobalListener {
    fn shutdown(&mut self) -> Result<()> {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            t.join().map_err(|_| PluginError::Panicked(PLUGIN_ID.into()))?;
        }
        Ok(())
    }
}

impl ShortcutListener for GlobalListener {
    fn stop(mut self: Box<Self>) -> Result<()> {
        self.shutdown()
    }
}

impl Drop for GlobalListener {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dint_plugin::Registry;

    #[test]
    fn registers_global_source() {
        let mut reg = Registry::new();
        reg.load(Arc::new(GlobalShortcuts::default())).unwrap();
        assert_eq!(reg.ids("shortcut-source"), vec![format!("{PLUGIN_ID}/{SOURCE_ID}")]);
        let src = reg.shortcut_source().unwrap();
        src.validate(default_binding()).unwrap();
        assert!(src.validate("ctrl+nonsense").is_err());
    }

    #[test]
    fn default_binding_parses_and_roundtrips() {
        let b = parse_binding(default_binding()).unwrap();
        assert_eq!(b.to_string(), default_binding());
    }

    #[test]
    fn fn_only_on_macos() {
        assert_eq!(GlobalShortcutSource.validate("fn").is_ok(), cfg!(target_os = "macos"));
        assert!(GlobalShortcutSource.validate("mouseleft").is_err());
        assert!(GlobalShortcutSource.validate("ctrl+mouseleft").is_ok());
    }

    /// Manual: `cargo test -p dint-shortcuts -- --ignored --nocapture`
    /// (set DINT_SHORTCUT to try another binding). Hold the key a few times.
    #[test]
    #[ignore = "needs a real keyboard and OS permission"]
    fn manual_print_events() {
        let binding = std::env::var("DINT_SHORTCUT").unwrap_or_else(|_| default_binding().to_owned());
        println!("permission: {}", has_permission());
        if !has_permission() {
            request_permission();
        }
        println!("listening for {binding:?} for 10 s ...");
        let l = GlobalShortcutSource.listen(&binding, Box::new(|e| println!("{e:?}"))).expect("listen");
        std::thread::sleep(Duration::from_secs(10));
        l.stop().unwrap();
        println!("stopped");
    }
}
