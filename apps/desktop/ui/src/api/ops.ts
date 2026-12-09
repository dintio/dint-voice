// Typed wrappers around the ops commands (apps/desktop/src/ops.rs, control.rs).
import { invoke } from "@tauri-apps/api/core";

export const NOTIFICATIONS_EVENT = "notifications-changed";

/** Notification kinds with their own switch, in display order. */
export const NOTIFICATION_KINDS: { key: string; label: string; hint: string }[] = [
  { key: "recording_started", label: "Recording started", hint: "Meetings; dictation only with banners for dictation on." },
  { key: "recording_stopped", label: "Recording stopped", hint: "Meetings; dictation only with banners for dictation on." },
  { key: "transcript_ready", label: "Transcript or summary ready", hint: "" },
  { key: "corrected", label: "Words corrected", hint: "With an Undo action." },
  { key: "consent_reminder", label: "Consent reminder", hint: "When a meeting starts." },
  { key: "call_detected", label: "Call detected", hint: "Offers to record a call." },
  { key: "sync_done", label: "Sync finished", hint: "" },
  { key: "error", label: "Errors", hint: "Failed dictations, recordings and uploads." },
  { key: "update_available", label: "Update available", hint: "" },
];

export interface QuietHours {
  startMinute: number;
  endMinute: number;
}

export interface NotificationSettings {
  enabled: Record<string, boolean>;
  showText: boolean;
  respectQuiet: boolean;
  dictationBanners: boolean;
  quietHours: QuietHours | null;
}

export interface NotificationEntry {
  id: number;
  at: string;
  kind: string;
  title: string;
  body: string;
  bannered: boolean;
  suppressed: string | null;
}

export interface BundleFile {
  name: string;
  bytes: number;
}

export interface DiagnosticsSettings {
  logLevel: "error" | "warn" | "info" | "debug" | "trace";
  ipcControl: boolean;
  ipcContentAccess: boolean;
}

export interface SystemInfo {
  profile: {
    os: string;
    os_name: string;
    os_version_raw: string;
    arch: string;
    display: string;
    desktop: unknown;
    ram_gb: number;
    cpu: { brand: string; physical_cores: number | null; logical_cores: number };
    locale: string | null;
  };
  features: {
    system_audio: string;
    system_audio_per_app: boolean;
    live_typing_method: string;
    screen_capture: string;
    global_shortcuts: string;
    wayland_portal_shortcuts: boolean;
    os_supported: boolean;
    notes: string[];
  };
  models: { tier: string; live: string; accurate: string; alternatives: string[] };
  logsDir: string;
}

export interface CliInfo {
  path: string | null;
  dataDir: string;
}

export const opsApi = {
  getNotificationSettings: () => invoke<NotificationSettings>("get_notification_settings"),
  setNotificationSettings: (settings: NotificationSettings) =>
    invoke<NotificationSettings>("set_notification_settings", { settings }),
  notificationHistory: () => invoke<NotificationEntry[]>("notification_history"),
  clearNotificationHistory: () => invoke<void>("clear_notification_history"),
  notifyUpdateAvailable: (version: string) => invoke<void>("notify_update_available", { version }),
  diagnosticsPreview: (includePluginOutput: boolean) =>
    invoke<BundleFile[]>("diagnostics_preview", { includePluginOutput }),
  /** Opens a save dialog when `dest` is omitted. Resolves to the saved path, or null when cancelled. */
  diagnosticsBundle: (includePluginOutput: boolean, dest?: string) =>
    invoke<string | null>("diagnostics_bundle", { dest, includePluginOutput }),
  openLogsFolder: () => invoke<void>("open_logs_folder"),
  systemInfo: () => invoke<SystemInfo>("system_info"),
  getDiagnosticsSettings: () => invoke<DiagnosticsSettings>("get_diagnostics_settings"),
  setDiagnosticsSettings: (settings: DiagnosticsSettings) =>
    invoke<DiagnosticsSettings>("set_diagnostics_settings", { settings }),
  cliPath: () => invoke<CliInfo>("cli_path"),
};

export function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`;
}

export function minutesToTime(m: number): string {
  return `${String(Math.floor(m / 60)).padStart(2, "0")}:${String(m % 60).padStart(2, "0")}`;
}

export function timeToMinutes(t: string): number | null {
  const m = /^(\d{1,2}):(\d{2})$/.exec(t);
  if (!m) return null;
  const h = Number(m[1]);
  const min = Number(m[2]);
  return h < 24 && min < 60 ? h * 60 + min : null;
}
