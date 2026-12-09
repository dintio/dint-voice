import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState } from "react";
import { errorText } from "../api";
import {
  aiApi,
  TASKS,
  type AiSettings,
  type AiState,
  type KeyScope,
  type LoginProvider,
  AI_CHANGED_EVENT,
  type ModelInfo,
  type Subscription,
  type SubscriptionAccount,
  type SubscriptionLogin,
} from "../api/ai";
import { Switch } from "../pages/Plugins";

const LOGIN_PROVIDERS: { id: LoginProvider; label: string }[] = [
  { id: "claude", label: "Claude" },
  { id: "codex", label: "ChatGPT / Codex" },
  { id: "gemini", label: "Gemini" },
  { id: "copilot", label: "GitHub Copilot" },
  { id: "xai", label: "xAI" },
  { id: "kimi", label: "Kimi" },
];

const SUBSCRIPTIONS: { id: Subscription; provider: string; label: string }[] = [
  { id: "claude", provider: "claude-subscription", label: "Claude (Pro/Max)" },
  { id: "codex", provider: "codex-subscription", label: "ChatGPT / Codex (Plus/Pro)" },
];
const isSubscription = (provider: string) => SUBSCRIPTIONS.some((s) => s.provider === provider);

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
  const [busy, setBusy] = useState(false);

  const fail = useCallback((e: unknown) => setMessage({ text: errorText(e), error: true }), []);
  const [signedIn, setSignedIn] = useState<SubscriptionAccount[]>([]);
  const loadSignedIn = useCallback(() => {
    aiApi.subscriptionAccounts().then(setSignedIn).catch(fail);
  }, [fail]);
  useEffect(() => {
    loadSignedIn();
    let unlisten: (() => void) | undefined;
    let disposed = false;
    listen(AI_CHANGED_EVENT, loadSignedIn).then((u) => (disposed ? u() : (unlisten = u)));
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [loadSignedIn]);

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

  const run = async (f: () => Promise<string | void>) => {
    setBusy(true);
    try {
      const text = await f();
      if (text) setMessage({ text, error: false });
    } catch (e) {
      fail(e);
    } finally {
      setBusy(false);
    }
  };

  if (!state || !draft) {
    return (
      <>
        <h2 className="section-title">AI</h2>
        <div className="card muted">{message?.text ?? "Loading…"}</div>
      </>
    );
  }

  const provider = state.providers.find((p) => p.id === draft.provider);
  const hasKey = (scope: KeyScope, id: string) => state.keys[`${scope}.${id}`] ?? false;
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
          <select
            value={draft.provider}
            onChange={(e) => {
              setModels([]);
              save({ ...draft, provider: e.target.value, baseUrl: "", model: "" });
            }}
          >
            {state.providers
              .filter((p) => providerVisible(p.id, p.experimental, draft, signedIn) || p.id === draft.provider)
              .map((p) => (
                <option key={p.id} value={p.id}>
                  {p.name}
                  {p.local ? " · local" : ""}
                </option>
              ))}
          </select>
        </div>

        {draft.provider !== "none" && provider && (
          <>
            {draft.provider !== "cliproxy" && !isSubscription(draft.provider) && (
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

            {draft.provider !== "cliproxy" && !isSubscription(draft.provider) && (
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
                          .filter((p) => providerVisible(p.id, p.experimental, draft, signedIn) || p.id === o.provider)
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

      <SubscriptionBlock
        draft={draft}
        accounts={signedIn}
        reload={loadSignedIn}
        save={save}
        fail={fail}
        done={(text) => setMessage({ text, error: false })}
      />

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

/** Write-only key field: the stored key is never shown or returned. */
function KeyField(props: {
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
        <input
          className="ai-input"
          type="password"
          autoComplete="off"
          placeholder={props.stored ? "•••••••• (enter a new key to replace)" : "Paste key"}
          value={value}
          onChange={(e) => setValue(e.target.value)}
          spellCheck={false}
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

function CliProxyBlock(props: {
  draft: AiSettings;
  state: AiState;
  save: (s: AiSettings) => Promise<void>;
  refreshKeys: () => Promise<void>;
  fail: (e: unknown) => void;
}) {
  const { draft, save, fail } = props;
  const [accounts, setAccounts] = useState<
    { name: string; provider: string | null; email: string | null; disabled: boolean }[] | null
  >(null);
  const [login, setLogin] = useState<string | null>(null);
  const timer = useRef<number | undefined>(undefined);

  const loadAccounts = useCallback(() => {
    aiApi.cliproxyAccounts().then(setAccounts).catch(fail);
  }, [fail]);

  useEffect(() => () => window.clearInterval(timer.current), []);

  const start = async (p: LoginProvider) => {
    try {
      const s = await aiApi.cliproxyLoginStart(p);
      setLogin(`Waiting for the ${p} login in your browser…`);
      window.clearInterval(timer.current);
      const started = Date.now();
      timer.current = window.setInterval(async () => {
        try {
          const st = await aiApi.cliproxyLoginStatus(s.state);
          if (st === "pending" && Date.now() - started < 5 * 60_000) return;
          window.clearInterval(timer.current);
          setLogin(st === "ok" ? "Signed in." : st === "pending" ? "Login timed out." : `Login failed: ${st.error}`);
          loadAccounts();
        } catch (e) {
          window.clearInterval(timer.current);
          fail(e);
        }
      }, 2000);
    } catch (e) {
      fail(e);
    }
  };

  return (
    <>
      <h2 className="section-title">
        CLIProxyAPI <span className="tag">experimental</span>
      </h2>
      <div className="card ai-card">
        <div className="setting-row">
          <div>
            <div>Use a subscription via CLIProxyAPI</div>
            <div className="small muted">
              Routes AI requests through a CLIProxyAPI server running on this computer, signed in with your Claude,
              ChatGPT or Gemini subscription.
            </div>
            <div className="small error-text ai-warning">
              Using a consumer subscription this way may violate the provider’s terms of service and can get your
              account limited or banned. Use at your own risk; an API key is the supported way.
            </div>
          </div>
          <Switch
            checked={draft.cliproxyEnabled}
            label="Enable CLIProxyAPI"
            onChange={(on) => save({ ...draft, cliproxyEnabled: on })}
          />
        </div>
        {draft.cliproxyEnabled && (
          <>
            <div className="setting-row">
              <div className="ai-field">
                <div>Proxy address</div>
                <input
                  className="ai-input"
                  type="url"
                  value={draft.cliproxyBaseUrl}
                  onChange={(e) => save({ ...draft, cliproxyBaseUrl: e.target.value })}
                />
              </div>
            </div>
            <KeyField
              label="Proxy API key"
              scope="llm"
              provider="cliproxy"
              optional
              stored={props.state.keys["llm.cliproxy"] ?? false}
              onChange={props.refreshKeys}
              onError={fail}
            />
            <KeyField
              label="Management key"
              scope="llm"
              provider="cliproxy-management"
              stored={props.state.keys["llm.cliproxy-management"] ?? false}
              onChange={props.refreshKeys}
              onError={fail}
            />
            <div className="setting-row">
              <div>Sign in</div>
              <div className="btn-row">
                {LOGIN_PROVIDERS.map((p) => (
                  <button key={p.id} className="btn small" onClick={() => start(p.id)}>
                    {p.label}
                  </button>
                ))}
              </div>
            </div>
            {login && <div className="small muted">{login}</div>}
            <div className="setting-row">
              <div>Accounts</div>
              <button className="btn small ghost" onClick={loadAccounts}>
                Refresh
              </button>
            </div>
            {accounts && (
              <div className="list">
                {accounts.length === 0 && <div className="small muted">No accounts linked.</div>}
                {accounts.map((a) => (
                  <div className="row" key={a.name}>
                    <div className="row-main">
                      <div className="row-text">{a.email ?? a.name}</div>
                      <div className="row-meta">
                        {a.provider ?? "unknown"}
                        {a.disabled ? " · disabled" : ""}
                      </div>
                    </div>
                    <button
                      className="btn small ghost"
                      onClick={() => aiApi.cliproxyRemove(a.name).then(loadAccounts).catch(fail)}
                    >
                      Remove
                    </button>
                  </div>
                ))}
              </div>
            )}
          </>
        )}
      </div>
    </>
  );
}

/** Experimental providers are listed once they are set up. */
function providerVisible(id: string, experimental: boolean, draft: AiSettings, signedIn: SubscriptionAccount[]) {
  if (!experimental) return true;
  const sub = SUBSCRIPTIONS.find((s) => s.provider === id);
  if (sub) return signedIn.some((a) => a.subscription === sub.id);
  return draft.cliproxyEnabled;
}

/**
 * Sign in with a Claude or ChatGPT subscription, the way CLIProxyAPI and the
 * official CLIs do: open the login page, then paste back the URL the browser
 * lands on (a localhost page that does not load).
 */
function SubscriptionBlock(props: {
  draft: AiSettings;
  accounts: SubscriptionAccount[];
  reload: () => void;
  save: (s: AiSettings) => Promise<void>;
  fail: (e: unknown) => void;
  done: (text: string) => void;
}) {
  const { draft, accounts, fail } = props;
  const [login, setLogin] = useState<(SubscriptionLogin & { sub: (typeof SUBSCRIPTIONS)[number] }) | null>(null);
  const [pasted, setPasted] = useState("");
  const [busy, setBusy] = useState(false);

  const start = async (sub: (typeof SUBSCRIPTIONS)[number]) => {
    try {
      const l = await aiApi.subscriptionLoginStart(sub.id);
      setPasted("");
      setLogin({ ...l, sub });
    } catch (e) {
      fail(e);
    }
  };

  const finish = async () => {
    if (!login || busy || !pasted.trim()) return;
    setBusy(true);
    try {
      const acc = await aiApi.subscriptionLoginFinish(login.state, pasted);
      setLogin(null);
      setPasted("");
      props.reload();
      if (draft.provider === "none") await props.save({ ...draft, provider: login.sub.provider, baseUrl: "", model: "" });
      props.done(`Signed in to ${acc.name}${acc.email ? ` as ${acc.email}` : ""}.`);
    } catch (e) {
      fail(e);
      if (String(e).includes("expired") || String(e).includes("rejected")) setLogin(null);
    } finally {
      setBusy(false);
    }
  };

  const logout = async (sub: Subscription) => {
    try {
      await aiApi.subscriptionLogout(sub);
      props.reload();
      const s = SUBSCRIPTIONS.find((x) => x.id === sub);
      if (s && draft.provider === s.provider) props.done(`Signed out. Pick another provider above: ${s.label} no longer works.`);
    } catch (e) {
      fail(e);
    }
  };

  return (
    <>
      <h2 className="section-title">
        Sign in with a subscription <span className="tag">experimental</span>
      </h2>
      <div className="card ai-card">
        <div className="small muted">
          Use your Claude or ChatGPT subscription instead of an API key. No proxy needed: Dint Voice signs in directly.
        </div>
        <div className="small error-text ai-warning">
          Using a consumer subscription outside the vendor’s own apps may violate their terms of service and can get
          your account limited or banned. Use at your own risk; an API key is the supported way.
        </div>
        {SUBSCRIPTIONS.map((sub) => {
          const acc = accounts.find((a) => a.subscription === sub.id);
          return (
            <div className="setting-row" key={sub.id}>
              <div>
                <div>{sub.label}</div>
                <div className="small muted">
                  {acc ? `Signed in${acc.email ? ` as ${acc.email}` : ""}` : "Not signed in"}
                </div>
              </div>
              <div className="btn-row">
                {acc && (
                  <button
                    className="btn small"
                    onClick={() => props.save({ ...draft, provider: sub.provider, baseUrl: "", model: "" })}
                    disabled={draft.provider === sub.provider}
                  >
                    {draft.provider === sub.provider ? "In use" : "Use"}
                  </button>
                )}
                <button className={acc ? "btn small ghost" : "btn small primary"} onClick={() => start(sub)}>
                  {acc ? "Sign in again" : "Sign in"}
                </button>
                {acc && (
                  <button className="btn small ghost" onClick={() => logout(sub.id)}>
                    Sign out
                  </button>
                )}
              </div>
            </div>
          );
        })}
        {login && (
          <div className="ai-login">
            <ol className="small">
              <li>
                A browser window opened for {login.sub.label}. If not,{" "}
                <button className="btn small ghost" onClick={() => aiApi.subscriptionLoginOpen(login.state).catch(fail)}>
                  open the login page
                </button>{" "}
                or{" "}
                <button className="btn small ghost" onClick={() => navigator.clipboard.writeText(login.url).catch(fail)}>
                  copy the link
                </button>
                .
              </li>
              <li>Sign in and approve.</li>
              <li>
                The browser then shows a page that does not load, at <code>{login.redirectPrefix}?code=…</code>.
                Copy that whole address from the address bar and paste it here.
              </li>
            </ol>
            <div className="setting-row">
              <div className="ai-field">
                <input
                  className="ai-input"
                  type="password"
                  autoComplete="off"
                  spellCheck={false}
                  placeholder={`${login.redirectPrefix}?code=…&state=…`}
                  value={pasted}
                  onChange={(e) => setPasted(e.target.value)}
                  onKeyDown={(e) => e.key === "Enter" && finish()}
                />
              </div>
              <div className="btn-row">
                <button className="btn small primary" onClick={finish} disabled={busy || !pasted.trim()}>
                  {busy ? "Signing in…" : "Finish sign-in"}
                </button>
                <button className="btn small ghost" onClick={() => setLogin(null)}>
                  Cancel
                </button>
              </div>
            </div>
          </div>
        )}
      </div>
    </>
  );
}
