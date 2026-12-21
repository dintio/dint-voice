// Typed wrappers for the shell commands (apps/desktop/src/{windows,lifecycle}.rs).
import type { OverlayButton, OverlayView, QuickState, ShellSettings } from "../gen/types";
import { invoke, subscribe } from "../ipc";

export type { OverlayButton, OverlayView, QuickState, ShellSettings } from "../gen/types";
export type Theme = ShellSettings["theme"];
export type OverlayAnchor = ShellSettings["overlayAnchor"];

export type OverlayAction = OverlayButton | "cancel" | "dismiss";

export type QuickAction =
  | "toggle_dictation"
  | "toggle_meeting"
  | "toggle_system_audio"
  | "paste_last"
  | "history"
  | "settings"
  | "main";


export const shellApi = {
  settings: () => invoke<ShellSettings>("shell_settings"),
  setSetting: (
    key:
      | "ui.theme"
      | "overlay.enabled"
      | "overlay.anchor"
      | "app.keep_running_in_tray"
      | "shortcuts.quick"
      | "shortcuts.meeting"
      | "shortcuts.system_audio",
    value: unknown,
  ) => invoke<void>("set_shell_setting", { key, value }),
  /** Validate a shortcut; resolves to the normalized binding ("" = off). */
  validateShortcut: (binding: string) => invoke<string>("validate_shortcut", { binding }),
  getAutostart: () => invoke<boolean>("get_autostart"),
  setAutostart: (enabled: boolean) => invoke<boolean>("set_autostart", { enabled }),
  overlayView: () => invoke<OverlayView>("overlay_view"),
  overlayAction: (action: OverlayAction) => invoke<void>("overlay_action", { action }),
  showQuick: () => invoke<void>("show_quick"),
  hideQuick: () => invoke<void>("hide_quick"),
  quickState: () => invoke<QuickState>("quick_state"),
  quickAction: (action: QuickAction) => invoke<string>("quick_action", { action }),
  openSettingsWindow: () => invoke<void>("open_settings_window"),
  quit: () => invoke<void>("quit_app"),
};

/** Apply a theme to this document (`data-theme` on <html>; "system" removes it). */
export function applyTheme(theme: string) {
  const root = document.documentElement;
  if (theme === "light" || theme === "dark") root.dataset.theme = theme;
  else delete root.dataset.theme;
}

/** Load the theme once and follow `theme-changed` events. Returns an unsubscribe function. */
export function followTheme(): () => void {
  let disposed = false;
  shellApi
    .settings()
    .then((s) => !disposed && applyTheme(s.theme))
    .catch(() => {});
  const off = subscribe("theme-changed", applyTheme);
  return () => {
    disposed = true;
    off();
  };
}

const MODIFIER_KEYS: Record<string, string> = { Control: "ctrl", Alt: "alt", Shift: "shift", Meta: "cmd" };

/** Physical modifier keys → side-specific binding names (see crates/shortcuts/src/binding.rs). */
const SIDE_MODIFIERS: Record<string, string> = {
  ControlLeft: "left_ctrl",
  ControlRight: "right_ctrl",
  AltLeft: "left_option",
  AltRight: "right_option",
  ShiftLeft: "left_shift",
  ShiftRight: "right_shift",
  MetaLeft: "left_command",
  MetaRight: "right_command",
};

/** True for a physical modifier key (KeyboardEvent.code). */
export const isModifierCode = (code: string) => code in SIDE_MODIFIERS;

/**
 * Binding for a modifier-only shortcut (e.g. press and release Right Option →
 * "right_option"), from the physical modifier keys that were held together.
 * Returns null when none of them is a modifier.
 */
export function modifierOnlyBinding(codes: Iterable<string>): string | null {
  const order = Object.keys(SIDE_MODIFIERS);
  const parts = [...new Set(codes)]
    .filter(isModifierCode)
    .sort((a, b) => order.indexOf(a) - order.indexOf(b))
    .map((c) => SIDE_MODIFIERS[c]);
  return parts.length ? parts.join("+") : null;
}

/**
 * Turn a keydown into a binding string like "ctrl+alt+d". Returns null while
 * only modifiers are held (the user is still composing the shortcut).
 */
export function bindingFromKeyEvent(e: {
  key: string;
  code: string;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  metaKey: boolean;
}): string | null {
  if (e.key in MODIFIER_KEYS) return null;
  const parts: string[] = [];
  if (e.ctrlKey) parts.push("ctrl");
  if (e.altKey) parts.push("alt");
  if (e.shiftKey) parts.push("shift");
  if (e.metaKey) parts.push("cmd");
  // Use the physical key so alt/shift combinations do not produce symbols.
  let key: string;
  if (/^Key[A-Z]$/.test(e.code)) key = e.code.slice(3).toLowerCase();
  else if (/^Digit[0-9]$/.test(e.code)) key = e.code.slice(5);
  else if (/^F([1-9]|1[0-9]|2[0-4])$/.test(e.code)) key = e.code.toLowerCase();
  else {
    const named: Record<string, string> = {
      Space: "space",
      Enter: "return",
      Tab: "tab",
      Escape: "escape",
      Backspace: "delete",
      Delete: "forwarddelete",
      Home: "home",
      End: "end",
      PageUp: "pageup",
      PageDown: "pagedown",
      ArrowLeft: "left",
      ArrowRight: "right",
      ArrowUp: "up",
      ArrowDown: "down",
      Minus: "minus",
      Equal: "equal",
      BracketLeft: "leftbracket",
      BracketRight: "rightbracket",
      Backslash: "backslash",
      Semicolon: "semicolon",
      Quote: "quote",
      Comma: "comma",
      Period: "period",
      Slash: "slash",
      Backquote: "grave",
    };
    key = named[e.code] ?? e.key.toLowerCase();
  }
  parts.push(key);
  return parts.join("+");
}
