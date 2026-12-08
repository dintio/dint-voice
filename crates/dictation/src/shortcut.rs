//! Global shortcut → dictation (A1).

use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use dint_plugin::{Registry, ShortcutEvent, ShortcutListener};

use crate::{Dictator, Error, Result, guard, read};

/// A hold shorter than this is treated as an accidental tap and cancelled.
pub const MIN_HOLD: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShortcutMode {
    /// Push-to-talk: record while the shortcut is held.
    #[default]
    Hold,
    /// Press once to start, again to stop.
    Toggle,
}

/// Listens to a global shortcut and drives a [`Dictator`]. Stops listening
/// on [`ShortcutController::stop`] or drop.
pub struct ShortcutController {
    listener: Option<Box<dyn ShortcutListener>>,
}

impl ShortcutController {
    pub fn start(
        registry: Arc<RwLock<Registry>>,
        binding: &str,
        mode: ShortcutMode,
        dictator: Arc<Dictator>,
    ) -> Result<Self> {
        let source = read(&registry)
            .shortcut_source()
            .ok_or_else(|| Error::Shortcut("No global shortcut support is installed".into()))?;
        guard("shortcut source", || source.validate(binding).map_err(|e| e.to_string()))
            .map_err(|e| Error::Shortcut(format!("The shortcut \"{binding}\" cannot be used: {e}")))?;

        let mut state = State { mode, dictator, pressed_at: None, down: false };
        let sink = Box::new(move |event| state.handle(event));
        let listener = guard("shortcut source", || source.listen(binding, sink).map_err(|e| e.to_string()))
            .map_err(|e| Error::Shortcut(format!("Could not listen to \"{binding}\": {e}")))?;
        Ok(Self { listener: Some(listener) })
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if let Some(l) = self.listener.take()
            && let Err(e) = guard("shortcut source", || l.stop().map_err(|e| e.to_string()))
        {
            tracing::warn!(%e, "stopping the shortcut listener failed");
        }
    }
}

impl Drop for ShortcutController {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct State {
    mode: ShortcutMode,
    dictator: Arc<Dictator>,
    /// When the current hold started a recording.
    pressed_at: Option<Instant>,
    /// Key is down (filters auto-repeat presses).
    down: bool,
}

impl State {
    fn handle(&mut self, event: ShortcutEvent) {
        match (self.mode, event) {
            (_, ShortcutEvent::Pressed) if self.down => {} // key repeat
            (ShortcutMode::Hold, ShortcutEvent::Pressed) => {
                self.down = true;
                if self.dictator.is_recording() {
                    // Released event was lost; treat this press as the end.
                    self.dictator.stop();
                    self.pressed_at = None;
                } else if self.dictator.start().is_ok() {
                    self.pressed_at = Some(Instant::now());
                }
            }
            (ShortcutMode::Hold, ShortcutEvent::Released) => {
                self.down = false;
                if let Some(at) = self.pressed_at.take() {
                    if at.elapsed() < MIN_HOLD {
                        self.dictator.cancel();
                    } else {
                        self.dictator.stop();
                    }
                }
            }
            (ShortcutMode::Toggle, ShortcutEvent::Pressed) => {
                self.down = true;
                if self.dictator.is_recording() {
                    self.dictator.stop();
                } else if let Err(e) = self.dictator.start() {
                    tracing::debug!(%e, "dictation not started");
                }
            }
            (ShortcutMode::Toggle, ShortcutEvent::Released) => self.down = false,
        }
    }
}
