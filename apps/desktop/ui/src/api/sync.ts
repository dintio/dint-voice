// Typed wrappers around the sync commands (apps/desktop/src/sync.rs).
import { invoke } from "@tauri-apps/api/core";

export const SYNC_STATUS_EVENT = "sync-status";

export type SyncTarget = "folder" | "http";

export interface SyncSettings {
  enabled: boolean;
  target: SyncTarget | null;
  folder: string | null;
  url: string | null;
  items: Record<string, boolean>;
  hasToken: boolean;
}

export interface SyncReport {
  uploaded: number;
  deduplicated: number;
  retrying: number;
  failed: number;
  bytesSent: number;
}

export interface SyncEntry {
  id: string;
  name: string;
  size: number;
  offset: number;
  status: "pending" | "uploading" | "done" | "failed" | "cancelled";
  attempts: number;
  lastError: string | null;
}

export interface SyncStatus {
  enabled: boolean;
  configured: boolean;
  running: boolean;
  lastRun: string | null;
  lastReport: SyncReport | null;
  lastError: string | null;
  open: SyncEntry[];
}

export const SYNC_ITEMS: { key: string; label: string; hint: string }[] = [
  { key: "dictations", label: "Dictations", hint: "Text only." },
  { key: "meetings", label: "Meeting transcripts", hint: "" },
  { key: "vocabulary", label: "Vocabulary", hint: "" },
  { key: "modes", label: "Modes", hint: "" },
  { key: "preferences", label: "Preferences", hint: "Never secrets." },
  { key: "meeting_audio", label: "Meeting audio", hint: "Audio leaves this device. Also covers video." },
  { key: "dictation_audio", label: "Dictation audio", hint: "Audio leaves this device." },
  { key: "speaker_profiles", label: "Speaker profiles", hint: "Biometric data." },
];

export const syncApi = {
  getSettings: () => invoke<SyncSettings>("get_sync_settings"),
  setSettings: (settings: SyncSettings) => invoke<SyncSettings>("set_sync_settings", { settings }),
  pickFolder: () => invoke<string | null>("pick_sync_folder"),
  /** Empty token removes it. Resolves to whether a token is stored. */
  setToken: (token: string) => invoke<boolean>("set_sync_token", { token }),
  status: () => invoke<SyncStatus>("sync_status"),
  syncNow: () => invoke<SyncStatus>("sync_now"),
  testConnection: () => invoke<string>("test_connection"),
};
