import { useEffect, useState } from "react";
import { aiApi, type AiState } from "../../api/ai";
import { useI18n, type StringKey } from "../i18n";
import { useError, ErrorLine } from "./common";

type AiChoice = "none" | "key" | "local";
const KEY_PROVIDERS = ["openai", "anthropic", "openrouter", "groq"];
const LOCAL_PROVIDERS = ["ollama", "lmstudio"];

export function AiStep() {
  const { t } = useI18n();
  const [ai, setAi] = useState<AiState | null>(null);
  const [choice, setChoice] = useState<AiChoice>("none");
  const [provider, setProvider] = useState("openai");
  const [key, setKey] = useState("");
  const [model, setModel] = useState("");
  const [models, setModels] = useState<string[]>([]);
  const [result, setResult] = useState<{ ok: boolean; message: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const { error, setError, report } = useError();

  useEffect(() => {
    aiApi
      .get()
      .then((s) => {
        setAi(s);
        const p = s.settings.provider;
        setChoice(p === "none" ? "none" : LOCAL_PROVIDERS.includes(p) ? "local" : "key");
        if (p !== "none") setProvider(p);
        setModel(s.settings.model);
      })
      .catch(report);
  }, [report]);

  const providers = (ai?.providers ?? []).filter((p) =>
    choice === "local" ? LOCAL_PROVIDERS.includes(p.id) : KEY_PROVIDERS.includes(p.id),
  );

  const pick = (c: AiChoice) => {
    setChoice(c);
    setResult(null);
    setModels([]);
    if (c === "key" && !KEY_PROVIDERS.includes(provider)) setProvider("openai");
    if (c === "local" && !LOCAL_PROVIDERS.includes(provider)) setProvider("ollama");
    if (c === "none" && ai) void persist("none", "");
  };

  const persist = async (p: string, m: string) => {
    if (!ai) return;
    const next = await aiApi.set({ ...ai.settings, provider: p, baseUrl: "", model: m });
    setAi(next);
  };

  const run = async (fn: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await fn();
    } catch (e) {
      report(e);
    } finally {
      setBusy(false);
    }
  };

  const detect = () =>
    run(async () => {
      for (const p of LOCAL_PROVIDERS) {
        const r = await aiApi.test(p);
        if (r.ok) {
          setProvider(p);
          const list = await aiApi.listModels(p).catch(() => []);
          setModels(list.map((m) => m.id));
          if (!model && list[0]) setModel(list[0].id);
          const name = ai?.providers.find((x) => x.id === p)?.name ?? p;
          setResult({ ok: true, message: t("ai.found", { name }) });
          return;
        }
      }
      setResult({ ok: false, message: t("ai.notFound") });
    });

  const saveAndTest = () =>
    run(async () => {
      if (choice === "key" && key.trim()) {
        await aiApi.setKey("llm", provider, key.trim());
        setKey("");
      }
      await persist(provider, model.trim());
      setResult(await aiApi.test(provider, undefined, model.trim() || undefined));
    });

  if (!ai) return <div className="muted">…</div>;
  const options: { id: AiChoice; title: StringKey; hint: StringKey }[] = [
    { id: "none", title: "ai.none", hint: "ai.noneHint" },
    { id: "key", title: "ai.key", hint: "ai.keyHint" },
    { id: "local", title: "ai.local", hint: "ai.localHint" },
  ];

  return (
    <section className="onb-step">
      <h1>{t("ai.title")}</h1>
      <p className="onb-lead">{t("ai.lead")}</p>
      <div className="onb-options">
        {options.map((o) => (
          <button
            key={o.id}
            type="button"
            className={`card onb-option ${choice === o.id ? "on" : ""}`}
            aria-pressed={choice === o.id}
            onClick={() => pick(o.id)}
          >
            <div className="card-title">{t(o.title)}</div>
            <div className="small muted">{t(o.hint)}</div>
          </button>
        ))}
      </div>
      {choice !== "none" && (
        <div className="card">
          <label className="setting-row">
            <span>{t("ai.provider")}</span>
            <select value={provider} onChange={(e) => setProvider(e.target.value)}>
              {providers.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.name}
                </option>
              ))}
            </select>
          </label>
          {choice === "key" && (
            <label className="setting-row">
              <span>
                {t("ai.apiKey")} {ai.keys[provider] && <span className="tag">✓</span>}
              </span>
              <input
                type="password"
                className="selectable"
                autoComplete="off"
                value={key}
                placeholder={ai.keys[provider] ? "••••••••" : "sk-…"}
                onChange={(e) => setKey(e.target.value)}
              />
            </label>
          )}
          <label className="setting-row">
            <span>{t("ai.model")}</span>
            <input list="onb-ai-models" value={model} onChange={(e) => setModel(e.target.value)} />
            <datalist id="onb-ai-models">
              {models.map((m) => (
                <option key={m} value={m} />
              ))}
            </datalist>
          </label>
          <div className="btn-row">
            {choice === "local" && (
              <button type="button" className="btn small" disabled={busy} onClick={detect}>
                {t("ai.detect")}
              </button>
            )}
            <button type="button" className="btn small primary" disabled={busy} onClick={saveAndTest}>
              {t("ai.save")} + {t("ai.test")}
            </button>
          </div>
          {result && <div className={`small ${result.ok ? "ok-text" : "error-text"}`}>{result.message}</div>}
        </div>
      )}
      <ErrorLine error={error} />
    </section>
  );
}
