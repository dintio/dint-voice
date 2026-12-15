// Typed wrappers for the free local AI models (apps/desktop/src/local_ai.rs).
import type {
  FoundModel,
  FoundModels,
  LocalDownloadProgress,
  LocalModel,
  LocalModelList,
  LocalModels,
  RatingsSource,
  SpeechRating,
  TaskRating,
  TaskUse,
} from "../gen/types";
import { invoke } from "../ipc";

export type {
  FoundModel,
  FoundModels,
  LocalDownloadProgress,
  LocalModel,
  LocalModelList,
  LocalModels,
  RatingsSource,
  SpeechRating,
  TaskRating,
  TaskUse,
};

/** Provider id of the built-in local models in AI settings. */
export const LOCAL_PROVIDER = "dint-local";

export type LlmTask = "cleanup" | "autocorrect" | "summary";

/** What each AI task does, for the Models page and settings. */
export const TASK_INFO: Record<LlmTask, { label: string; short: string; description: string }> = {
  cleanup: {
    label: "Writing cleanup",
    short: "Cleanup",
    description: "Voice modes with an AI step and “Improve with AI”: removes filler words, fixes punctuation, rewrites.",
  },
  autocorrect: {
    label: "Autocorrect",
    short: "Autocorrect",
    description: "Fixes misheard words in a dictation using what is on screen.",
  },
  summary: {
    label: "Meeting summaries",
    short: "Summaries",
    description: "Title, summary and action points after a meeting.",
  },
};

export const LLM_TASKS = Object.keys(TASK_INFO) as LlmTask[];

export const localAiApi = {
  list: () => invoke<LocalModels>("local_models"),
  /** `useFor`: set these tasks to the model once it is downloaded. */
  download: (model: string, useFor: LlmTask[] = []) => invoke<void>("local_model_download", { model, useFor }),
  cancel: () => invoke<void>("local_model_cancel"),
  remove: (model: string) => invoke<LocalModels>("local_model_delete", { model }),
  use: (model: string, tasks: LlmTask[]) => invoke<LocalModels>("local_model_use", { model, tasks }),
  /** Models already on this computer (scan started at first launch). */
  found: (rescan = false) => invoke<FoundModels>("local_models_found", { rescan }),
  /** Use a found model for every AI task. */
  useFound: (provider: string, model: string) => invoke<void>("local_model_use_found", { provider, model }),
  /** Fetch the top models for this computer from Hugging Face now. */
  refresh: () => invoke<LocalModels>("local_models_refresh"),
};

/** "2 h ago" / "just now" / "3 days ago" for a unix-seconds time. */
export function ago(unixSecs: number, nowMs = Date.now()): string {
  const s = Math.max(0, Math.round(nowMs / 1000 - unixSecs));
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  const d = Math.floor(s / 86400);
  return d === 1 ? "1 day ago" : `${d} days ago`;
}

/** Where the model list comes from, for under the list. */
export function listStatus(list: LocalModelList, nowMs = Date.now()): string {
  if (list.refreshing) return "Updating the list from Hugging Face…";
  const base =
    list.source === "online" && list.fetchedAt
      ? `Top models for this computer from Hugging Face, updated ${ago(list.fetchedAt, nowMs)}.`
      : "Built-in list; the top models for this computer are fetched from Hugging Face once a day.";
  return list.error ? `${base} Last update failed: ${list.error}` : base;
}

/** "1.2M" / "35k" / "900" downloads. */
export function formatCount(n: number): string {
  if (n >= 1e6) return `${(n / 1e6).toFixed(n >= 1e7 ? 0 : 1)}M`;
  if (n >= 1e3) return `${Math.round(n / 1e3)}k`;
  return String(n);
}

/** One line for a model in a picker: "#1 Qwen4 35B · 21.0 GB · downloaded". */
export function modelLabel(m: LocalModel): string {
  const rank = m.rank ? `#${m.rank} ` : "";
  const state = m.installed ? "downloaded" : `download ${formatSize(m.sizeBytes)}`;
  return `${rank}${m.name} · ${state}${m.recommended ? " · recommended" : ""}`;
}

/** "1.3 GB" / "530 MB". */
export function formatSize(bytes: number): string {
  const gb = bytes / 1e9;
  return gb >= 1 ? `${gb.toFixed(1)} GB` : `${Math.round(bytes / 1e6)} MB`;
}

/** "#16 of 210": place among the open models on the leaderboard. */
export function ratingLabel(r: TaskRating): string {
  return `#${r.rank} of ${r.of}`;
}

export type RatingGrade = "great" | "good" | "fair";

/** Top tenth of the open models: great; top third: good; else fair. */
export function ratingGrade(r: TaskRating): RatingGrade {
  const share = r.rank / Math.max(1, r.of);
  return share <= 0.1 ? "great" : share <= 1 / 3 ? "good" : "fair";
}

const pct = (n: number) => `${n.toFixed(1)}%`;

/** "5.7% words wrong (English) · 6.7% (Dutch)". */
export function werLabel(r: SpeechRating): string {
  const nl = r.dutchWer != null ? ` · ${pct(r.dutchWer)} (Dutch)` : "";
  return `${pct(r.englishWer)} words wrong (English)${nl}`;
}

/** "#34 of 80 on the Open ASR Leaderboard" or "From the NVIDIA model card". */
export function speechRankLabel(r: SpeechRating): string {
  return r.rank != null && r.of != null ? `#${r.rank} of ${r.of} on the ${r.source}` : `From the ${r.source}`;
}
