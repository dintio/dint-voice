// Typed wrappers for the free local AI models (apps/desktop/src/local_ai.rs).
import type { FoundModel, FoundModels, LocalDownloadProgress, LocalModel, LocalModels, TaskUse } from "../gen/types";
import { invoke } from "../ipc";

export type { FoundModel, FoundModels, LocalDownloadProgress, LocalModel, LocalModels, TaskUse };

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
};

/** "1.3 GB" / "530 MB". */
export function formatSize(bytes: number): string {
  const gb = bytes / 1e9;
  return gb >= 1 ? `${gb.toFixed(1)} GB` : `${Math.round(bytes / 1e6)} MB`;
}
