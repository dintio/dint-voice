import { useCallback, useEffect, useState } from "react";
import { agentsApi, type AgentHookDto, type AgentVoiceDto, type AgentVoiceSettings } from "../api/agents";
import { useAction } from "../hooks";
import { Switch } from "../pages/Plugins";
import { errorText } from "../utils";

const HINTS: Record<string, string> = {
  "claude-code": "Stop and Notification hooks in ~/.claude/settings.json.",
  codex: "notify command in ~/.codex/config.toml (Codex allows one).",
  pi: "Extension in ~/.pi/agent/extensions. Also covers Sevi Desktop, which runs pi.",
};

/** Settings → Agents: coding agents read their answers aloud; you reply by voice. */
export function AgentsSection() {
  const [state, setState] = useState<AgentVoiceDto | null>(null);
  const [settings, setSettings] = useState<AgentVoiceSettings | null>(null);
  const [message, setMessage] = useState<{ text: string; error: boolean } | null>(null);
  const action = useAction({ onError: (e) => setMessage({ text: errorText(e), error: true }) });

  const load = useCallback(() => {
    agentsApi.state().then(setState).catch((e) => setMessage({ text: errorText(e), error: true }));
    agentsApi.settings().then(setSettings).catch((e) => setMessage({ text: errorText(e), error: true }));
  }, []);
  useEffect(load, [load]);

  const set = async <K extends keyof AgentVoiceSettings>(field: K, value: AgentVoiceSettings[K]) => {
    if (!settings) return;
    setSettings({ ...settings, [field]: value });
    try {
      await agentsApi.set(field, value);
    } catch (e) {
      setMessage({ text: errorText(e), error: true });
      load();
    }
  };

  const toggleHook = (hook: AgentHookDto) =>
    action.run(async () => {
      setMessage(null);
      const next = hook.installed ? await agentsApi.uninstall(hook.harness) : await agentsApi.install(hook.harness);
      setState((s) => (s ? { ...s, hooks: s.hooks.map((h) => (h.harness === next.harness ? next : h)) } : s));
    });

  if (!state || !settings) {
    return (
      <>
        <h2 className="section-title">Agents</h2>
        <div className="card">
          {message ? <div className="error-text">{message.text}</div> : <span className="muted">Loading…</span>}
        </div>
      </>
    );
  }

  return (
    <>
      <h2 className="section-title">Agents</h2>
      <div className="card ops-card">
        {message && <div className={message.error ? "error-text" : "small"}>{message.text}</div>}
        <div className="setting-row">
          <div>
            <div>Read agent answers aloud</div>
            <div className="small muted">
              When Claude Code, Codex or pi finishes, Dint Voice says a short summary (never code or long output).
              {!state.speechAvailable && " No system voice was found on this computer."}
            </div>
          </div>
          <Switch checked={settings.enabled} label="Read agent answers aloud" onChange={(on) => set("enabled", on)} />
        </div>
        <div className="setting-row">
          <div>
            <div>Listen for my reply</div>
            <div className="small muted">
              After speaking, Dint Voice opens the microphone and types what you say into the agent's window. Only when
              that window is still in front; it stops after a short silence (at most a minute).
            </div>
          </div>
          <Switch
            checked={settings.listen}
            disabled={!settings.enabled}
            label="Listen for my reply"
            onChange={(on) => set("listen", on)}
          />
        </div>
        <div className="setting-row">
          <div>
            <div>Send the reply</div>
            <div className="small muted">
              Press Return after typing it, so the agent starts right away. Only in the same window; in a plain shell
              that runs what you said.
            </div>
          </div>
          <Switch
            checked={settings.submit}
            disabled={!settings.enabled || !settings.listen}
            label="Send the reply"
            onChange={(on) => set("submit", on)}
          />
        </div>
        <div className="setting-row">
          <div>
            <div>Reply ends after</div>
            <div className="small muted">Seconds of silence that finish your spoken reply.</div>
          </div>
          <select
            value={settings.replySilenceMs}
            disabled={!settings.enabled || !settings.listen}
            onChange={(e) => set("replySilenceMs", Number(e.target.value))}
          >
            {[1000, 1500, 2000, 3000].map((ms) => (
              <option key={ms} value={ms}>
                {ms / 1000} s
              </option>
            ))}
          </select>
        </div>
        <div className="setting-row">
          <div>
            <div>Voice</div>
            <div className="small muted">System voice name (e.g. Samantha, Xander); empty = the system default.</div>
          </div>
          <div className="ops-inline">
            <input
              className="ops-input"
              aria-label="Voice"
              value={settings.voice}
              placeholder="System default"
              onChange={(e) => setSettings({ ...settings, voice: e.target.value })}
              onBlur={(e) => set("voice", e.target.value)}
            />
            <select value={settings.rate} aria-label="Speed" onChange={(e) => set("rate", Number(e.target.value))}>
              {[0.8, 1, 1.25, 1.5].map((r) => (
                <option key={r} value={r}>
                  {r}×
                </option>
              ))}
            </select>
            <button className="btn ghost small" disabled={action.busy || !state.speechAvailable} onClick={() => action.run(agentsApi.test)}>
              Test
            </button>
          </div>
        </div>

        <div className="ops-subtitle small muted">Connect agents</div>
        {state.devBuild && (
          <div className="small muted">
            This is a development build: hooks point into the build folder and stop working when it moves.
          </div>
        )}
        {state.hooks.map((hook) => (
          <div className="setting-row" key={hook.harness}>
            <div>
              <div>{hook.label}</div>
              <div className="small muted">{HINTS[hook.harness] ?? hook.path}</div>
              {hook.detail && <div className="small error-text">{hook.detail}</div>}
            </div>
            <button className="btn small" disabled={action.busy} onClick={() => toggleHook(hook)}>
              {hook.installed ? "Disconnect" : "Connect"}
            </button>
          </div>
        ))}
        <div className="small muted">
          Other agents and scripts: <code>dint speak --listen "text"</code> (or <code>--stdin</code>) reads a line aloud
          through the running app.
        </div>
      </div>
    </>
  );
}
