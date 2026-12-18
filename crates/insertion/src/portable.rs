//! Windows and Linux (X11) keystroke insertion through enigo.
//!
//! TODO(windows): UI Automation (`ValuePattern`/`TextPattern`), `IsPassword`
//! detection and target verification.
//! TODO(linux): IBus/Fcitx input-method engine (needed on Wayland), AT-SPI
//! (`password text` role) and wtype/ydotool fallbacks.

use std::sync::Mutex;

use dint_core::InsertMethod;
use dint_plugin::{Result, TargetApp, TextInserter};
use enigo::{Enigo, Keyboard, Settings};

use crate::failed;

/// One lazily created connection, reused across chunks. Construction is
/// deferred so registering the plugin never touches the display server.
pub(crate) struct Keystrokes {
    enigo: Mutex<Option<Enigo>>,
}

impl Keystrokes {
    pub(crate) fn new() -> Self {
        Self { enigo: Mutex::new(None) }
    }
}

impl TextInserter for Keystrokes {
    fn method(&self) -> InsertMethod {
        InsertMethod::Keystrokes
    }

    fn available(&self, _target: &TargetApp) -> bool {
        // No reliable cheap probe yet (Wayland without XWayland fails on first use).
        true
    }

    fn insert(&self, _target: &TargetApp, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let mut guard = self.enigo.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            let settings = Settings { release_keys_when_dropped: true, ..Settings::default() };
            *guard = Some(Enigo::new(&settings).map_err(|e| failed(format!("keystrokes unavailable: {e}")))?);
        }
        let enigo = guard.as_mut().expect("initialized above");
        if let Err(e) = enigo.text(text) {
            // Drop a possibly broken connection; the next chunk reconnects.
            *guard = None;
            return Err(failed(format!("typing failed: {e}")));
        }
        Ok(())
    }
}

/// Never presses anything: without target verification on these platforms, Return could land in
/// another window and submit something else.
pub(crate) fn press_enter(_target: &TargetApp) -> Result<()> {
    Err(failed("pressing Return is only supported on macOS (the target window cannot be verified here)"))
}

pub(crate) fn focused_target() -> Option<TargetApp> {
    None
}

pub(crate) fn accessibility_trusted(_prompt: bool) -> bool {
    false
}

pub(crate) fn secure_field_focused() -> bool {
    false
}
