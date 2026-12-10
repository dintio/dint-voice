// Typed wrappers for AI, voice mode, history and vocabulary commands
// (apps/desktop/src/ai/mod.rs and commands.rs). Keys are write-only.
import type {
  AiSettings,
  AiState,
  AppRule,
  AuthFile,
  AuthStatus,
  CsvImport,
  Dictation,
  DictionaryEntry,
  ExportResult,
  HistoryFilter,
  HistoryPage,
  ImportResult,
  LoginStart,
  ModelInfo,
  Subscription,
  SubscriptionAccount,
  SubscriptionLogin,
  ModesState,
  ModeTestResult,
  Snippet,
  TestResult,
  TextVersion,
  VoiceMode,
  Vocabulary,
} from "../gen/types";
import { invoke } from "../ipc";
export const LANGUAGES = ["auto", "nl", "en", "de", "fr", "es"] as const;
export const LANGUAGE_NAMES: Record<string, string> = {
  auto: "Automatic",
  nl: "Dutch",
  en: "English",
  de: "German",
  fr: "French",
  es: "Spanish",
};
export const TASKS = ["cleanup", "autocorrect", "summary"] as const;

export type KeyScope = "llm" | "stt";

export type {
  AiSettings,
  AiState,
  AppRule,
  AuthFile,
  AuthStatus,
  CsvImport,
  DictionaryEntry,
  HistoryFilter,
  HistoryItem,
  HistoryPage,
  InsertMode,
  ModelInfo,
  ModesState,
  ModeTestResult,
  Provider,
  Snippet,
  Subscription,
  SubscriptionAccount,
  SubscriptionLogin,
  TaskOverride,
  TestResult,
  TextVersion,
  VoiceMode,
  Vocabulary,
} from "../gen/types";

export type AppMatchKind = "bundle_id" | "exe" | "url_host" | "window_title";
export type LoginProvider = "claude" | "codex" | "gemini" | "antigravity" | "copilot" | "xai" | "kimi";

export const aiApi = {
  get: () => invoke<AiState>("ai_settings_get"),
  set: (settings: AiSettings) => invoke<AiState>("ai_settings_set", { settings }),
  setKey: (scope: KeyScope, provider: string, key: string) => invoke<void>("set_api_key", { scope, provider, key }),
  hasKey: (scope: KeyScope, provider: string) => invoke<boolean>("has_api_key", { scope, provider }),
  deleteKey: (scope: KeyScope, provider: string) => invoke<boolean>("delete_api_key", { scope, provider }),
  listModels: (provider?: string, baseUrl?: string) => invoke<ModelInfo[]>("list_models", { provider, baseUrl }),
  test: (provider?: string, baseUrl?: string, model?: string) =>
    invoke<TestResult>("test_provider", { provider, baseUrl, model }),
  complete: (task: string, text: string) => invoke<string>("ai_complete", { task, text }),
  cliproxyLoginStart: (provider: LoginProvider) =>
    invoke<LoginStart>("cliproxy_login_start", { provider }),
  cliproxyLoginStatus: (login: string) => invoke<AuthStatus>("cliproxy_login_status", { login }),
  cliproxyAccounts: () =>
    invoke<AuthFile[]>("cliproxy_accounts"),
  cliproxyRemove: (name: string) => invoke<void>("cliproxy_remove", { name }),
  subscriptionLoginStart: (subscription: Subscription) =>
    invoke<SubscriptionLogin>("subscription_login_start", { subscription }),
  subscriptionLoginFinish: (login: string, pasted: string) =>
    invoke<SubscriptionAccount>("subscription_login_finish", { login, pasted }),
  subscriptionLoginOpen: (login: string) => invoke<void>("subscription_login_open", { login }),
  subscriptionAccounts: () => invoke<SubscriptionAccount[]>("subscription_accounts"),
  subscriptionLogout: (subscription: Subscription) => invoke<boolean>("subscription_logout", { subscription }),
};

export const modesApi = {
  list: () => invoke<ModesState>("list_modes"),
  save: (mode: VoiceMode) => invoke<ModesState>("save_mode", { mode }),
  remove: (id: string) => invoke<ModesState>("delete_mode", { id }),
  rules: () => invoke<AppRule[]>("list_rules"),
  saveRules: (rules: AppRule[]) => invoke<AppRule[]>("save_rules", { rules }),
  importFile: () => invoke<ImportResult | null>("import_modes"),
  importText: (text: string) => invoke<ImportResult>("import_modes_text", { text }),
  export: (ids: string[] | null, save: boolean) =>
    invoke<ExportResult>("export_modes", { ids, save }),
  setDefault: (id: string) => invoke<ModesState>("set_default_mode", { id }),
  setOverride: (id: string | null) => invoke<ModesState>("set_mode_override", { id }),
  test: (mode: VoiceMode, text: string, run: boolean) => invoke<ModeTestResult>("test_mode", { mode, text, run }),
};

export const historyApi = {
  page: (filter: HistoryFilter) => invoke<HistoryPage>("history_page", { filter }),
  versions: (id: string) => invoke<TextVersion[]>("dictation_versions", { id }),
  update: (id: string, text: string) => invoke<Dictation>("update_dictation_text", { id, text }),
  copy: (id: string) => invoke<void>("copy_dictation", { id }),
  paste: (id: string) => invoke<string>("paste_dictation", { id }),
  improve: (id: string) => invoke<Dictation>("improve_dictation", { id }),
  export: (filter: HistoryFilter, format: "txt" | "md") =>
    invoke<string | null>("export_dictations", { filter, format }),
};

export const vocabularyApi = {
  list: () => invoke<Vocabulary>("list_vocabulary"),
  saveEntry: (entry: DictionaryEntry) => invoke<Vocabulary>("save_dictionary_entry", { entry }),
  deleteEntry: (id: string) => invoke<Vocabulary>("delete_dictionary_entry", { id }),
  deleteSnippet: (id: string) => invoke<Vocabulary>("delete_snippet", { id }),
  saveSnippet: (snippet: Snippet) => invoke<Vocabulary>("save_snippet", { snippet }),
  importCsv: (text?: string) => invoke<CsvImport | null>("import_vocabulary_csv", { text: text ?? null }),
  exportCsv: () => invoke<string | null>("export_vocabulary_csv"),
};

export function modeName(m: VoiceMode | undefined, fallback = ""): string {
  return m ? m.name.en || m.name.nl || m.id : fallback;
}

/** Rules serialize as `{ bundle_id: "com.apple.mail", mode: "email" }`; this views one as a record. */
const matchFields = (r: AppRule) => r as Partial<Record<AppMatchKind, string>>;

export function ruleKind(r: AppRule): AppMatchKind {
  return (["url_host", "bundle_id", "exe", "window_title"] as AppMatchKind[]).find((k) => matchFields(r)[k] !== undefined) ?? "bundle_id";
}

/** The pattern of a rule (`com.apple.mail`, `*.slack.com`, …). */
export function rulePattern(r: AppRule): string {
  return matchFields(r)[ruleKind(r)] ?? "";
}
