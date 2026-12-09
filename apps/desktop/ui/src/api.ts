// Typed wrappers around the Rust commands (apps/desktop/src/commands.rs).
import { invoke } from "@tauri-apps/api/core";

export interface Dictation {
  id: string;
  createdAt: string;
  rawText: string;
  finalText: string;
  language: string | null;
  targetApp: string | null;
  insertMethod: string | null;
  durationMs: number;
  model: string | null;
}

export interface Meeting {
  id: string;
  title: string;
  startedAt: string;
  endedAt: string | null;
  status: "recording" | "processing" | "ready" | "interrupted" | "failed";
  source: "desktop" | "phone" | "import";
}

export type SearchHit =
  | { kind: "dictation"; id: string; snippet: string; createdAt: string | null; targetApp: string | null }
  | { kind: "segment"; meetingId: string; meetingTitle: string | null; startMs: number; snippet: string };

export interface Plugin {
  id: string;
  name: string;
  version: string;
  description: string;
  authors: string[];
  homepage: string | null;
  builtin: boolean;
  enabled: boolean;
  capabilities: string[];
  permissions: string[];
}

export interface SkippedPlugin {
  path: string;
  id: string | null;
  name: string;
  version: string | null;
  description: string;
  permissions: string[];
  reason: string;
  canEnable: boolean;
}

export interface Plugins {
  loaded: Plugin[];
  skipped: SkippedPlugin[];
  pluginsDir: string;
}

export interface AppInfo {
  name: string;
  version: string;
  dataDir: string;
  database: string;
  audioDir: string;
  pluginsDir: string;
  schemaVersion: number | null;
  os: string;
  arch: string;
  debug: boolean;
  updateCheckAllowed: boolean;
}

export type DictationState = "idle" | "recording" | "transcribing" | "inserted" | "failed";

export interface DictationStatus {
  state: DictationState;
  level?: number;
  dictation?: Dictation;
  message?: string;
}

export type Settings = Record<string, unknown>;

export interface SpeechModel {
  id: string;
  name: string;
  sizeBytes: number;
  languages: string[];
  streaming: boolean;
  installed: boolean;
  default: boolean;
}

export interface DictationSetup {
  accessibility: boolean;
  modelInstalled: boolean;
  model: string;
  shortcut: string;
  shortcutMode: "hold" | "toggle";
  shortcutError: string | null;
  live: boolean;
  models: SpeechModel[];
  downloading: boolean;
  /** Model being downloaded (speech or diarization), if any. */
  downloadingModel: string | null;
}

export interface DownloadProgress {
  model: string;
  downloaded: number;
  total: number | null;
  done: boolean;
  error: string | null;
}

export const AUTO_CHECK_KEY = "updates.auto_check";

export const api = {
  appInfo: () => invoke<AppInfo>("app_info"),
  listDictations: (limit = 200) => invoke<Dictation[]>("list_dictations", { limit }),
  search: (query: string) => invoke<SearchHit[]>("search", { query }),
  deleteDictation: (id: string) => invoke<void>("delete_dictation", { id }),
  listMeetings: () => invoke<Meeting[]>("list_meetings"),
  listPlugins: () => invoke<Plugins>("list_plugins"),
  setPluginEnabled: (id: string, enabled: boolean) => invoke<Plugins>("set_plugin_enabled", { id, enabled }),
  getSettings: (keys?: string[]) => invoke<Settings>("get_settings", { keys }),
  setSetting: (key: string, value: unknown) => invoke<void>("set_setting", { key, value }),
  dictationStatus: () => invoke<DictationStatus>("dictation_status"),
  startDictation: () => invoke<void>("start_dictation"),
  stopDictation: () => invoke<void>("stop_dictation"),
  cancelDictation: () => invoke<void>("cancel_dictation"),
  dictationSetup: () => invoke<DictationSetup>("dictation_setup"),
  applyDictationSettings: () => invoke<DictationSetup>("apply_dictation_settings"),
  requestAccessibility: () => invoke<boolean>("request_accessibility"),
  /** `select`: make it the dictation model once installed (even if the UI is gone). */
  downloadModel: (model: string, select = false) => invoke<void>("download_model", { model, select }),
  cancelDownload: () => invoke<void>("cancel_download"),
};

export function errorText(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e);
}

const MONTHS = ["jan", "feb", "mrt", "apr", "mei", "jun", "jul", "aug", "sep", "okt", "nov", "dec"];

/** Short local timestamp for list rows, e.g. "9 dec 14:05". */
export function shortTime(iso: string | null | undefined): string {
  if (!iso) return "";
  const t = new Date(iso);
  if (Number.isNaN(t.getTime())) return "";
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${t.getDate()} ${MONTHS[t.getMonth()]} ${pad(t.getHours())}:${pad(t.getMinutes())}`;
}

export function clock(ms: number): string {
  const s = Math.floor(ms / 1000);
  return `${String(Math.floor(s / 60)).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}`;
}
