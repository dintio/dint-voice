import { describe, expect, it } from "vitest";
import { clock, errorText, formatBytes, minutesToTime, shortTime, stripCode, timeToMinutes, timecode } from "./utils";

describe("formatBytes", () => {
  it("shows unknown sizes as a dash", () => {
    expect(formatBytes(null)).toBe("–");
    expect(formatBytes(undefined)).toBe("–");
  });
  it("uses binary units", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(1023)).toBe("1023 B");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(5 * 1024 * 1024)).toBe("5.0 MB");
    expect(formatBytes(1.25 * 1024 ** 3)).toBe("1.25 GB");
  });
});

describe("timecode", () => {
  it("formats mm:ss below an hour", () => {
    expect(timecode(0)).toBe("00:00");
    expect(timecode(61_999)).toBe("01:01");
    expect(timecode(59 * 60_000 + 59_000)).toBe("59:59");
  });
  it("formats h:mm:ss from an hour", () => {
    expect(timecode(3_600_000)).toBe("1:00:00");
    expect(timecode(3_600_000 + 5 * 60_000 + 7_000)).toBe("1:05:07");
  });
  it("clamps negative values", () => {
    expect(timecode(-5000)).toBe("00:00");
  });
});

describe("clock", () => {
  it("keeps counting minutes past an hour", () => {
    expect(clock(0)).toBe("00:00");
    expect(clock(75 * 60_000 + 3_000)).toBe("75:03");
  });
});

describe("shortTime", () => {
  it("formats a local timestamp", () => {
    expect(shortTime(new Date(2026, 11, 9, 14, 5).toISOString())).toBe("9 dec 14:05");
  });
  it("is empty for missing or invalid input", () => {
    expect(shortTime(null)).toBe("");
    expect(shortTime("not a date")).toBe("");
  });
});

describe("errorText / stripCode", () => {
  it("handles strings, errors and objects", () => {
    expect(errorText("boom")).toBe("boom");
    expect(errorText(new Error("bad"))).toBe("bad");
    expect(errorText({ code: 1 })).toBe('{"code":1}');
  });
  it("strips a leading error code", () => {
    expect(stripCode("E_CAMERA_PERMISSION: denied")).toBe("denied");
    expect(stripCode("plain")).toBe("plain");
  });
});

describe("quiet hours helpers", () => {
  it("round-trips HH:MM", () => {
    expect(minutesToTime(22 * 60 + 5)).toBe("22:05");
    expect(timeToMinutes("22:05")).toBe(22 * 60 + 5);
    expect(timeToMinutes("7:30")).toBe(7 * 60 + 30);
  });
  it("rejects invalid times", () => {
    expect(timeToMinutes("24:00")).toBeNull();
    expect(timeToMinutes("12:60")).toBeNull();
    expect(timeToMinutes("noon")).toBeNull();
  });
});
