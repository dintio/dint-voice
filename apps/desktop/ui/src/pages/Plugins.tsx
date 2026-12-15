import { useEffect, useState } from "react";
import { PageIntro } from "./pageInfo";
import { api, type Plugins } from "../api";
import { errorText } from "../utils";

/** Built-in and installed plugins, their permissions, on/off. */
export function PluginsPage() {
  const [data, setData] = useState<Plugins | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);

  useEffect(() => {
    api
      .listPlugins()
      .then(setData)
      .catch((e) => setError(errorText(e)));
  }, []);

  const toggle = async (id: string, enabled: boolean) => {
    setBusy(id);
    try {
      setData(await api.setPluginEnabled(id, enabled));
      setError(null);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(null);
    }
  };

  return (
    <section className="page scroll">
      <header className="page-header">
        <h1>Plugins</h1>
      </header>
      <PageIntro page="plugins" />
      {data && (
        <p className="muted small">
          Install a plugin by placing its folder in <code className="selectable">{data.pluginsDir}</code>. See
          docs/PLUGINS.md. Review the permissions before enabling a plugin.
        </p>
      )}
      {error && <div className="error">{error}</div>}
      <div className="cards">
        {data?.loaded.map((p) => (
          <article className="card" key={p.id}>
            <div className="card-head">
              <div>
                <div className="card-title">
                  {p.name} <span className={p.builtin ? "tag" : "tag accent"}>{p.builtin ? "built-in" : "installed"}</span>
                </div>
                <div className="row-meta">
                  {p.id} · v{p.version}
                  {p.capabilities.length > 0 && ` · ${p.capabilities.join(", ")}`}
                </div>
              </div>
              <Switch
                checked={p.enabled}
                disabled={busy === p.id}
                label={`Enable ${p.name}`}
                onChange={(on) => toggle(p.id, on)}
              />
            </div>
            {p.description && <p className="small">{p.description}</p>}
            <Permissions list={p.permissions} />
          </article>
        ))}
      </div>
      {data && data.skipped.length > 0 && (
        <>
          <h2 className="section-title">Not loaded</h2>
          <div className="cards">
            {data.skipped.map((s) => (
              <article className="card muted-card" key={s.path}>
                <div className="card-head">
                  <div>
                    <div className="card-title">{s.name}</div>
                    <div className="row-meta">
                      {s.id ?? s.path}
                      {s.version && ` · v${s.version}`}
                    </div>
                  </div>
                  {s.canEnable && s.id && (
                    <Switch
                      checked={s.reason !== "Not enabled"}
                      disabled={busy === s.id}
                      label={`Enable ${s.name}`}
                      onChange={(on) => toggle(s.id!, on)}
                    />
                  )}
                </div>
                {s.description && <p className="small">{s.description}</p>}
                <Permissions list={s.permissions} />
                <div className={s.reason === "Not enabled" ? "small muted" : "small error-text"}>{s.reason}</div>
              </article>
            ))}
          </div>
        </>
      )}
    </section>
  );
}

function Permissions({ list }: { list: string[] }) {
  if (list.length === 0) return <div className="small muted">No special permissions</div>;
  return (
    <div className="perms">
      <span className="small muted">Permissions:</span>
      {list.map((p) => (
        <span className="tag perm" key={p}>
          {p}
        </span>
      ))}
    </div>
  );
}

export function Switch(props: { checked: boolean; disabled?: boolean; label: string; onChange: (on: boolean) => void }) {
  return (
    <label className="switch" title={props.label}>
      <input
        type="checkbox"
        role="switch"
        aria-label={props.label}
        checked={props.checked}
        disabled={props.disabled}
        onChange={(e) => props.onChange(e.target.checked)}
      />
      <span className="track" />
    </label>
  );
}
