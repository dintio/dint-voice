import { describe, expect, it } from "vitest";
import type { LocalModel, LocalModelList } from "../gen/types";
import { ago, formatCount, listStatus, modelLabel } from "./localAi";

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
