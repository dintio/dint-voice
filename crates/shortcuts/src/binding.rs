//! Portable shortcut notation.
//!
//! Lowercase, `+`-separated. Modifiers first, then at most one key. Input
//! accepts modifiers in any order; [`Display`] prints them as
//! `cmd`, `ctrl`, `alt`, `shift`, `fn`:
//!
//! - modifier-only: `fn`, `right_option`, `right_command`, `right_ctrl`,
//!   `right_shift`, `left_option`, `ctrl+shift`, ...
//! - chords: `ctrl+alt+space`, `cmd+shift+d`, `f13`, `right_ctrl+f5`
//!
//! Either-side modifiers are `ctrl`, `alt`, `shift`, `cmd`; side-specific
//! ones are `left_*` / `right_*` with `ctrl`, `option`, `shift`, `command`.
//! Common aliases are accepted (`control`, `option`, `opt`, `command`,
//! `super`, `win`, `meta`, `right_alt`, `right_cmd`, `altgr`, ...); [`Display`]
//! always produces the canonical form, so `parse_binding(&b.to_string()) == b`.
//!
//! Key names are those of `handy-keys` in lowercase: `a`-`z`, `0`-`9`,
//! `f1`-`f24`, `space`, `return`, `tab`, `escape`, `left`, `pageup`,
//! `keypad5`, ...

use std::fmt;
use std::str::FromStr;

use dint_plugin::{PluginError, Result};
use handy_keys::{Key, Modifiers};

/// A parsed shortcut: a set of modifiers plus an optional key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Binding {
    pub(crate) modifiers: Modifiers,
    pub(crate) key: Option<Key>,
}

/// Parse a binding in portable notation (case-insensitive, whitespace around
/// `+` is ignored). See the [module docs](self) for the grammar.
pub fn parse_binding(s: &str) -> Result<Binding> {
    s.parse()
}

impl Binding {
    /// True for bindings without a regular key (`fn`, `right_option`,
    /// `ctrl+shift`). These fire on the modifier press itself.
    pub fn is_modifier_only(&self) -> bool {
        self.key.is_none()
    }

    /// True if the binding uses the macOS `fn`/Globe key.
    pub fn uses_fn(&self) -> bool {
        self.modifiers.contains(Modifiers::FN)
    }

    /// True when at least one modifier (ctrl, alt, shift, cmd, fn) is part
    /// of the binding.
    pub fn has_modifiers(&self) -> bool {
        !self.modifiers.is_empty()
    }

    pub(crate) fn hotkey(&self) -> handy_keys::Hotkey {
        handy_keys::Hotkey { modifiers: self.modifiers, key: self.key }
    }
}

/// (left, right, either-side name, side suffix)
const GROUPS: [(Modifiers, Modifiers, &str, &str); 4] = [
    (Modifiers::CMD_LEFT, Modifiers::CMD_RIGHT, "cmd", "command"),
    (Modifiers::CTRL_LEFT, Modifiers::CTRL_RIGHT, "ctrl", "ctrl"),
    (Modifiers::OPT_LEFT, Modifiers::OPT_RIGHT, "alt", "option"),
    (Modifiers::SHIFT_LEFT, Modifiers::SHIFT_RIGHT, "shift", "shift"),
];

fn parse_modifier(s: &str) -> Option<Modifiers> {
    let m = match s {
        "fn" | "function" | "globe" => Modifiers::FN,

        "ctrl" | "control" => Modifiers::CTRL,
        "alt" | "option" | "opt" => Modifiers::OPT,
        "shift" => Modifiers::SHIFT,
        "cmd" | "command" | "super" | "win" | "meta" => Modifiers::CMD,

        "left_ctrl" | "left_control" | "lctrl" => Modifiers::CTRL_LEFT,
        "right_ctrl" | "right_control" | "rctrl" => Modifiers::CTRL_RIGHT,
        "left_option" | "left_alt" | "left_opt" | "lalt" => Modifiers::OPT_LEFT,
        "right_option" | "right_alt" | "right_opt" | "ralt" | "altgr" => Modifiers::OPT_RIGHT,
        "left_shift" | "lshift" => Modifiers::SHIFT_LEFT,
        "right_shift" | "rshift" => Modifiers::SHIFT_RIGHT,
        "left_command" | "left_cmd" | "left_super" | "left_win" | "left_meta" => Modifiers::CMD_LEFT,
        "right_command" | "right_cmd" | "right_super" | "right_win" | "right_meta" => Modifiers::CMD_RIGHT,
        _ => return None,
    };
    Some(m)
}

fn invalid(s: &str, why: impl fmt::Display) -> PluginError {
    PluginError::Failed(format!("invalid shortcut {s:?}: {why}"))
}

impl FromStr for Binding {
    type Err = PluginError;

