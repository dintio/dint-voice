//! Pure press/release state machine.
//!
//! Turns the raw key stream of `handy-keys` (which repeats key-downs while a
//! key is held, and reports every modifier change) into exactly one
//! `Pressed` and one `Released` per physical hold of the binding.

use dint_plugin::ShortcutEvent;
use handy_keys::{Key, Modifiers};

use crate::binding::Binding;

/// One raw keyboard event, as reported by the platform listener.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RawKey {
    /// Modifiers held *after* this event.
    pub modifiers: Modifiers,
    /// `None` for modifier-only events (a modifier went up or down).
    pub key: Option<Key>,
    pub down: bool,
}

impl From<handy_keys::KeyEvent> for RawKey {
    fn from(e: handy_keys::KeyEvent) -> Self {
        Self { modifiers: e.modifiers, key: e.key, down: e.is_key_down }
    }
}

const GROUPS: [(Modifiers, Modifiers); 4] = [
    (Modifiers::CTRL_LEFT, Modifiers::CTRL_RIGHT),
    (Modifiers::OPT_LEFT, Modifiers::OPT_RIGHT),
    (Modifiers::SHIFT_LEFT, Modifiers::SHIFT_RIGHT),
    (Modifiers::CMD_LEFT, Modifiers::CMD_RIGHT),
];

/// True while every modifier the binding needs is still held. Extra
/// modifiers are allowed (pressing Shift during a hold does not release).
fn required_held(binding: Modifiers, held: Modifiers) -> bool {
    for (left, right) in GROUPS {
        let ok = match (binding.contains(left), binding.contains(right)) {
            (true, true) => held.intersects(left | right),
            (true, false) => held.contains(left),
            (false, true) => held.contains(right),
            (false, false) => true,
        };
        if !ok {
            return false;
        }
    }
    !binding.contains(Modifiers::FN) || held.contains(Modifiers::FN)
}

#[derive(Debug, Clone)]
pub(crate) struct PressState {
    binding: Binding,
    active: bool,
}

impl PressState {
    pub fn new(binding: Binding) -> Self {
        Self { binding, active: false }
    }

    #[cfg(test)]
    pub fn active(&self) -> bool {
        self.active
    }

