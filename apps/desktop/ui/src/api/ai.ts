// Typed wrappers for AI, voice mode, history and vocabulary commands
// (apps/desktop/src/ai/mod.rs and commands.rs). Keys are write-only.
import { invoke } from "@tauri-apps/api/core";
import type { Dictation } from "../api";

export const AI_CHANGED_EVENT = "ai-changed";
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

export interface TaskOverride {
  provider: string;
  model: string;
}

export interface AiSettings {
  provider: string;
  baseUrl: string;
  model: string;
  tasks: Record<string, TaskOverride>;
  sttEngine: "local" | "cloud";
  sttCloud: string;
  sttCloudModel: string;
  sttBaseUrl: string;
  sttConsent: boolean;
  localOnly: boolean;
  cleanupBudgetMs: number;
  maxLengthChange: number;
  cliproxyEnabled: boolean;
  cliproxyBaseUrl: string;
}

export interface Provider {
  id: string;
  name: string;
  defaultBaseUrl: string;
  needsKey: boolean;
  local: boolean;
  experimental: boolean;
}

export interface AiState {
  settings: AiSettings;
  providers: Provider[];
  sttProviders: string[];
  keys: Record<string, boolean>;
  errors: Record<string, string>;
  secretBackend: string | null;
}

export interface ModelInfo {
  id: string;
  name: string;
}

export interface TestResult {
  ok: boolean;
  message: string;
}

export type KeyScope = "llm" | "stt";

// ----- voice modes -----

export type InsertMode = "live" | "after_release" | "clipboard" | "none";

export interface VoiceMode {
  id: string;
  name: { en: string; nl: string };
  icon?: string | null;
  language: string;
  engine?: string | null;
  model?: string | null;
  processors?: { id: string; enabled: boolean; params?: Record<string, unknown> }[];
  llm?: { provider?: string | null; model?: string | null; prompt: string } | null;
  insert: { mode: InsertMode; trailing: "space" | "newline" | "nothing"; press_enter: boolean };
  style?: "formal" | "casual" | null;
}

export type AppMatchKind = "bundle_id" | "exe" | "url_host" | "window_title";
/** Serialized as `{ bundle_id: "com.apple.mail", mode: "email" }`. */
export type AppRule = { mode: string } & Partial<Record<AppMatchKind, string>>;

export interface ModesState {
  modes: VoiceMode[];
  builtinIds: string[];
  defaultMode: string;
  autoSelect: boolean;
  overrideMode: string | null;
}

export interface ModeTestResult {
  prompt: string | null;
  output: string | null;
  error: string | null;
}

// ----- history -----

export interface HistoryFilter {
  search?: string;
  voiceMode?: string;
  app?: string;
  language?: string;
  from?: string;
  to?: string;
  limit?: number;
  offset?: number;
}

export interface HistoryItem extends Dictation {
  voiceMode: string | null;
  engine: string | null;
  snippet: string | null;
  versions: number;
}

export interface HistoryPage {
  items: HistoryItem[];
  total: number;
  nextOffset: number | null;
  apps: string[];
}

export interface TextVersion {
  seq: number;
  text: string;
  source: "original" | "edit" | "llm" | "retranscribe" | "sync";
  createdAt: string;
}

// ----- vocabulary -----

export interface DictionaryEntry {
  id?: string | null;
  term: string;
  variants: string[];
  learned?: boolean;
}

export interface Snippet {
  id?: string | null;
  trigger: string;
  expansion: string;
}

export interface Vocabulary {
  dictionary: DictionaryEntry[];
  snippets: Snippet[];
}

export interface CsvImport {
  terms: number;
  snippets: number;
  skipped: number;
}

export type LoginProvider = "claude" | "codex" | "gemini" | "antigravity" | "copilot" | "xai" | "kimi";
export type AuthStatus = "pending" | "ok" | { error: string };
export type Subscription = "claude" | "codex";
export interface SubscriptionAccount {
  subscription: Subscription;
  name: string;
  email: string | null;
}
export interface SubscriptionLogin {
  state: string;
  url: string;
  redirectPrefix: string;
}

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
    invoke<{ state: string; url: string }>("cliproxy_login_start", { provider }),
  cliproxyLoginStatus: (login: string) => invoke<AuthStatus>("cliproxy_login_status", { login }),
  cliproxyAccounts: () =>
    invoke<{ name: string; provider: string | null; email: string | null; disabled: boolean }[]>("cliproxy_accounts"),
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
  importFile: () => invoke<{ modes: number; rules: number } | null>("import_modes"),
  importText: (text: string) => invoke<{ modes: number; rules: number }>("import_modes_text", { text }),
  export: (ids: string[] | null, save: boolean) =>
    invoke<{ toml: string; path: string | null }>("export_modes", { ids, save }),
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

export function ruleKind(r: AppRule): AppMatchKind {
  return (["url_host", "bundle_id", "exe", "window_title"] as AppMatchKind[]).find((k) => r[k] !== undefined) ?? "bundle_id";
}
