// Typed wrappers for agent voice (apps/desktop/src/agents.rs): coding agents speak, you answer by voice.
import type { AgentHookDto, AgentVoiceDto } from "../gen/types";
import { api } from "../api";
import { invoke } from "../ipc";

export type { AgentHookDto, AgentVoiceDto } from "../gen/types";

/** Agent voice settings (`agents.voice.*`, `tts.*`), stored through `set_setting`. */
export type AgentVoiceSettings = {
  enabled: boolean;
  listen: boolean;
  submit: boolean;
  replySilenceMs: number;
  replyWaitMs: number;
  voice: string;
  rate: number;
};

export const AGENT_VOICE_KEYS = {
  enabled: "agents.voice.enabled",
  listen: "agents.voice.listen",
  submit: "agents.voice.submit",
  replySilenceMs: "agents.voice.reply_silence_ms",
  replyWaitMs: "agents.voice.reply_wait_ms",
  voice: "tts.voice",
  rate: "tts.rate",
} as const satisfies Record<keyof AgentVoiceSettings, string>;

export const AGENT_VOICE_DEFAULTS: AgentVoiceSettings = {
  enabled: true,
  // Off until the person turns them on: the microphone opens by itself, and Return runs the reply.
  listen: false,
  submit: false,
  replySilenceMs: 1500,
  replyWaitMs: 8000,
  voice: "",
  rate: 1,
};

/** Settings from a `get_settings` answer, with defaults for missing or mistyped values. */
export function agentVoiceSettings(raw: Record<string, unknown>): AgentVoiceSettings {
  const out = { ...AGENT_VOICE_DEFAULTS };
  for (const [field, key] of Object.entries(AGENT_VOICE_KEYS) as [keyof AgentVoiceSettings, string][]) {
    const v = raw[key];
    const def = AGENT_VOICE_DEFAULTS[field];
    if (typeof def === "string") {
      if (typeof v === "string") (out as Record<string, unknown>)[field] = v;
    } else if (typeof v === typeof def) {
      (out as Record<string, unknown>)[field] = v;
    }
  }
  return out;
}

/** Value to store for a field (`tts.voice` "" means the system default, stored as null). */
export function storedValue<K extends keyof AgentVoiceSettings>(field: K, value: AgentVoiceSettings[K]): unknown {
  if (field === "voice") return (value as string).trim() === "" ? null : (value as string).trim();
  return value;
}

export const agentsApi = {
  state: () => invoke<AgentVoiceDto>("agent_voice_state"),
  install: (harness: string) => invoke<AgentHookDto>("agent_hook_install", { harness }),
  uninstall: (harness: string) => invoke<AgentHookDto>("agent_hook_uninstall", { harness }),
  test: () => invoke<void>("agent_voice_test"),
  settings: async () => agentVoiceSettings(await api.getSettings(Object.values(AGENT_VOICE_KEYS))),
  set: <K extends keyof AgentVoiceSettings>(field: K, value: AgentVoiceSettings[K]) =>
    api.setSetting(AGENT_VOICE_KEYS[field], storedValue(field, value)),
};
