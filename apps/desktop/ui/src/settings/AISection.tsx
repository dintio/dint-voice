import { useCallback, useEffect, useState } from "react";
import { useAction } from "../hooks";
import { aiApi, TASKS, type AiSettings, type AiState, type KeyScope, type ModelInfo } from "../api/ai";
import { KeyField, keyStored, ProviderPicker } from "../components/AiConfig";
import { CliProxyBlock } from "./CliProxyBlock";
import { Switch } from "../pages/Plugins";
import { errorText } from "../utils";

const TASK_LABELS: Record<string, string> = {
  cleanup: "Cleanup (voice modes)",
  autocorrect: "Autocorrect",
  summary: "Meeting summaries",
};

/** Settings → AI: provider, key (write-only), model, tasks, cloud speech, privacy. */
export function AISection() {
  const [state, setState] = useState<AiState | null>(null);
  const [draft, setDraft] = useState<AiSettings | null>(null);
  const [models, setModels] = useState<ModelInfo[]>([]);
  const [message, setMessage] = useState<{ text: string; error: boolean } | null>(null);

  const fail = (e: unknown) => setMessage({ text: errorText(e), error: true });
  const action = useAction({ onError: fail, onSuccess: () => {} });
  const busy = action.busy;

  const load = useCallback(() => {
    aiApi
      .get()
      .then((s) => {
        setState(s);
        setDraft(s.settings);
      })
      .catch(fail);
  }, []);
  useEffect(load, [load]);

  const save = async (next: AiSettings) => {
    setDraft(next);
    try {
      const s = await aiApi.set(next);
      setState(s);
      setDraft(s.settings);
      setMessage(null);
    } catch (e) {
      fail(e);
    }
  };

  const run = (f: () => Promise<string | void>) =>
    action.run(async () => {
      const text = await f();
      if (text) setMessage({ text, error: false });
    });

  if (!state || !draft) {
    return (
      <>
        <h2 className="section-title">AI</h2>
        <div className="card muted">{message?.text ?? "Loading…"}</div>
      </>
    );
  }

  const provider = state.providers.find((p) => p.id === draft.provider);
  const hasKey = (scope: KeyScope, id: string) => keyStored(state, scope, id);
  const refreshKeys = async () => setState(await aiApi.get());

  const fetchModels = () =>
    run(async () => {
      const list = await aiApi.listModels(draft.provider, draft.baseUrl || undefined);
      setModels(list);
      return `${list.length} models found.`;
    });

  const test = () =>
    run(async () => {
      const r = await aiApi.test(draft.provider, draft.baseUrl || undefined, draft.model || undefined);
      setMessage({ text: r.message, error: !r.ok });
    });

  return (
    <>
      <h2 className="section-title">AI</h2>
      <div className="card ai-card">
        <div className="setting-row">
          <div>
            <div>Local only</div>
            <div className="small muted">
              Block every AI and speech service that is not on this computer. Ollama and LM Studio keep working.
            </div>
          </div>
          <Switch checked={draft.localOnly} label="Local only" onChange={(on) => save({ ...draft, localOnly: on })} />
        </div>

        <div className="setting-row">
          <div>
            <div>Provider</div>
            <div className="small muted">
              Used by voice modes with an AI step and by “Improve with AI”. Without a provider, text is never sent
              anywhere.
            </div>
          </div>
          <ProviderPicker
            markLocal
            providers={state.providers.filter((p) => !p.experimental || draft.cliproxyEnabled || p.id === draft.provider)}
            value={draft.provider}
            onChange={(provider) => {
              setModels([]);
              save({ ...draft, provider, baseUrl: "", model: "" });
            }}
          />
        </div>

        {draft.provider !== "none" && provider && (
          <>
            {draft.provider !== "cliproxy" && (
              <div className="setting-row">
                <div className="ai-field">
                  <div>Base URL</div>
                  <input
                    className="ai-input"
                    type="url"
                    placeholder={provider.defaultBaseUrl || "https://…/v1"}
                    value={draft.baseUrl}
                    onChange={(e) => setDraft({ ...draft, baseUrl: e.target.value })}
                    onBlur={() => draft.baseUrl !== state.settings.baseUrl && save(draft)}
                  />
                </div>
              </div>
            )}

            {draft.provider !== "cliproxy" && (
              <KeyField
                label="API key"
                scope="llm"
                provider={draft.provider}
                stored={hasKey("llm", draft.provider)}
                optional={!provider.needsKey}
                onChange={refreshKeys}
                onError={fail}
              />
            )}

            <div className="setting-row">
              <div className="ai-field">
                <div>Model</div>
                <ModelInput
                  value={draft.model}
                  models={models}
                  onChange={(model) => setDraft({ ...draft, model })}
                  onCommit={(model) => model !== state.settings.model && save({ ...draft, model })}
                />
              </div>
              <div className="btn-row">
                <button className="btn small" onClick={fetchModels} disabled={busy}>
                  Load models
                </button>
                <button className="btn small primary" onClick={test} disabled={busy}>
                  Test
                </button>
              </div>
            </div>
            {state.errors.cleanup && <div className="small muted">Not ready: {state.errors.cleanup}</div>}

            <details className="ai-details">
              <summary className="small">Per task</summary>
              {TASKS.map((t) => {
                const o = draft.tasks[t] ?? { provider: "", model: "" };
                const setTask = (next: Partial<typeof o>) =>
                  setDraft({ ...draft, tasks: { ...draft.tasks, [t]: { ...o, ...next } } });
                return (
                  <div className="setting-row" key={t}>
                    <div>{TASK_LABELS[t]}</div>
                    <div className="btn-row">
                      <select
                        value={o.provider}
                        onChange={(e) =>
                          save({ ...draft, tasks: { ...draft.tasks, [t]: { ...o, provider: e.target.value } } })
                        }
                      >
                        <option value="">Same as above</option>
                        {state.providers
                          .filter((p) => !p.experimental || draft.cliproxyEnabled)
                          .map((p) => (
                            <option key={p.id} value={p.id}>
                              {p.name}
                            </option>
                          ))}
                      </select>
                      <input
                        className="ai-input ai-model"
                        placeholder="Model (default)"
                        value={o.model}
                        onChange={(e) => setTask({ model: e.target.value })}
                        onBlur={() => save(draft)}
                      />
                    </div>
                  </div>
                );
              })}
              <div className="setting-row">
                <div>
                  <div>Time limit for cleanup</div>
                  <div className="small muted">After this the original text is inserted.</div>
                </div>
                <select
                  value={draft.cleanupBudgetMs}
                  onChange={(e) => save({ ...draft, cleanupBudgetMs: Number(e.target.value) })}
                >
                  {[1500, 2500, 4000, 8000].map((ms) => (
                    <option key={ms} value={ms}>
                      {ms / 1000} s
                    </option>
                  ))}
                </select>
              </div>
            </details>
          </>
        )}
      </div>

      <h2 className="section-title">Speech recognition</h2>
      <div className="card ai-card">
        <div className="setting-row">
          <div>
            <div>Engine</div>
            <div className="small muted">Local runs on this computer. Cloud sends your recordings to a provider.</div>
          </div>
          <div className="btn-row">
            <button
              className={draft.sttEngine === "local" ? "btn primary small" : "btn small"}
              onClick={() => save({ ...draft, sttEngine: "local" })}
            >
              Local
            </button>
            <button
              className={draft.sttEngine === "cloud" ? "btn primary small" : "btn small"}
              onClick={() => save({ ...draft, sttEngine: "cloud" })}
              disabled={draft.localOnly}
            >
              Cloud
            </button>
          </div>
        </div>
        {draft.sttEngine === "cloud" && (
          <>
            <div className="setting-row">
              <div>
                <div>I agree to send audio to the cloud</div>
                <div className="small muted ai-consent">
                  When you dictate, the recording is uploaded to {draft.sttCloud} for transcription and handled under
                  their terms and privacy policy. Dint Voice does not keep a copy there. Turn this off any time to go
                  back to local recognition.
                </div>
              </div>
              <Switch
                checked={draft.sttConsent}
                label="Consent to cloud speech recognition"
                onChange={(on) => save({ ...draft, sttConsent: on })}
              />
            </div>
            <div className="setting-row">
              <div>Provider</div>
              <div className="btn-row">
                <select value={draft.sttCloud} onChange={(e) => save({ ...draft, sttCloud: e.target.value })}>
                  {state.sttProviders.map((p) => (
                    <option key={p} value={p}>
                      {p === "openai" ? "OpenAI" : p === "groq" ? "Groq" : "OpenAI-compatible"}
                    </option>
                  ))}
                </select>
                <input
                  className="ai-input ai-model"
                  placeholder="Model"
                  value={draft.sttCloudModel}
                  onChange={(e) => setDraft({ ...draft, sttCloudModel: e.target.value })}
                  onBlur={() => save(draft)}
                />
              </div>
            </div>
            {draft.sttCloud === "custom" && (
              <div className="setting-row">
                <div className="ai-field">
                  <div>Base URL</div>
                  <input
                    className="ai-input"
                    type="url"
                    placeholder="https://…/v1"
                    value={draft.sttBaseUrl}
                    onChange={(e) => setDraft({ ...draft, sttBaseUrl: e.target.value })}
                    onBlur={() => save(draft)}
                  />
                </div>
              </div>
            )}
            <KeyField
              label="Speech API key"
              scope="stt"
              provider={draft.sttCloud}
              stored={hasKey("stt", draft.sttCloud)}
              optional={draft.sttCloud === "custom"}
              onChange={refreshKeys}
              onError={fail}
            />
            {state.errors.stt && <div className="small muted">Not active: {state.errors.stt}</div>}
          </>
        )}
      </div>

      <CliProxyBlock draft={draft} state={state} save={save} refreshKeys={refreshKeys} fail={fail} />

      {message && <div className={message.error ? "small error-text" : "small muted"}>{message.text}</div>}
      {state.secretBackend && <div className="small muted">Keys are stored in: {state.secretBackend}</div>}
    </>
  );
}

function ModelInput(props: {
  value: string;
  models: ModelInfo[];
  onChange: (v: string) => void;
  onCommit: (v: string) => void;
}) {
  return (
    <>
      <input
        className="ai-input"
        list="ai-models"
        placeholder="Model id"
        value={props.value}
        onChange={(e) => props.onChange(e.target.value)}
        onBlur={(e) => props.onCommit(e.target.value)}
        spellCheck={false}
      />
      <datalist id="ai-models">
        {props.models.map((m) => (
          <option key={m.id} value={m.id}>
            {m.name}
          </option>
        ))}
      </datalist>
    </>
  );
}
