// The Models page shows the speech models next to the chat models, each with its leaderboard rating.
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DictationSetup, LocalModel, LocalModels, SpeechModel } from "../gen/types";

vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("@tauri-apps/plugin-process", () => ({ relaunch: vi.fn() }));
const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));

import { ModelsPage } from "./Models";

const speech = (over: Partial<SpeechModel>): SpeechModel => ({
  id: "x",
  name: "X",
  sizeBytes: 740e6,
  languages: ["en", "nl"],
  streaming: true,
  installed: false,
  default: false,
  rating: null,
  ...over,
});

const setup: DictationSetup = {
  accessibility: true,
  modelInstalled: true,
  model: "nemotron-unified-0.6b-q8",
  shortcut: "right_option",
  shortcutMode: "hold",
  shortcutError: null,
  live: true,
  downloading: false,
  downloadingModel: null,
  models: [
    speech({
      id: "nemotron-unified-0.6b-q8",
      name: "Nemotron Unified 0.6B (live + accurate, 25 languages)",
      installed: true,
      default: true,
      rating: {
        englishWer: 6.55,
        dutchWer: null,
        rank: null,
        of: null,
        source: "NVIDIA model card",
        sourceUrl: "https://huggingface.co/nvidia/nemotron-labs-unified-asr-0.6b",
        asOf: "2026-12-12",
        englishSets: "AMI, Earnings22, GigaSpeech, SPGISpeech, VoxPopuli",
      },
    }),
    speech({
      id: "parakeet-ultra-q8",
      name: "Parakeet Ultra 0.6B (accurate, 25 languages)",
      streaming: false,
      rating: {
        englishWer: 5.65,
        dutchWer: 6.69,
        rank: 34,
        of: 80,
        source: "Open ASR Leaderboard",
        sourceUrl: "https://huggingface.co/spaces/hf-audio/open_asr_leaderboard",
        asOf: "2026-12-12",
        englishSets: "AMI, Earnings22, GigaSpeech, SPGISpeech, VoxPopuli",
      },
    }),
  ],
};

const chat = (over: Partial<LocalModel>): LocalModel => ({
  id: "m",
  name: "M",
  family: "Qwen",
  description: "",
  license: "apache-2.0",
  sizeBytes: 16.6e9,
  minRamGb: 28,
  contextTokens: 32768,
  goodFor: ["summary"],
  recommended: false,
  rank: 1,
  downloads: 1,
  installed: false,
  partialBytes: null,
  usedFor: [],
  ratings: [],
  ...over,
});

const models = (over: Partial<LocalModels> = {}): LocalModels => ({
  supported: true,
  runtimeInstalled: true,
  runtimeVersion: "b1",
  runtimeSizeBytes: 1,
  running: false,
  downloading: null,
  ramGb: 128,
  suggested: "qwen3.8-27b",
  modelsDir: "/tmp/models",
  list: { source: "online", fetchedAt: 1, refreshing: false, error: null },
  tasks: [
    { task: "cleanup", provider: "dint-local", model: "qwen3.8-27b" },
    { task: "autocorrect", provider: "dint-local", model: "qwen3.8-27b" },
    { task: "summary", provider: "dint-local", model: "qwen3.8-27b" },
  ],
  ratings: {
    name: "LMArena text leaderboard",
    url: "https://lmarena.ai/leaderboard/text",
    published: "2026-11-22",
    categories: [
      ["cleanup", "industry_writing_and_literature_and_language"],
      ["autocorrect", "instruction_following"],
      ["summary", "longer_query"],
    ],
  },
  models: [
    chat({
      id: "qwen3.8-27b",
      name: "Qwen3.8-27B",
      ratings: [
        { task: "cleanup", score: 1401, rank: 35, of: 230, votes: 10226, name: "Qwen3.8-27B" },
        { task: "autocorrect", score: 1434, rank: 16, of: 231, votes: 13153, name: "Qwen3.8-27B" },
        { task: "summary", score: 1446, rank: 16, of: 210, votes: 16276, name: "Qwen3.8-27B" },
      ],
    }),
    chat({ id: "qwen4-35b-a3b", name: "Qwen4-35B-A3B", rank: 2 }),
  ],
  ...over,
});

let data: LocalModels;
let speechSetup: DictationSetup;

beforeEach(() => {
  invoke.mockReset();
  data = models();
  speechSetup = setup;
  invoke.mockImplementation(async (cmd: string) => {
    switch (cmd) {
      case "local_models":
        return data;
      case "dictation_setup":
      case "apply_dictation_settings":
        return speechSetup;
      case "ai_settings_get":
        return { settings: { sttEngine: "local", sttConsent: false } };
      default:
        return undefined;
    }
  });
});
afterEach(cleanup);

