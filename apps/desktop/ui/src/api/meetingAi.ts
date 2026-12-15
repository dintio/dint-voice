// AI buttons on a meeting page (summarize, action points, ...): which model
// runs them, and what to download when there is none (pure; tested).
import type { AiState, LocalModels } from "../gen/types";
import { invoke } from "../ipc";
import { LOCAL_PROVIDER, type LlmTask } from "./localAi";

export type MeetingAction = "summary" | "action_items" | "decisions" | "follow_up";

export const MEETING_ACTIONS: { id: MeetingAction; label: string; title: string }[] = [
  { id: "summary", label: "Summarize", title: "Summary, decisions and action points; saved with the meeting" },
  { id: "action_items", label: "Action points", title: "Who does what, and by when" },
  { id: "decisions", label: "Decisions", title: "What was decided" },
  { id: "follow_up", label: "Follow-up email", title: "A draft email to the participants" },
];

/**
 * Tasks a click sets to the local model: meeting summaries only. Dictation
 * cleanup / autocorrect stay as the user set them (also when switched off).
 */
export const MEETING_AI_TASKS: LlmTask[] = ["summary"];

export const meetingAiApi = {
  /** Runs with the model of the `summary` task; `summary` also saves the notes. */
  run: (id: string, action: MeetingAction) => invoke<string>("meeting_ai_action", { id, action }),
};

/** What clicking an AI button does now. */
export type AiReadiness =
  /** Settings not loaded yet. */
  | { kind: "loading" }
  | { kind: "ready" }
  /** A local model is downloaded but not set for summaries: use it. */
  | { kind: "use"; model: string; name: string }
  /** Download the recommended local model, then use it. */
  | { kind: "download"; model: string; name: string; sizeBytes: number }
  /** Already downloading (from here or the Models page). */
  | { kind: "downloading"; model: string }
  /** Nothing a click can fix: set up a provider (Models page / Settings → AI). */
  | { kind: "setup"; reason: string };

/**
 * Whether the meeting AI buttons can run (`summary` task), and if not, which
 * local model a click should use or download.
 */
export function aiReadiness(ai: AiState | null, local: LocalModels | null, downloading: string | null): AiReadiness {
  if (!ai || !local) return { kind: "loading" };
  const summary = local.tasks.find((t) => t.task === "summary");
  const current = summary?.provider === LOCAL_PROVIDER ? summary.model : null;
  const currentInstalled = current !== null && local.models.some((m) => m.id === current && m.installed);
  if (!ai.errors.summary && (current === null || currentInstalled)) return { kind: "ready" };
  if (downloading) return { kind: "downloading", model: downloading };
  const reason = ai.errors.summary ?? "No AI model is set up for meeting summaries";
  // Summaries already use a downloaded local model that still fails (e.g. the
  // engine is missing): switching to it again would not help.
  if (currentInstalled || !local.supported) return { kind: "setup", reason };
  const installed = local.models.filter((m) => m.installed);
  const use = installed.find((m) => m.recommended) ?? installed[0];
  if (use) return { kind: "use", model: use.id, name: use.name };
  const pick = local.models.find((m) => m.recommended) ?? local.models[0];
  if (!pick) return { kind: "setup", reason: "No local model is available for this computer" };
  return { kind: "download", model: pick.id, name: pick.name, sizeBytes: pick.sizeBytes };
}
