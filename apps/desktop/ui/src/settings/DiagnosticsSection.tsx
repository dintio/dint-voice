import { useEffect, useState } from "react";
import { opsApi, type BundleFile, type CliInfo, type DiagnosticsSettings, type SystemInfo } from "../api/ops";
import { useAction } from "../hooks";
import { Switch } from "../pages/Plugins";
import { errorText, formatBytes } from "../utils";

const LEVELS: DiagnosticsSettings["logLevel"][] = ["error", "warn", "info", "debug", "trace"];

function label(v: unknown): string {
  if (typeof v === "string") return v.replace(/_/g, " ");
  if (v && typeof v === "object") return Object.entries(v).map(([k, x]) => `${k} ${String(x)}`).join(", ");
  return String(v);
}

export function DiagnosticsSection() {
  const [settings, setSettings] = useState<DiagnosticsSettings | null>(null);
  const [info, setInfo] = useState<SystemInfo | null>(null);
  const [cli, setCli] = useState<CliInfo | null>(null);
  const [preview, setPreview] = useState<BundleFile[] | null>(null);
  const [pluginOutput, setPluginOutput] = useState(false);
  const [message, setMessage] = useState<{ text: string; error: boolean } | null>(null);
  const action = useAction({ onError: (e) => setMessage({ text: errorText(e), error: true }) });
  const busy = action.busy;

  useEffect(() => {
    opsApi.getDiagnosticsSettings().then(setSettings).catch((e) => setMessage({ text: errorText(e), error: true }));
    opsApi.systemInfo().then(setInfo).catch(() => {});
    opsApi.cliPath().then(setCli).catch(() => {});
  }, []);

  const save = async (next: DiagnosticsSettings) => {
    setSettings(next);
    try {
      setSettings(await opsApi.setDiagnosticsSettings(next));
    } catch (e) {
      setMessage({ text: errorText(e), error: true });
    }
  };

  const act = (f: () => Promise<string | null | void>) => {
    setMessage(null);
    return action.run(async () => {
      const r = await f();
      if (r) setMessage({ text: r, error: false });
    });
  };

  const total = preview?.reduce((n, f) => n + f.bytes, 0) ?? 0;

  return (
    <>
      <h2 className="section-title">Diagnostics</h2>
      <div className="card ops-card">
        <div className="setting-row">
          <div>
            <div>Diagnostics bundle</div>
            <div className="small muted">
              A zip with recent logs, system info and settings, for bug reports. Transcripts, keys and your home folder
              are removed. It is only saved where you choose; nothing is uploaded.
            </div>
          </div>
          <div className="btn-row">
            <button
              className="btn small"
              disabled={busy}
              onClick={() => act(async () => setPreview(await opsApi.diagnosticsPreview(pluginOutput)))}
            >
              Preview
            </button>
            <button
              className="btn primary small"
              disabled={busy}
              onClick={() =>
                act(async () => {
                  const path = await opsApi.diagnosticsBundle(pluginOutput);
                  return path ? `Saved to ${path}` : null;
                })
              }
            >
              Save bundle…
            </button>
          </div>
        </div>
        <div className="setting-row">
          <div>
            <div>Include plugin output</div>
            <div className="small muted">Plugins can print anything, including text you dictated.</div>
          </div>
          <Switch
            checked={pluginOutput}
            label="Include plugin output"
            onChange={(on) => {
              setPluginOutput(on);
              setPreview(null);
            }}
          />
        </div>
        {preview && (
          <div className="ops-preview">
            <div className="small muted">
              {preview.length} files · {formatBytes(total)}
            </div>
            <ul className="small mono">
              {preview.map((f) => (
                <li key={f.name}>
                  {f.name} <span className="muted">({formatBytes(f.bytes)})</span>
                </li>
              ))}
            </ul>
          </div>
        )}
        {message && <div className={message.error ? "error-text small" : "small selectable"}>{message.text}</div>}

        <div className="setting-row">
          <div>
            <div>Log level</div>
            <div className="small muted">Applies after a restart. Logs never contain what you said.</div>
          </div>
          <div className="ops-inline">
            <select
              className="ops-input"
              aria-label="Log level"
              value={settings?.logLevel ?? "info"}
              disabled={!settings}
              onChange={(e) => settings && save({ ...settings, logLevel: e.target.value as DiagnosticsSettings["logLevel"] })}
            >
              {LEVELS.map((l) => (
                <option key={l} value={l}>
                  {l}
                </option>
              ))}
            </select>
            <button className="btn small" onClick={() => act(() => opsApi.openLogsFolder())}>
              Open logs folder
            </button>
          </div>
        </div>

        <div className="setting-row">
          <div>
            <div>Control from scripts</div>
            <div className="small muted">
              Lets the <code>dint</code> command, Raycast, Alfred or a Stream Deck start, stop and query recordings.
            </div>
          </div>
          <Switch
            checked={settings?.ipcControl ?? true}
            disabled={!settings}
            label="Control from scripts"
            onChange={(on) => settings && save({ ...settings, ipcControl: on })}
          />
        </div>
        <div className="setting-row">
          <div>
            <div>Content access for scripts</div>
            <div className="small muted">Lets scripts search and export your dictations and meetings.</div>
          </div>
          <Switch
            checked={settings?.ipcContentAccess ?? false}
            disabled={!settings}
            label="Content access for scripts"
            onChange={(on) => settings && save({ ...settings, ipcContentAccess: on })}
          />
        </div>
        {cli && (
          <div className="small muted">
            Command line: {cli.path ? <span className="mono selectable">{cli.path}</span> : "the dint tool is not installed next to the app"}
            {" · data folder "}
            <span className="mono selectable">{cli.dataDir}</span>
          </div>
        )}

        {info && (
          <>
            <div className="ops-subtitle small muted">System</div>
            <dl className="props">
              <dt>System</dt>
              <dd>
                {info.profile.os_name} {info.profile.os_version_raw} · {info.profile.arch}
              </dd>
              <dt>Processor</dt>
              <dd>
                {info.profile.cpu.brand || "unknown"} · {info.profile.cpu.logical_cores} threads
              </dd>
              <dt>Memory</dt>
              <dd>{info.profile.ram_gb.toFixed(1)} GB</dd>
              <dt>Display</dt>
              <dd>
                {label(info.profile.display)} · {label(info.profile.desktop)}
              </dd>
              <dt>System audio</dt>
              <dd>
                {label(info.features.system_audio)}
                {info.features.system_audio_per_app ? " (per app)" : ""}
              </dd>
              <dt>Live typing</dt>
              <dd>{label(info.features.live_typing_method)}</dd>
              <dt>Shortcuts</dt>
              <dd>{label(info.features.global_shortcuts)}</dd>
              <dt>Screen capture</dt>
              <dd>{label(info.features.screen_capture)}</dd>
              <dt>Recommended models</dt>
              <dd>
                {info.models.live} (live) · {info.models.accurate} (accurate) <span className="tag">{info.models.tier}</span>
              </dd>
            </dl>
            {(!info.features.os_supported || info.features.notes.length > 0) && (
              <ul className="small muted">
                {!info.features.os_supported && <li className="error-text">This OS version is older than supported.</li>}
                {info.features.notes.map((n) => (
                  <li key={n}>{n}</li>
                ))}
              </ul>
            )}
          </>
        )}
      </div>
    </>
  );
}
