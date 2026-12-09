// Typed wrappers around the sync commands (apps/desktop/src/sync.rs).
import type { SyncSettings, SyncStatus } from "../gen/types";
import { invoke } from "../ipc";

export type { SyncEntry, SyncReport, SyncSettings, SyncStatus } from "../gen/types";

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