    fn from_str(s: &str) -> Result<Self> {
        let lower = s.trim().to_lowercase();
        if lower.is_empty() {
            return Err(invalid(s, "empty"));
        }
        let mut modifiers = Modifiers::empty();
        let mut key: Option<Key> = None;
        for part in lower.split('+').map(str::trim) {
            if part.is_empty() {
                return Err(invalid(s, "empty part"));
            }
            if key.is_some() {
                return Err(invalid(s, "the key must come last and only once"));
            }
            if let Some(m) = parse_modifier(part) {
                if modifiers.intersects(m) {
                    return Err(invalid(s, format_args!("modifier {part:?} repeated")));
                }
                modifiers |= m;
            } else {
                let k = Key::from_str(part).map_err(|_| invalid(s, format_args!("unknown key {part:?}")))?;
                key = Some(k);
            }
        }
        Ok(Self { modifiers, key })
    }
}

impl fmt::Display for Binding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts: Vec<String> = Vec::new();
        for (left, right, either, side) in GROUPS {
            let (l, r) = (self.modifiers.contains(left), self.modifiers.contains(right));
            match (l, r) {
                (true, true) => parts.push(either.to_owned()),
                (true, false) => parts.push(format!("left_{side}")),
                (false, true) => parts.push(format!("right_{side}")),
                (false, false) => {}
            }
        }
        if self.modifiers.contains(Modifiers::FN) {
            parts.push("fn".to_owned());
        }
        if let Some(k) = self.key {
            parts.push(key_name(k));
        }
        f.write_str(&parts.join("+"))
    }
}

fn key_name(k: Key) -> String {
    // handy-keys' Display names all parse back case-insensitively
    // (`Left`, `KeypadPlus`, `-`, `0`, ...).
    k.to_string().to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modifier_only() {
        let b = parse_binding("right_option").unwrap();
        assert_eq!(b.modifiers, Modifiers::OPT_RIGHT);
        assert!(b.is_modifier_only());
        assert!(parse_binding("fn").unwrap().uses_fn());
        assert_eq!(parse_binding("right_command").unwrap().modifiers, Modifiers::CMD_RIGHT);
        assert_eq!(parse_binding("left_option").unwrap().modifiers, Modifiers::OPT_LEFT);
        assert_eq!(parse_binding("ctrl+shift").unwrap().modifiers, Modifiers::CTRL | Modifiers::SHIFT);
    }

    #[test]
    fn parses_chords() {
        let b = parse_binding("ctrl+alt+space").unwrap();
        assert_eq!(b.modifiers, Modifiers::CTRL | Modifiers::OPT);
        assert_eq!(b.key, Some(Key::Space));
        let b = parse_binding(" Cmd + Shift + D ").unwrap();
        assert_eq!(b.modifiers, Modifiers::CMD | Modifiers::SHIFT);
        assert_eq!(b.key, Some(Key::D));
        let b = parse_binding("f13").unwrap();
        assert_eq!(b.modifiers, Modifiers::empty());
        assert_eq!(b.key, Some(Key::F13));
    }

    #[test]
    fn rejects_garbage() {
        for s in ["", "+", "ctrl+", "ctrl+a+b", "a+ctrl", "ctrl+ctrl", "ctrl+left_ctrl", "hyper", "ctrl++a"] {
            assert!(parse_binding(s).is_err(), "{s:?} should be rejected");
        }
    }

    #[test]
    fn display_roundtrip_canonical() {
        for s in [
            "fn",
            "right_option",
            "right_command",
            "right_ctrl",
            "right_shift",
            "left_option",
            "left_command",
            "ctrl+alt+space",
            "cmd+shift+d",
            "f13",
            "ctrl+shift+alt",
            "ctrl+alt+shift+cmd+fn+f5",
            "cmd+ctrl+alt+shift+fn+f5",
            "right_ctrl+left_shift+return",
            "alt+keypadplus",
            "ctrl+0",
            "cmd+-",
            "ctrl+left",
            "pageup",
        ] {
            let b = parse_binding(s).unwrap();
            let shown = b.to_string();
            assert_eq!(parse_binding(&shown).unwrap(), b, "{s} -> {shown}");
        }
        // Canonical strings print unchanged.
        for s in ["fn", "right_option", "ctrl+alt+space", "cmd+shift+d", "f13", "left_option"] {
            assert_eq!(parse_binding(s).unwrap().to_string(), s);
        }
    }

    #[test]
    fn aliases_normalize() {
        assert_eq!(parse_binding("right_alt").unwrap().to_string(), "right_option");
        assert_eq!(parse_binding("control+option+space").unwrap().to_string(), "ctrl+alt+space");
        assert_eq!(parse_binding("command+shift+d").unwrap().to_string(), "cmd+shift+d");
        assert_eq!(parse_binding("RIGHT_CMD").unwrap().to_string(), "right_command");
        assert_eq!(parse_binding("ctrl+alt+enter").unwrap().to_string(), "ctrl+alt+return");
    }
}
