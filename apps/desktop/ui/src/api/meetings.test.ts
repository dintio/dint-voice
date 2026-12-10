import { describe, expect, it } from "vitest";
import type { LiveSegment } from "../gen/types";
import { EMPTY_LIVE, mergeLive } from "./meetings";

const seg = (id: string, startMs: number, text = id): LiveSegment => ({
  id,
  startMs,
  endMs: startMs + 1000,
  track: "microphone",
  speaker: null,
  text,
  final: false,
});

describe("mergeLive", () => {
  it("starts a transcript for a new meeting", () => {
    const next = mergeLive(EMPTY_LIVE, { meetingId: "m1", segments: [seg("a", 0)] });
    expect(next).toEqual({ meetingId: "m1", segments: [seg("a", 0)] });
  });
  it("appends new segments sorted by start time and keeps seen ids", () => {
    const one = mergeLive(EMPTY_LIVE, { meetingId: "m1", segments: [seg("b", 2000)] });
    const two = mergeLive(one, { meetingId: "m1", segments: [seg("a", 0), seg("b", 2000, "changed")] });
    expect(two.segments.map((s) => [s.id, s.text])).toEqual([
      ["a", "a"],
      ["b", "b"],
    ]);
  });
  it("drops the old meeting's segments when another meeting starts", () => {
    const one = mergeLive(EMPTY_LIVE, { meetingId: "m1", segments: [seg("a", 0)] });
    const two = mergeLive(one, { meetingId: "m2", segments: [seg("x", 500)] });
    expect(two).toEqual({ meetingId: "m2", segments: [seg("x", 500)] });
  });
});
