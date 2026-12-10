import { describe, expect, it } from "vitest";
import type { Provider } from "../gen/types";
import { keyStored, providerKind } from "./AiConfig";

const p = (id: string, needsKey: boolean, local: boolean, experimental = false): Provider => ({
  id,
  name: id,
  defaultBaseUrl: "",
  needsKey,
  local,
  experimental,
});

describe("providerKind", () => {
  it("groups providers by the metadata Rust sends", () => {
    expect(providerKind(p("openai", true, false))).toBe("key");
    expect(providerKind(p("anthropic", true, false))).toBe("key");
    expect(providerKind(p("ollama", false, true))).toBe("local");
    expect(providerKind(p("custom", false, false))).toBe("other");
    expect(providerKind(p("none", false, true))).toBe("other");
    expect(providerKind(p("cliproxy", false, true, true))).toBe("other");
  });
});

describe("keyStored", () => {
  it("reads the scoped `llm.<provider>` keys Rust reports", () => {
    const state = { keys: { "llm.openai": true, "stt.groq": true } };
    expect(keyStored(state, "llm", "openai")).toBe(true);
    expect(keyStored(state, "llm", "groq")).toBe(false);
    expect(keyStored(state, "stt", "groq")).toBe(true);
    // The bare provider id is not a key (the old onboarding bug).
    expect(keyStored({ keys: { openai: true } }, "llm", "openai")).toBe(false);
  });
});
