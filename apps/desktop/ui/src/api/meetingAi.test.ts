import { describe, expect, it } from "vitest";
import type { AiState, LocalModel, LocalModels, TaskUse } from "../gen/types";
import { aiReadiness, tasksFor } from "./meetingAi";

const model = (id: string, over: Partial<LocalModel> = {}): LocalModel =>
  ({ id, name: id.toUpperCase(), sizeBytes: 2.5e9, installed: false, recommended: false, ...over }) as LocalModel;

const local = (models: LocalModel[], tasks: TaskUse[] = [], over: Partial<LocalModels> = {}): LocalModels =>
  ({ supported: true, models, tasks, downloading: null, ...over }) as LocalModels;

const ai = (errors: Record<string, string> = {}): AiState => ({ errors }) as AiState;
const noAi = ai({ summary: "No AI provider configured" });
const none: TaskUse[] = ["cleanup", "autocorrect", "summary"].map((task) => ({ task, provider: "", model: "" }));

describe("aiReadiness", () => {
  it("is ready when the summary task resolves", () => {
    const l = local([], [{ task: "summary", provider: "openai", model: "gpt" }]);
    expect(aiReadiness(ai(), l, null)).toEqual({ kind: "ready" });
  });

  it("downloads the recommended local model when there is no AI", () => {
    const l = local([model("small"), model("rec", { recommended: true })], none);
    expect(aiReadiness(noAi, l, null)).toEqual({
      kind: "download",
      model: "rec",
      name: "REC",
      sizeBytes: 2.5e9,
      tasks: ["cleanup", "autocorrect", "summary"],
    });
  });

  it("uses an already downloaded model instead of downloading another", () => {
    const l = local([model("rec", { recommended: true }), model("have", { installed: true })], none);
    expect(aiReadiness(noAi, l, null)).toMatchObject({ kind: "use", model: "have" });
  });

  it("is not ready when summaries point at a local model that is not downloaded", () => {
    const l = local([model("gone", { recommended: true })], [{ task: "summary", provider: "dint-local", model: "gone" }]);
    expect(aiReadiness(ai(), l, null)).toMatchObject({ kind: "download", model: "gone" });
  });

  it("waits for a running download", () => {
    expect(aiReadiness(noAi, local([model("rec", { recommended: true })], none), "rec")).toEqual({
      kind: "downloading",
      model: "rec",
    });
  });

  it("asks for setup when local models are not supported here", () => {
    const r = aiReadiness(noAi, local([model("rec")], none, { supported: false }), null);
    expect(r).toEqual({ kind: "setup", reason: "No AI provider configured" });
  });
});

describe("tasksFor", () => {
  it("keeps tasks that already use another provider", () => {
    const tasks: TaskUse[] = [
      { task: "cleanup", provider: "openai", model: "gpt" },
      { task: "autocorrect", provider: "", model: "" },
      { task: "summary", provider: "", model: "" },
    ];
    expect(tasksFor(local([], tasks), "rec")).toEqual(["autocorrect", "summary"]);
  });
});