    /// Feed one raw event; returns the edge to report, if any.
    pub fn on_event(&mut self, ev: RawKey) -> Option<ShortcutEvent> {
        let b = self.binding;
        if self.active {
            // Released when the binding's key goes up, or when one of its
            // modifiers is no longer held (whatever came first).
            let key_up = b.key.is_some() && ev.key == b.key && !ev.down;
            if key_up || !required_held(b.modifiers, ev.modifiers) {
                self.active = false;
                return Some(ShortcutEvent::Released);
            }
            // Auto-repeat and unrelated keys while held.
            return None;
        }
        // Pressed only on the event that completes the combination, with no
        // extra modifiers (so "right_option" does not fire inside
        // "shift+right_option", and "ctrl+alt+space" not on "ctrl+alt+shift+space").
        if ev.down && ev.key == b.key && b.modifiers.matches(ev.modifiers) {
            self.active = true;
            return Some(ShortcutEvent::Pressed);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binding::parse_binding;
    use ShortcutEvent::{Pressed, Released};

    fn m(mods: Modifiers, down: bool) -> RawKey {
        RawKey { modifiers: mods, key: None, down }
    }
    fn k(mods: Modifiers, key: Key, down: bool) -> RawKey {
        RawKey { modifiers: mods, key: Some(key), down }
    }
    fn run(binding: &str, events: &[RawKey]) -> Vec<ShortcutEvent> {
        let mut s = PressState::new(parse_binding(binding).unwrap());
        events.iter().filter_map(|e| s.on_event(*e)).collect()
    }

    const NONE: Modifiers = Modifiers::empty();

    #[test]
    fn modifier_only_press_release() {
        let ro = Modifiers::OPT_RIGHT;
        assert_eq!(run("right_option", &[m(ro, true), m(NONE, false)]), vec![Pressed, Released]);
    }

    #[test]
    fn modifier_auto_repeat_suppressed() {
        let ro = Modifiers::OPT_RIGHT;
        assert_eq!(
            run("right_option", &[m(ro, true), m(ro, true), m(ro, true), m(NONE, false), m(NONE, false)]),
            vec![Pressed, Released]
        );
    }

    #[test]
    fn wrong_side_does_not_fire() {
        assert_eq!(run("right_option", &[m(Modifiers::OPT_LEFT, true), m(NONE, false)]), vec![]);
    }

    #[test]
    fn modifier_only_not_inside_other_combo() {
        let s = Modifiers::SHIFT_LEFT;
        let ro = Modifiers::OPT_RIGHT;
        assert_eq!(run("right_option", &[m(s, true), m(s | ro, true), m(s, false), m(NONE, false)]), vec![]);
    }

    #[test]
    fn extra_modifier_during_hold_keeps_it() {
        let s = Modifiers::SHIFT_LEFT;
        let ro = Modifiers::OPT_RIGHT;
        assert_eq!(
            run("right_option", &[m(ro, true), m(ro | s, true), m(ro, false), m(NONE, false)]),
            vec![Pressed, Released]
        );
    }

    #[test]
    fn typing_a_key_during_modifier_hold_does_not_release() {
        let ro = Modifiers::OPT_RIGHT;
        assert_eq!(
            run("right_option", &[m(ro, true), k(ro, Key::E, true), k(ro, Key::E, false), m(NONE, false)]),
            vec![Pressed, Released]
        );
    }

    #[test]
    fn fn_key() {
        let f = Modifiers::FN;
        assert_eq!(run("fn", &[m(f, true), m(NONE, false)]), vec![Pressed, Released]);
        // An arrow key carries the fn flag on macOS but is not a fn press.
        assert_eq!(run("fn", &[k(f, Key::LeftArrow, true), k(f, Key::LeftArrow, false)]), vec![]);
    }

    #[test]
    fn chord_press_repeat_release() {
        let ca = Modifiers::CTRL_LEFT | Modifiers::OPT_LEFT;
        let ev = [
            m(Modifiers::CTRL_LEFT, true),
            m(ca, true),
            k(ca, Key::Space, true),
            k(ca, Key::Space, true), // auto-repeat
            k(ca, Key::Space, true),
            k(ca, Key::Space, false),
            m(Modifiers::CTRL_LEFT, false),
            m(NONE, false),
        ];
        assert_eq!(run("ctrl+alt+space", &ev), vec![Pressed, Released]);
    }

    #[test]
    fn chord_released_when_modifier_lifted_first() {
        let ca = Modifiers::CTRL_RIGHT | Modifiers::OPT_LEFT;
        let ev = [
            m(ca, true),
            k(ca, Key::Space, true),
            m(Modifiers::OPT_LEFT, false), // ctrl up while space still held
            k(Modifiers::OPT_LEFT, Key::Space, true), // repeat: must not re-press
            k(Modifiers::OPT_LEFT, Key::Space, false),
            m(NONE, false),
        ];
        assert_eq!(run("ctrl+alt+space", &ev), vec![Pressed, Released]);
    }

    #[test]
    fn chord_needs_exact_modifiers() {
        let cas = Modifiers::CTRL_LEFT | Modifiers::OPT_LEFT | Modifiers::SHIFT_LEFT;
        assert_eq!(run("ctrl+alt+space", &[k(cas, Key::Space, true), k(cas, Key::Space, false)]), vec![]);
        assert_eq!(run("ctrl+alt+space", &[k(NONE, Key::Space, true), k(NONE, Key::Space, false)]), vec![]);
    }

    #[test]
    fn plain_key_binding() {
        let ev = [k(NONE, Key::F13, true), k(NONE, Key::F13, true), k(NONE, Key::F13, false)];
        assert_eq!(run("f13", &ev), vec![Pressed, Released]);
    }

    #[test]
    fn other_key_release_does_not_release_chord() {
        let c = Modifiers::CMD_LEFT | Modifiers::SHIFT_LEFT;
        let ev = [k(c, Key::D, true), k(c, Key::A, false), k(c, Key::D, false)];
        assert_eq!(run("cmd+shift+d", &ev), vec![Pressed, Released]);
    }

    #[test]
    fn repeated_holds() {
        let ro = Modifiers::OPT_RIGHT;
        let mut s = PressState::new(parse_binding("right_option").unwrap());
        for _ in 0..3 {
            assert_eq!(s.on_event(m(ro, true)), Some(Pressed));
            assert!(s.active());
            assert_eq!(s.on_event(m(ro, true)), None);
            assert_eq!(s.on_event(m(NONE, false)), Some(Released));
            assert!(!s.active());
        }
    }
}
