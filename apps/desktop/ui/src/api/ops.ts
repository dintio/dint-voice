// Typed wrappers around the ops commands (apps/desktop/src/ops.rs, control.rs).
import type {
  BundleFile,
  CliInfo,
  DiagnosticsSettings,
  NotificationEntry,
  NotificationSettings,
  SystemInfo,
} from "../gen/types";
import { invoke } from "../ipc";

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

export type {
  BundleFile,
  CliInfo,
  DiagnosticsSettings,
  NotificationEntry,
  NotificationSettings,
  QuietHours,
  SystemInfo,
} from "../gen/types";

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
