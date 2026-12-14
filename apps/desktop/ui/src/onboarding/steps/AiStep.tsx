import { useCallback, useEffect, useState } from "react";
import { aiApi, type AiState } from "../../api/ai";
import { LOCAL_PROVIDER } from "../../api/localAi";
import { KeyInput, keyStored, providerKind, ProviderPicker } from "../../components/AiConfig";
import { useAction, useTauriEvent } from "../../hooks";
import { useI18n, type StringKey } from "../i18n";
import { useError, ErrorLine } from "./common";
import { LocalAiPicker } from "./LocalAiPicker";

type AiChoice = "none" | "key" | "local";

export function AiStep() {
  const { t } = useI18n();
  const [ai, setAi] = useState<AiState | null>(null);
  const [choice, setChoice] = useState<AiChoice>("none");
  const [provider, setProvider] = useState("openai");
  const [key, setKey] = useState("");
  const [model, setModel] = useState("");
  const [models, setModels] = useState<string[]>([]);
  const [result, setResult] = useState<{ ok: boolean; message: string } | null>(null);
  /** "Local" with Ollama / LM Studio instead of the built-in models. */
  const [external, setExternal] = useState(false);
  const { error, setError, report } = useError();
  const { busy, run: runAction } = useAction({ onError: report });
  const useExternal = useCallback(() => {
    setExternal(true);
    if (!ai?.providers.some((p) => p.id === provider && p.id !== LOCAL_PROVIDER && providerKind(p) === "local")) {
      setProvider("ollama");
      setModel("");
    }
  }, [ai, provider]);

  // The built-in models have their own picker; the provider form lists the others.
  const all = (ai?.providers ?? []).filter((p) => p.id !== LOCAL_PROVIDER);
  const ofKind = (kind: AiChoice) => all.filter((p) => providerKind(p) === kind).map((p) => p.id);

  useEffect(() => {
    aiApi
      .get()
      .then((s) => {
        setAi(s);
        const p = s.settings.provider;
        const meta = s.providers.find((x) => x.id === p);
        setChoice(p === "none" ? "none" : meta && providerKind(meta) === "local" ? "local" : "key");
        setExternal(p !== LOCAL_PROVIDER && !!meta && providerKind(meta) === "local");
        if (p !== "none" && p !== LOCAL_PROVIDER) setProvider(p);
        setModel(s.settings.model);
      })
      .catch(report);
  }, [report]);

  // The local picker saves through the backend; keep the snapshot fresh for "None".
  useTauriEvent("ai-changed", () => void aiApi.get().then(setAi).catch(() => {}));

  const providers = all.filter((p) => providerKind(p) === (choice === "local" ? "local" : "key"));

  const pick = (c: AiChoice) => {
    // Switching to "Local" opens the built-in models first.
    if (c === "local" && choice !== "local") setExternal(false);
    setChoice(c);
    setResult(null);
    setModels([]);
    if (c !== "none") {
      const ids = ofKind(c);
      if (!ids.includes(provider) && ids[0]) setProvider(ids[0]);
    }
    if (c === "none" && ai) void persist("none", "").catch(report);
  };

  const persist = async (p: string, m: string) => {
    if (!ai) return;
    const next = await aiApi.set({ ...ai.settings, provider: p, baseUrl: "", model: m });
    setAi(next);
  };

  const run = (fn: () => Promise<void>) => {
    setError(null);
    return runAction(fn);
  };

  const detect = () =>
    run(async () => {
      for (const p of ofKind("local")) {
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

  if (!ai) return <div className="onb-pending muted">…</div>;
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
      {choice === "local" && !external && (
        <>
          <LocalAiPicker onError={report} />
          <div className="small muted">
            <button type="button" className="link" onClick={useExternal}>
              {t("ai.otherApps")}
            </button>
          </div>
        </>
      )}
      {(choice === "key" || (choice === "local" && external)) && (
        <div className="card onb-settings">
          <label className="setting-row onb-row">
            <span>{t("ai.provider")}</span>
            <ProviderPicker providers={providers} value={provider} onChange={setProvider} />
          </label>
          {choice === "key" && (
            <label className="setting-row onb-row">
              <span>
                {t("ai.apiKey")} {keyStored(ai, "llm", provider) && <span className="tag">✓</span>}
              </span>
              <KeyInput
                className="selectable"
                value={key}
                onChange={setKey}
                stored={keyStored(ai, "llm", provider)}
                emptyPlaceholder="sk-…"
              />
            </label>
          )}
          <label className="setting-row onb-row">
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
          {result && (
            <div className={`small ${result.ok ? "ok-text" : "error-text"}`} role="status">
              {result.message}
            </div>
          )}
          {choice === "local" && (
            <div className="small muted">
              <button type="button" className="link" onClick={() => setExternal(false)}>
                {t("ai.builtIn")}
              </button>
            </div>
          )}
        </div>
      )}
      <ErrorLine error={error} />
    </section>
  );
}
