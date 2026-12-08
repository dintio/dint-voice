import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, clock, errorText, shortTime, type Dictation, type DictationStatus, type SearchHit } from "../api";
import { Snippet } from "../components/Snippet";

/** Dictation history with full-text search across dictations and meetings. */
export function DictationsPage() {
  const [dictations, setDictations] = useState<Dictation[] | null>(null);
  const [query, setQuery] = useState("");
  const [hits, setHits] = useState<SearchHit[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  const reload = useCallback(() => {
    api
      .listDictations(200)
      .then((d) => {
        setDictations(d);
        setError(null);
      })
      .catch((e) => setError(errorText(e)));
  }, []);

  useEffect(reload, [reload]);

  // New dictations show up without a manual refresh.
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let disposed = false;
    listen<DictationStatus>("dictation-status", (e) => {
      if (e.payload.state === "inserted") reload();
    }).then((u) => (disposed ? u() : (unlisten = u)));
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [reload]);

  // Search as you type, debounced; stale responses are ignored.
  useEffect(() => {
    const q = query.trim();
    if (!q) {
      setHits(null);
      return;
    }
    let stale = false;
    const t = window.setTimeout(() => {
      api
        .search(q)
        .then((h) => !stale && setHits(h))
        .catch((e) => !stale && setError(errorText(e)));
    }, 120);
    return () => {
      stale = true;
      window.clearTimeout(t);
    };
  }, [query]);

  const remove = async (id: string) => {
    try {
      await api.deleteDictation(id);
      setDictations((d) => d?.filter((x) => x.id !== id) ?? null);
      setHits((h) => h?.filter((x) => x.kind !== "dictation" || x.id !== id) ?? null);
    } catch (e) {
      setError(errorText(e));
    }
  };

  const copy = (text: string) => void navigator.clipboard?.writeText(text).catch(() => {});

  return (
    <section className="page">
      <header className="page-header">
        <h1>Dictations</h1>
      </header>
      <input
        className="search"
        type="search"
        placeholder="Search dictations and meetings…"
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        autoFocus
        spellCheck={false}
      />
      {error && <div className="error">{error}</div>}
      <div className="list">
        {hits !== null ? (
          hits.length === 0 ? (
            <div className="empty">No results.</div>
          ) : (
            hits.map((h) =>
              h.kind === "dictation" ? (
                <div className="row" key={`d-${h.id}`}>
                  <div className="row-main">
                    <div className="row-text">
                      <Snippet text={h.snippet} />
                    </div>
                    <div className="row-meta">
                      Dictation{h.createdAt ? ` · ${shortTime(h.createdAt)}` : ""}
                      {h.targetApp ? ` · ${h.targetApp}` : ""}
                    </div>
                  </div>
                  <RowActions onDelete={() => remove(h.id)} />
                </div>
              ) : (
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
              ),
            )
          )
        ) : dictations === null ? null : dictations.length === 0 ? (
          <div className="empty">
            <h2>No dictations yet</h2>
            <p className="muted">Hold the dictation hotkey and start speaking. Everything you dictate shows up here.</p>
          </div>
        ) : (
          dictations.map((d) => (
            <div className="row" key={d.id}>
              <div className="row-main">
                <div className="row-text selectable">{d.finalText}</div>
                <div className="row-meta">
                  {shortTime(d.createdAt)}
                  {d.targetApp ? ` · ${d.targetApp}` : ""}
                  {d.language ? ` · ${d.language}` : ""}
                </div>
              </div>
              <RowActions onCopy={() => copy(d.finalText)} onDelete={() => remove(d.id)} />
            </div>
          ))
        )}
      </div>
    </section>
  );
}

function RowActions({ onCopy, onDelete }: { onCopy?: () => void; onDelete: () => void }) {
  const [confirm, setConfirm] = useState(false);
  return (
    <div className="row-actions">
      {onCopy && (
        <button className="btn ghost small" onClick={onCopy} title="Copy text">
          Copy
        </button>
      )}
      {confirm ? (
        <>
          <button className="btn danger small" onClick={onDelete}>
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
    </div>
  );
}
