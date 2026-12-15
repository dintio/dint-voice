import { describe, expect, it } from "vitest";
import type { LocalModel, LocalModelList, SpeechRating, TaskRating } from "../gen/types";
import {
  ago,
  formatCount,
  listStatus,
  modelLabel,
  ratingGrade,
  ratingLabel,
  speechRankLabel,
  werLabel,
} from "./localAi";

const now = 1_800_000_000_000;
const list = (over: Partial<LocalModelList> = {}): LocalModelList => ({
  source: "online",
  fetchedAt: now / 1000 - 2 * 3600,
  refreshing: false,
  error: null,
  ...over,
});

describe("listStatus", () => {
  it("says the list is the online top list and how fresh it is", () => {
    expect(listStatus(list(), now)).toBe("Top models for this computer from Hugging Face, updated 2 h ago.");
  });
  it("falls back to the built-in list and reports a failed update", () => {
    const s = listStatus(list({ source: "builtin", fetchedAt: null, error: "HTTP 503" }), now);
    expect(s).toContain("Built-in list");
    expect(s).toContain("Last update failed: HTTP 503");
  });
  it("shows a running refresh", () => {
    expect(listStatus(list({ refreshing: true }), now)).toContain("Updating");
  });
});

describe("ago / formatCount / modelLabel", () => {
  it("formats times and counts", () => {
    expect(ago(now / 1000 - 10, now)).toBe("just now");
    expect(ago(now / 1000 - 600, now)).toBe("10 min ago");
    expect(ago(now / 1000 - 86400, now)).toBe("1 day ago");
    expect(ago(now / 1000 - 3 * 86400, now)).toBe("3 days ago");
    expect(formatCount(28_462_711)).toBe("28M");
    expect(formatCount(1_500_000)).toBe("1.5M");
    expect(formatCount(35_400)).toBe("35k");
    expect(formatCount(900)).toBe("900");
  });
  it("labels a ranked model with its download state", () => {
    const m = { name: "Qwen4 35B-A3B", rank: 1, installed: false, sizeBytes: 21e9, recommended: true } as LocalModel;
    expect(modelLabel(m)).toBe("#1 Qwen4 35B-A3B · download 21.0 GB · recommended");
    expect(modelLabel({ ...m, rank: null, installed: true, recommended: false })).toBe("Qwen4 35B-A3B · downloaded");
  });
});

describe("ratings", () => {
  const r = (task: string, rank: number, of = 230): TaskRating => ({
    task,
    score: 1400,
    rank,
    of,
    votes: 1000,
    name: "Qwen3.8-27B",
  });

  it("shows the place among open models", () => {
    expect(ratingLabel(r("summary", 16, 210))).toBe("#16 of 210");
  });

  it("grades a place: top tenth great, top third good, else fair", () => {
    expect(ratingGrade(r("cleanup", 10, 230))).toBe("great");
    expect(ratingGrade(r("cleanup", 23, 230))).toBe("great");
    expect(ratingGrade(r("cleanup", 70, 230))).toBe("good");
    expect(ratingGrade(r("cleanup", 129, 230))).toBe("fair");
  });

  it("describes a speech model's word error rate", () => {
    const s: SpeechRating = {
      englishWer: 5.654,
      dutchWer: 6.69,
      rank: 34,
      of: 80,
      source: "Open ASR Leaderboard",
      sourceUrl: "https://huggingface.co/spaces/hf-audio/open_asr_leaderboard",
      asOf: "2026-12-12",
      englishSets: "AMI, …",
    };
    expect(werLabel(s)).toBe("5.7% words wrong (English) · 6.7% (Dutch)");
    expect(werLabel({ ...s, dutchWer: null })).toBe("5.7% words wrong (English)");
    expect(speechRankLabel(s)).toBe("#34 of 80 on the Open ASR Leaderboard");
    expect(speechRankLabel({ ...s, rank: null, of: null, source: "NVIDIA model card" })).toBe(
      "From the NVIDIA model card",
    );
  });
});
