// AI buttons on a meeting page (summarize, action points, ...): which model
// runs them, and what to download when there is none (pure; tested).
import type { AiState, LocalModels } from "../gen/types";
import { invoke } from "../ipc";
import { LLM_TASKS, LOCAL_PROVIDER, type LlmTask } from "./localAi";

export type MeetingAction = "summary" | "action_items" | "decisions" | "follow_up";

export const MEETING_ACTIONS: { id: MeetingAction; label: string; title: string }[] = [
  { id: "summary", label: "Summarize", title: "Summary, decisions and action points; saved with the meeting" },
  { id: "action_items", label: "Action points", title: "Who does what, and by when" },
  { id: "decisions", label: "Decisions", title: "What was decided" },
  { id: "follow_up", label: "Follow-up email", title: "A draft email to the participants" },
];

export const meetingAiApi = {
  /** Runs with the model of the `summary` task; `summary` also saves the notes. */
  run: (id: string, action: MeetingAction) => invoke<string>("meeting_ai_action", { id, action }),
};

/** What clicking an AI button does now. */
export type AiReadiness =
  | { kind: "ready" }
  /** A local model is downloaded but not set for summaries: use it. */
  | { kind: "use"; model: string; name: string; tasks: LlmTask[] }
  /** Download the recommended local model, then use it. */
  | { kind: "download"; model: string; name: string; sizeBytes: number; tasks: LlmTask[] }
  /** Already downloading (from here or the Models page). */
  | { kind: "downloading"; model: string }
  /** No local model possible here: set up a provider in Settings → AI. */
  | { kind: "setup"; reason: string };

/**
 * Whether the meeting AI buttons can run (`summary` task), and if not, which
 * local model a click should use or download.
 */
export function aiReadiness(ai: AiState | null, local: LocalModels | null, downloading: string | null): AiReadiness {
  const summary = local?.tasks.find((t) => t.task === "summary");
  const usesLocal = summary?.provider === LOCAL_PROVIDER;
  const localMissing = usesLocal && !local?.models.some((m) => m.id === summary.model && m.installed);
  if (ai && !ai.errors.summary && !localMissing) return { kind: "ready" };
  if (downloading) return { kind: "downloading", model: downloading };
  if (!local || !local.supported) {
    return { kind: "setup", reason: ai?.errors.summary ?? "No AI model is set up for meeting summaries" };
  }
  const installed = local.models.find((m) => m.installed && m.recommended) ?? local.models.find((m) => m.installed);
  if (installed) return { kind: "use", model: installed.id, name: installed.name, tasks: tasksFor(local, installed.id) };
  const pick = local.models.find((m) => m.recommended) ?? local.models[0];
  if (!pick) return { kind: "setup", reason: "No local model is available for this computer" };
  return { kind: "download", model: pick.id, name: pick.name, sizeBytes: pick.sizeBytes, tasks: tasksFor(local, pick.id) };
}

/**
 * Tasks to set to `model`: summaries, plus tasks that have no AI yet or
 * already use it (the backend un-sets tasks of that model left out).
 */
export function tasksFor(local: LocalModels, model: string): LlmTask[] {
  return LLM_TASKS.filter((t) => {
    if (t === "summary") return true;
    const use = local.tasks.find((u) => u.task === t);
    return !use || !use.provider || (use.provider === LOCAL_PROVIDER && use.model === model);
  });
}
