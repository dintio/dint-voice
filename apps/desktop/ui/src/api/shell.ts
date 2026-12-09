// Typed wrappers for the shell commands (apps/desktop/src/{windows,lifecycle}.rs).
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type Theme = "system" | "light" | "dark";
export type OverlayAnchor = "caret" | "cursor" | "top_center" | "bottom_center" | "top_right";

export interface ShellSettings {
  theme: Theme;
  overlayEnabled: boolean;
  overlayAnchor: OverlayAnchor;
  keepRunningInTray: boolean;
  autostart: boolean;
  autostartSupported: boolean;
  /** Active quick-action shortcut; null = off. */
  quickShortcut: string | null;
  quickShortcutDefault: string;
  /** Why the quick shortcut does not work (e.g. Accessibility permission). */
  quickShortcutError: string | null;
  /** Shortcut that starts or stops a meeting; null = off. */
  meetingShortcut: string | null;
  meetingShortcutDefault: string;
  /** Why the meeting shortcut does not work. */
  meetingShortcutError: string | null;
}

export type OverlayStateName =
  | "idle"
  | "listening"
  | "processing"
  | "ghost"
  | "suggestion"
  | "corrected"
  | "meeting"
  | "error"
  | "blocked";

export type OverlayButton =
  | "stop"
  | "lock"
  | "apply"
  | "ignore"
  | "undo"
  | "pause_meeting"
  | "resume_meeting"
  | "stop_meeting"
  | "fix";

export interface OverlayView {
  state: OverlayStateName;
  visible: boolean;
  icon: "recording" | "spinner" | "check" | "suggestion" | "error" | "blocked" | "paused" | null;
  text: string;
  level: number | null;
  timer: string | null;
  target_app: string | null;
  buttons: OverlayButton[];
  balloon: { text: string; original: string | null; style: string; buttons: OverlayButton[] } | null;
  clickable: boolean;
  fix_tab: string | null;
}

export type OverlayAction = OverlayButton | "cancel" | "dismiss";

export type QuickAction = "toggle_dictation" | "toggle_meeting" | "paste_last" | "history" | "settings" | "main";

export interface QuickState {
  dictating: boolean;
  meeting: boolean;
  hasLastDictation: boolean;
}

export const shellApi = {
  settings: () => invoke<ShellSettings>("shell_settings"),
  setSetting: (
    key:
      | "ui.theme"
      | "overlay.enabled"
      | "overlay.anchor"
      | "app.keep_running_in_tray"
      | "shortcuts.quick"
      | "shortcuts.meeting",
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
  let unlisten: (() => void) | undefined;
  shellApi
    .settings()
    .then((s) => !disposed && applyTheme(s.theme))
    .catch(() => {});
  listen<string>("theme-changed", (e) => applyTheme(e.payload)).then((u) => (disposed ? u() : (unlisten = u)));
  return () => {
    disposed = true;
    unlisten?.();
  };
}

/** Subscribe to a Tauri event inside a React effect; returns the cleanup. */
export function subscribe<T>(event: string, handler: (payload: T) => void): () => void {
  let disposed = false;
  let unlisten: (() => void) | undefined;
  listen<T>(event, (e) => handler(e.payload)).then((u) => (disposed ? u() : (unlisten = u)));
  return () => {
    disposed = true;
    unlisten?.();
  };
}

const MODIFIER_KEYS: Record<string, string> = { Control: "ctrl", Alt: "alt", Shift: "shift", Meta: "cmd" };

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
