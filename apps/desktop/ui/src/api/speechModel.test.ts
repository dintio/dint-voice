import { describe, expect, it } from "vitest";
import type { DictationSetup, FinishedPayload, MeetingStatus, SpeechModel } from "../gen/types";
import { IDLE_MEETING } from "./meetings";
import { afterMeetingFinished, speechModelNotice } from "./speechModel";

const model = (id: string, installed: boolean): SpeechModel => ({
  id,
  name: id.toUpperCase(),
  sizeBytes: 1e9,
  languages: ["en"],
  streaming: true,
  installed,
  default: false,
  rating: null,
});

const setup = (over: Partial<DictationSetup> = {}): DictationSetup => ({
  accessibility: true,
  modelInstalled: false,
  model: "nemo",
  shortcut: "right_option",
  shortcutMode: "hold",
  shortcutError: null,
  live: true,
  models: [model("nemo", false), model("whisper", false)],
  downloading: false,
  downloadingModel: null,
  ...over,
});

describe("speechModelNotice", () => {
  it("is null when the selected speech model is installed", () => {
    expect(speechModelNotice(setup({ modelInstalled: true }), false)).toBeNull();
  });
  it("is null when cloud speech-to-text is used instead", () => {
    expect(speechModelNotice(setup(), true)).toBeNull();
  });
  it("asks to download the selected model when none is installed", () => {
    expect(speechModelNotice(setup(), false)).toEqual({ kind: "missing", model: model("nemo", false), installed: null });
  });
  it("offers an installed model when the selected one is missing", () => {
    const s = setup({ models: [model("nemo", false), model("whisper", true)] });
    expect(speechModelNotice(s, false)).toEqual({
      kind: "missing",
      model: model("nemo", false),
      installed: model("whisper", true),
    });
  });
  it("reports a running speech-model download", () => {
    const s = setup({ downloading: true, downloadingModel: "nemo" });
    expect(speechModelNotice(s, false)).toEqual({ kind: "downloading", model: model("nemo", false), installed: null });
  });
  it("ignores a download of a non-speech model (e.g. diarization)", () => {
    const s = setup({ downloading: true, downloadingModel: "pyannote" });
    expect(speechModelNotice(s, false)?.kind).toBe("missing");
  });
});

describe("afterMeetingFinished", () => {
  const processing: MeetingStatus = { ...IDLE_MEETING, state: "processing", meetingId: "m1", progress: [1, 4] };
  const failed: FinishedPayload = { id: "m1", error: "Speech model nemo is not installed." };

  it("clears the processing banner of the meeting that failed", () => {
    expect(afterMeetingFinished(processing, failed)).toEqual(IDLE_MEETING);
  });
  it("clears the processing banner when the meeting is ready", () => {
    expect(afterMeetingFinished(processing, { id: "m1" })).toEqual(IDLE_MEETING);
  });
  it("clears a processing banner without meeting id (stop emits none)", () => {
    expect(afterMeetingFinished({ ...processing, meetingId: null }, failed)).toEqual(IDLE_MEETING);
  });
  it("keeps the banner when another meeting finished", () => {
    expect(afterMeetingFinished(processing, { id: "m2" })).toBe(processing);
  });
  it("keeps a meeting that is still processing (import)", () => {
    expect(afterMeetingFinished(processing, { id: "m1", state: "processing" })).toBe(processing);
  });
  it("leaves a running recording alone", () => {
    const rec = { ...IDLE_MEETING, state: "recording", meetingId: "m2" };
    expect(afterMeetingFinished(rec, failed)).toBe(rec);
  });
});
