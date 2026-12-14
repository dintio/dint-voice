// Typed wrappers around the Rust commands (apps/desktop/src/commands.rs).
import type { AppInfo, Dictation, DictationSetup, DictationStatus, Meeting, Plugins, SearchHit } from "./gen/types";
import { invoke } from "./ipc";

export type {
  AppInfo,
  Dictation,
  DictationSetup,
  DictationState,
  DictationStatus,
  DownloadProgress,
  Meeting,
  Plugin,
  Plugins,
  SearchHit,
  SkippedPlugin,
  SpeechModel,
} from "./gen/types";

export type Settings = Record<string, unknown>;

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
  /** `historyOnly`: save to the history without typing (the main window's Start dictation button). */
  startDictation: (historyOnly = false) => invoke<void>("start_dictation", { historyOnly }),
  stopDictation: () => invoke<void>("stop_dictation"),
  cancelDictation: () => invoke<void>("cancel_dictation"),
  dictationSetup: () => invoke<DictationSetup>("dictation_setup"),
  applyDictationSettings: () => invoke<DictationSetup>("apply_dictation_settings"),
  requestAccessibility: () => invoke<boolean>("request_accessibility"),
  /** `select`: make it the dictation model once installed (even if the UI is gone). */
  downloadModel: (model: string, select = false) => invoke<void>("download_model", { model, select }),
  cancelDownload: () => invoke<void>("cancel_download"),
};
