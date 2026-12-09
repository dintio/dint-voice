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
  quickShortcut: string | null;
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
  setSetting: (key: "ui.theme" | "overlay.enabled" | "overlay.anchor" | "app.keep_running_in_tray", value: unknown) =>
    invoke<void>("set_shell_setting", { key, value }),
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
