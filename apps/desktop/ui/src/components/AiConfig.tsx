// Shared AI configuration pieces used by Settings → AI and the onboarding AI step.
// Provider metadata (needsKey, local, experimental) comes from Rust (`ai_settings_get`).
import { useState } from "react";
import { aiApi, type AiState, type KeyScope, type Provider } from "../api/ai";

/** How a provider is reached: with an API key, on this computer, or something else (custom/gateway). */
export type ProviderKind = "key" | "local" | "other";

export function providerKind(p: Provider): ProviderKind {
  if (p.id === "none" || p.experimental) return "other";
  if (p.needsKey) return "key";
  return p.local ? "local" : "other";
}

/** Whether a key is stored for `scope`/`provider`. Rust reports keys as `llm.<provider>` / `stt.<provider>`. */
export function keyStored(state: Pick<AiState, "keys">, scope: KeyScope, provider: string): boolean {
  return state.keys[`${scope}.${provider}`] ?? false;
}

/** Provider dropdown. */
export function ProviderPicker(props: {
  providers: Provider[];
  value: string;
  onChange: (id: string) => void;
  /** Append " · local" to local providers. */
  markLocal?: boolean;
}) {
  return (
    <select value={props.value} onChange={(e) => props.onChange(e.target.value)}>
      {props.providers.map((p) => (
        <option key={p.id} value={p.id}>
          {p.name}
          {props.markLocal && p.local ? " · local" : ""}
        </option>
      ))}
    </select>
  );
}

/** Password input for a write-only key; the stored key is never shown. */
export function KeyInput(props: {
  value: string;
  onChange: (v: string) => void;
  stored: boolean;
  storedPlaceholder?: string;
  emptyPlaceholder?: string;
  className?: string;
}) {
  return (
    <input
      className={props.className}
      type="password"
      autoComplete="off"
      placeholder={props.stored ? (props.storedPlaceholder ?? "••••••••") : (props.emptyPlaceholder ?? "Paste key")}
      value={props.value}
      onChange={(e) => props.onChange(e.target.value)}
      spellCheck={false}
    />
  );
}

/** Settings row with a write-only key: save replaces it, remove deletes it. */
export function KeyField(props: {
  label: string;
  scope: KeyScope;
  provider: string;
  stored: boolean;
  optional?: boolean;
  onChange: () => void;
  onError: (e: unknown) => void;
}) {
  const [value, setValue] = useState("");
  const save = async () => {
    try {
      await aiApi.setKey(props.scope, props.provider, value);
      setValue("");
      props.onChange();
    } catch (e) {
      props.onError(e);
    }
  };
  const remove = async () => {
    try {
      await aiApi.deleteKey(props.scope, props.provider);
      props.onChange();
    } catch (e) {
      props.onError(e);
    }
  };
  return (
    <div className="setting-row">
      <div className="ai-field">
        <div>
          {props.label}
          {props.optional ? <span className="small muted"> (optional)</span> : null}
          {props.stored && <span className="tag">saved</span>}
        </div>
        <KeyInput
          className="ai-input"
          value={value}
          onChange={setValue}
          stored={props.stored}
          storedPlaceholder="•••••••• (enter a new key to replace)"
        />
      </div>
      <div className="btn-row">
        <button className="btn small primary" onClick={save} disabled={!value.trim()}>
          Save
        </button>
        {props.stored && (
          <button className="btn small ghost" onClick={remove}>
            Remove
          </button>
        )}
      </div>
    </div>
  );
}
