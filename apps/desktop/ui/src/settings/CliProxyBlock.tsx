import { useCallback, useEffect, useRef, useState } from "react";
import { aiApi, type AiSettings, type AiState, type AuthFile, type LoginProvider } from "../api/ai";
import { KeyField, keyStored } from "../components/AiConfig";
import { Switch } from "../pages/Plugins";

const LOGIN_PROVIDERS: { id: LoginProvider; label: string }[] = [
  { id: "claude", label: "Claude" },
  { id: "codex", label: "ChatGPT / Codex" },
  { id: "gemini", label: "Gemini" },
  { id: "copilot", label: "GitHub Copilot" },
  { id: "xai", label: "xAI" },
  { id: "kimi", label: "Kimi" },
];

/** Settings → AI → CLIProxyAPI (experimental): proxy address, keys, subscription logins, accounts. */
export function CliProxyBlock(props: {
  draft: AiSettings;
  state: AiState;
  save: (s: AiSettings) => Promise<void>;
  refreshKeys: () => Promise<void>;
  fail: (e: unknown) => void;
}) {
  const { draft, save, fail } = props;
  const [accounts, setAccounts] = useState<AuthFile[] | null>(null);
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
              stored={keyStored(props.state, "llm", "cliproxy")}
              onChange={props.refreshKeys}
              onError={fail}
            />
            <KeyField
              label="Management key"
              scope="llm"
              provider="cliproxy-management"
              stored={keyStored(props.state, "llm", "cliproxy-management")}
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
