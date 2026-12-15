import { useCallback, useEffect, useState } from "react";
import { PageIntro } from "./pageInfo";
import { useTauriEvent } from "../hooks";
import { api, type SearchHit } from "../api";
import {
  historyApi,
  LANGUAGE_NAMES,
  modeName,
  modesApi,
  type HistoryFilter,
  type HistoryItem,
  type TextVersion,
  type VoiceMode,
} from "../api/ai";
import { Snippet } from "../components/Snippet";
import { DictationButton, ShortcutKeys, useDictationShortcut } from "../components/CaptureButtons";
import { DictationShortcutSetting } from "../components/DictationShortcut";
import { anchorOf, shareApi } from "../api/share";
import { IS_MAC } from "../shortcuts";
import { clock, errorText, shortTime } from "../utils";

const PAGE = 50;

/** Dictation history: filters, edit with versions, copy/paste, AI improve, export. */
export function DictationsPage() {
  const [filter, setFilter] = useState<HistoryFilter>({});
  const [query, setQuery] = useState("");
  const [items, setItems] = useState<HistoryItem[] | null>(null);
  const [total, setTotal] = useState(0);
  const [next, setNext] = useState<number | null>(null);
  const [apps, setApps] = useState<string[]>([]);
  const [modes, setModes] = useState<VoiceMode[]>([]);
  const [meetingHits, setMeetingHits] = useState<SearchHit[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const shortcut = useDictationShortcut();

  const effective: HistoryFilter = { ...filter, search: query.trim() || undefined, limit: PAGE };

  const load = useCallback(
    (offset = 0) => {
      const f = { ...filter, search: query.trim() || undefined, limit: PAGE, offset };
      historyApi
        .page(f)
        .then((p) => {
          setItems((old) => (offset === 0 ? p.items : [...(old ?? []), ...p.items]));
          setTotal(p.total);
          setNext(p.nextOffset);
          setApps(p.apps);
          setError(null);
        })
        .catch((e) => setError(errorText(e)));
    },
    [filter, query],
  );

  // Debounce typing; filters apply at once.
  useEffect(() => {
    const t = window.setTimeout(() => load(0), query ? 150 : 0);
    return () => window.clearTimeout(t);
  }, [load, query]);

  useEffect(() => {
    modesApi
      .list()
      .then((m) => setModes(m.modes))
      .catch(() => {});
  }, []);

  // Meeting transcripts still show up in search.
  useEffect(() => {
    const q = query.trim();
    if (!q) {
      setMeetingHits([]);
      return;
    }
    let stale = false;
    const t = window.setTimeout(() => {
      api
        .search(q)
        .then((h) => !stale && setMeetingHits(h.filter((x) => x.kind === "segment")))
        .catch(() => {});
    }, 200);
    return () => {
      stale = true;
      window.clearTimeout(t);
    };
  }, [query]);

  // New dictations (also ones that could not be inserted) show up without a manual refresh.
  useTauriEvent("dictations-changed", () => load(0));

  const replace = (item: HistoryItem) => setItems((list) => list?.map((x) => (x.id === item.id ? item : x)) ?? null);

  const remove = async (id: string) => {
    try {
      await api.deleteDictation(id);
      setItems((d) => d?.filter((x) => x.id !== id) ?? null);
      setTotal((t) => Math.max(0, t - 1));
    } catch (e) {
      setError(errorText(e));
    }
  };

  const exportAs = async (format: "txt" | "md") => {
    try {
      const path = await historyApi.export(effective, format);
      if (path) setNotice(`Exported to ${path}`);
    } catch (e) {
      setError(errorText(e));
    }
  };

  const set = (patch: Partial<HistoryFilter>) => setFilter((f) => ({ ...f, ...patch }));
  const filtered = !!(query || filter.voiceMode || filter.app || filter.language || filter.from || filter.to);

  return (
    <section className="page">
      <header className="page-header">
        <h1>Dictations</h1>
        <div className="btn-row">
          <DictationButton shortcut={shortcut} />
          <button className="btn small ghost" onClick={() => exportAs("txt")}>
            Export .txt
          </button>
          <button className="btn small ghost" onClick={() => exportAs("md")}>
            Export .md
          </button>
        </div>
      </header>
      <PageIntro page="dictations" />
      <DictationShortcutSetting shortcut={shortcut} />
      <input
        className="search"
        type="search"
        placeholder="Search dictations and meetings…"
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        autoFocus
        spellCheck={false}
      />
      <div className="history-filters">
        <select value={filter.voiceMode ?? ""} onChange={(e) => set({ voiceMode: e.target.value || undefined })}>
          <option value="">All modes</option>
          {modes.map((m) => (
            <option key={m.id} value={m.id}>
              {modeName(m)}
            </option>
          ))}
        </select>
        <select value={filter.app ?? ""} onChange={(e) => set({ app: e.target.value || undefined })}>
          <option value="">All apps</option>
          {apps.map((a) => (
            <option key={a} value={a}>
              {a}
            </option>
          ))}
        </select>
        <select value={filter.language ?? ""} onChange={(e) => set({ language: e.target.value || undefined })}>
          <option value="">All languages</option>
          {Object.entries(LANGUAGE_NAMES)
            .filter(([k]) => k !== "auto")
            .map(([k, v]) => (
              <option key={k} value={k}>
                {v}
              </option>
            ))}
        </select>
        <input
          type="date"
          aria-label="From"
          value={filter.from ?? ""}
          onChange={(e) => set({ from: e.target.value || undefined })}
        />
        <input
          type="date"
          aria-label="To"
          value={filter.to ?? ""}
          onChange={(e) => set({ to: e.target.value || undefined })}
        />
        {filtered && (
          <button
            className="btn small ghost"
            onClick={() => {
              setFilter({});
              setQuery("");
            }}
          >
            Clear
          </button>
        )}
      </div>
      {error && <div className="error">{error}</div>}
      {notice && <div className="small muted">{notice}</div>}
      <div className="list">
        {items === null ? null : items.length === 0 && meetingHits.length === 0 ? (
          filtered ? (
            <div className="empty">No results.</div>
          ) : (
            <div className="empty">
              <h2>No dictations yet</h2>
              <p className="muted">
                {shortcut?.mode === "toggle" ? "Press" : "Hold"} the dictation shortcut{" "}
                {shortcut && <ShortcutKeys binding={shortcut.binding} />} in any app and start speaking, or press
                Start dictation above. Everything you dictate shows up here.
              </p>
            </div>
          )
        ) : (
          <>
            {items.map((d) => (
              <HistoryRow
                key={d.id}
                item={d}
                mode={modes.find((m) => m.id === d.voiceMode)}
                onChange={replace}
                onDelete={() => remove(d.id)}
                onError={(e) => setError(errorText(e))}
              />
            ))}
            {meetingHits.map((h) =>
              h.kind === "segment" ? (
                <div className="row" key={`s-${h.meetingId}-${h.startMs}`}>
                  <div className="row-main">
                    <div className="row-text">
                      <Snippet text={h.snippet} />
                    </div>
                    <div className="row-meta">
                      Meeting{h.meetingTitle ? ` “${h.meetingTitle}”` : ""} · {clock(h.startMs)}
                    </div>
                  </div>
                </div>
              ) : null,
            )}
          </>
        )}
      </div>
      {items && items.length > 0 && (
        <div className="history-footer small muted">
          <span>
            {items.length} of {total}
          </span>
          {next !== null && (
            <button className="btn small" onClick={() => load(next)}>
              Load more
            </button>
          )}
        </div>
      )}
    </section>
  );
}

function HistoryRow(props: {
  item: HistoryItem;
  mode: VoiceMode | undefined;
  onChange: (i: HistoryItem) => void;
  onDelete: () => void;
  onError: (e: unknown) => void;
}) {
  const { item: d } = props;
  const [editing, setEditing] = useState<string | null>(null);
  const [versions, setVersions] = useState<TextVersion[] | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [confirm, setConfirm] = useState(false);
  const [done, setDone] = useState<string | null>(null);

  const act = async (label: string, f: () => Promise<void>) => {
    setBusy(label);
    try {
      await f();
    } catch (e) {
      props.onError(e);
    } finally {
      setBusy(null);
    }
  };

  const updated = (x: { finalText: string }) => {
    props.onChange({ ...d, finalText: x.finalText, versions: Math.max(d.versions, 1) + 1, snippet: null });
    if (versions) historyApi.versions(d.id).then(setVersions).catch(() => {});
  };

  const flash = (text: string) => {
    setDone(text);
    window.setTimeout(() => setDone(null), 1500);
  };

  return (
    <div className="row">
      <div className="row-main">
        {editing !== null ? (
          <textarea
            className="history-edit"
            value={editing}
            onChange={(e) => setEditing(e.target.value)}
            autoFocus
          />
        ) : (
          <div className="row-text selectable">{d.snippet ? <Snippet text={d.snippet} /> : d.finalText}</div>
        )}
        <div className="row-meta">
          {shortTime(d.createdAt)}
          {d.targetApp ? ` · ${d.targetApp}` : ""}
          {d.voiceMode ? ` · ${modeName(props.mode, d.voiceMode)}` : ""}
          {d.language ? ` · ${d.language}` : ""}
          {d.versions > 1 && (
            <>
              {" · "}
              <button
                className="btn ghost small"
                onClick={() =>
                  versions ? setVersions(null) : historyApi.versions(d.id).then(setVersions).catch(props.onError)
                }
              >
                {d.versions} versions
              </button>
            </>
          )}
          {done && <span className="tag">{done}</span>}
        </div>
        {versions && (
          <div className="history-versions">
            {versions.map((v) => (
              <div key={v.seq} className="small">
                <span className="tag">{v.source}</span> <span className="muted">{shortTime(v.createdAt)}</span>{" "}
                <span className="selectable">{v.text}</span>
              </div>
            ))}
          </div>
        )}
      </div>
      <div className="row-actions">
        {editing !== null ? (
          <>
            <button
              className="btn primary small"
              disabled={!!busy}
              onClick={() =>
                act("save", async () => {
                  const x = await historyApi.update(d.id, editing);
                  setEditing(null);
                  updated(x);
                })
              }
            >
              Save
            </button>
            <button className="btn ghost small" onClick={() => setEditing(null)}>
              Cancel
            </button>
          </>
        ) : (
          <>
            <button
              className="btn ghost small"
              title="Copy text"
              onClick={() => act("copy", async () => historyApi.copy(d.id).then(() => flash("Copied")))}
            >
              Copy
            </button>
            <button
              className="btn ghost small"
              title="Paste into the app you used before"
              disabled={!!busy}
              onClick={() => act("paste", async () => historyApi.paste(d.id).then(() => flash("Pasted")))}
            >
              Paste
            </button>
            {IS_MAC && (
              <button
                className="btn ghost small"
                title="AirDrop, Mail, Messages and more"
                onClick={(e) => {
                  const anchor = anchorOf(e.currentTarget);
                  act("share", () => shareApi.text(d.finalText, anchor));
                }}
              >
                Share…
              </button>
            )}
            <button className="btn ghost small" onClick={() => setEditing(d.finalText)}>
              Edit
            </button>
            <button
              className="btn ghost small"
              disabled={!!busy}
              title="Rewrite with AI (keeps the previous version)"
              onClick={() => act("improve", async () => updated(await historyApi.improve(d.id)))}
            >
              {busy === "improve" ? "Improving…" : "Improve"}
            </button>
            {confirm ? (
              <>
                <button className="btn danger small" onClick={props.onDelete}>
                  Delete
                </button>
                <button className="btn ghost small" onClick={() => setConfirm(false)}>
                  Cancel
                </button>
              </>
            ) : (
              <button className="btn ghost small" onClick={() => setConfirm(true)} title="Delete dictation">
                Delete…
              </button>
            )}
          </>
        )}
      </div>
    </div>
  );
}
