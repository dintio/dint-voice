import { describe, expect, it } from "vitest";
import { AGENT_VOICE_DEFAULTS, agentVoiceSettings, storedValue } from "./agents";

describe("agentVoiceSettings", () => {
  it("uses defaults for missing keys", () => {
    expect(agentVoiceSettings({})).toEqual(AGENT_VOICE_DEFAULTS);
  });
  it("keeps listening and sending off by default", () => {
    expect(AGENT_VOICE_DEFAULTS.listen).toBe(false);
    expect(AGENT_VOICE_DEFAULTS.submit).toBe(false);
  });
  it("reads stored values and ignores wrong types", () => {
    const s = agentVoiceSettings({
      "agents.voice.listen": true,
      "agents.voice.reply_silence_ms": 2500,
      "agents.voice.submit": "no",
      "tts.voice": "Samantha",
      "tts.rate": 1.25,
    });
    expect(s.listen).toBe(true);
    expect(s.replySilenceMs).toBe(2500);
    expect(s.submit).toBe(false);
    expect(s.voice).toBe("Samantha");
    expect(s.rate).toBe(1.25);
  });
  it("treats a null voice as the system default", () => {
    expect(agentVoiceSettings({ "tts.voice": null }).voice).toBe("");
  });
});

describe("storedValue", () => {
  it("stores an empty voice as null", () => {
    expect(storedValue("voice", "  ")).toBeNull();
    expect(storedValue("voice", " Daniel ")).toBe("Daniel");
    expect(storedValue("listen", false)).toBe(false);
  });
});