describe("ModelsPage", () => {
  it("lists the speech models with their word error rate and the one in use", async () => {
    render(<ModelsPage />);
    await screen.findByText("Transcription (speech to text)");
    const ultra = screen.getByText(/Parakeet Ultra 0.6B/).closest("article")!;
    expect(within(ultra).getByText("5.7% words wrong (English) · 6.7% (Dutch)")).toBeTruthy();
    expect(within(ultra).getByText("#34 of 80 on the Open ASR Leaderboard")).toBeTruthy();
    expect(within(ultra).getByRole("button", { name: /Download 740 MB/ })).toBeTruthy();
    const unified = screen.getByText(/Nemotron Unified 0.6B/, { selector: ".card-title" }).closest("article")!;
    expect(within(unified).getByText("In use")).toBeTruthy();
    expect(within(unified).getByText("From the NVIDIA model card")).toBeTruthy();
    // The task overview names the speech model too.
    const overview = screen.getByText("What each task uses").closest<HTMLElement>(".card")!;
    expect(within(overview).getByText("Transcription")).toBeTruthy();
    expect(within(overview).getByText("Nemotron Unified 0.6B (local)")).toBeTruthy();
  });

  it("shows each chat model's place per task, and says when one is not rated", async () => {
    render(<ModelsPage />);
    const q = (await screen.findByText("Qwen3.8-27B", { exact: false, selector: ".card-title" })).closest("article")!;
    const ratings = within(q).getByRole("list", { name: "Leaderboard ratings" });
    // Task order: cleanup, autocorrect, summary.
    expect(within(ratings).getAllByRole("listitem").map((li) => li.textContent)).toEqual([
      "Cleanup#35 of 230",
      "Autocorrect#16 of 231",
      "Summaries#16 of 210",
    ]);
    const other = screen.getByText("Qwen4-35B-A3B", { exact: false, selector: ".card-title" }).closest("article")!;
    expect(within(other).getByText("Not rated on the leaderboard yet.")).toBeTruthy();
    expect(screen.getByText(/LMArena text leaderboard/)).toBeTruthy();
  });

  it("hides per-model ratings until they were fetched", async () => {
    data = models({ ratings: null });
    render(<ModelsPage />);
    await screen.findByText("Qwen4-35B-A3B", { exact: false, selector: ".card-title" });
    await waitFor(() => expect(screen.queryByText("Not rated on the leaderboard yet.")).toBeNull());
    expect(screen.queryByRole("list", { name: "Leaderboard ratings" })).toBeNull();
    expect(screen.getByText(/appear after the list is updated/)).toBeTruthy();
  });

  it("downloads a speech model, uses a downloaded one, and shows when the setup fails", async () => {
    speechSetup = {
      ...setup,
      models: setup.models.map((m) => (m.id === "parakeet-ultra-q8" ? m : { ...m, installed: true })),
      model: "nemotron-unified-0.6b-q8",
    };
    // A third, downloaded but unused model.
    speechSetup.models.push(speech({ id: "parakeet-110m-q8", name: "Parakeet 110M (small, English)", installed: true }));
    render(<ModelsPage />);
    const ultra = (await screen.findByText(/Parakeet Ultra 0.6B/)).closest<HTMLElement>("article")!;
    fireEvent.click(within(ultra).getByRole("button", { name: /Download 740 MB/ }));
    // Not the model in use and another model is downloaded: download only, do not switch.
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("download_model", { model: "parakeet-ultra-q8", select: false }),
    );
    // While it downloads, it can be cancelled and no second download starts.
    expect(within(ultra).getByRole("button", { name: "Cancel" })).toBeTruthy();

    const small = screen.getByText(/Parakeet 110M/).closest<HTMLElement>("article")!;
    fireEvent.click(within(small).getByRole("button", { name: "Use for transcription" }));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("set_setting", { key: "dictation.model", value: "parakeet-110m-q8" }),
    );
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("apply_dictation_settings", undefined));
    cleanup();

    // No speech model yet: the first download becomes the dictation model.
    speechSetup = { ...setup, modelInstalled: false, models: setup.models.map((m) => ({ ...m, installed: false })) };
    render(<ModelsPage />);
    const ultra2 = (await screen.findByText(/Parakeet Ultra 0.6B/)).closest<HTMLElement>("article")!;
    fireEvent.click(within(ultra2).getByRole("button", { name: /Download 740 MB/ }));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("download_model", { model: "parakeet-ultra-q8", select: true }),
    );
    cleanup();

    invoke.mockImplementation(async (cmd: string) => {
      if (cmd === "dictation_setup") throw new Error("engine not loaded");
      if (cmd === "local_models") return data;
      return undefined;
    });
    render(<ModelsPage />);
    expect(await screen.findByText(/engine not loaded/)).toBeTruthy();
    expect(screen.getByText("Transcription (speech to text)")).toBeTruthy();
  });
});

