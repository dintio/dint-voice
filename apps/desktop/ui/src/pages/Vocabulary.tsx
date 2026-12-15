import { useEffect, useState } from "react";
import { PageIntro } from "./pageInfo";
import { vocabularyApi, type DictionaryEntry, type Snippet, type Vocabulary } from "../api/ai";
import { errorText } from "../utils";

/** Dictionary terms (with spoken variants) and text snippets. */
export function VocabularyPage() {
  const [vocab, setVocab] = useState<Vocabulary | null>(null);
  const [message, setMessage] = useState<{ text: string; error: boolean } | null>(null);
  const [term, setTerm] = useState<DictionaryEntry>({ term: "", variants: [] });
  const [variants, setVariants] = useState("");
  const [snippet, setSnippet] = useState<Snippet>({ trigger: "", expansion: "" });
  const [filter, setFilter] = useState("");

  const fail = (e: unknown) => setMessage({ text: errorText(e), error: true });

  useEffect(() => {
    vocabularyApi.list().then(setVocab).catch(fail);
  }, []);

  const saveTerm = async () => {
    try {
      const list = variants
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
      setVocab(await vocabularyApi.saveEntry({ ...term, variants: list }));
      setTerm({ term: "", variants: [] });
      setVariants("");
      setMessage(null);
    } catch (e) {
      fail(e);
    }
  };

  const saveSnippet = async () => {
    try {
      setVocab(await vocabularyApi.saveSnippet(snippet));
      setSnippet({ trigger: "", expansion: "" });
      setMessage(null);
    } catch (e) {
      fail(e);
    }
  };

  const importCsv = async () => {
    try {
      const r = await vocabularyApi.importCsv();
      if (!r) return;
      setVocab(await vocabularyApi.list());
      setMessage({
        text: `Imported ${r.terms} terms and ${r.snippets} snippets${r.skipped ? `, skipped ${r.skipped} rows` : ""}.`,
        error: false,
      });
    } catch (e) {
      fail(e);
    }
  };

  const exportCsv = async () => {
    try {
      const path = await vocabularyApi.exportCsv();
      if (path) setMessage({ text: `Exported to ${path}`, error: false });
    } catch (e) {
      fail(e);
    }
  };

  const q = filter.trim().toLowerCase();
  const terms = vocab?.dictionary.filter(
    (e) => !q || e.term.toLowerCase().includes(q) || e.variants.some((v) => v.toLowerCase().includes(q)),
  );
  const snippets = vocab?.snippets.filter(
    (s) => !q || s.trigger.toLowerCase().includes(q) || s.expansion.toLowerCase().includes(q),
  );

  return (
    <section className="page scroll">
      <header className="page-header">
        <h1>Vocabulary</h1>
        <div className="btn-row">
          <button className="btn small ghost" onClick={importCsv}>
            Import CSV…
          </button>
          <button className="btn small ghost" onClick={exportCsv}>
            Export CSV…
          </button>
        </div>
      </header>
      <PageIntro page="vocabulary" />
      <input
        className="search"
        type="search"
        placeholder="Filter terms and snippets…"
        value={filter}
        onChange={(e) => setFilter(e.target.value)}
        spellCheck={false}
      />
      {message && <div className={message.error ? "error" : "small muted"}>{message.text}</div>}

      <h2 className="section-title">Dictionary</h2>
      <div className="card ai-card">
        <div className="small muted">
          Names and words that should always be written this way. Variants are what the speech model tends to hear
          instead; they are replaced by the term. Terms are also passed to the AI cleanup.
        </div>
        <div className="vocab-form">
          <input
            className="ai-input"
            placeholder="Term, e.g. Kubernetes"
            value={term.term}
            onChange={(e) => setTerm({ ...term, term: e.target.value })}
            onKeyDown={(e) => e.key === "Enter" && saveTerm()}
          />
          <input
            className="ai-input"
            placeholder="Heard as (comma separated), e.g. cooper netties"
            value={variants}
            onChange={(e) => setVariants(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && saveTerm()}
          />
          <button className="btn primary small" onClick={saveTerm} disabled={!term.term.trim()}>
            {term.id ? "Save" : "Add"}
          </button>
          {term.id && (
            <button
              className="btn ghost small"
              onClick={() => {
                setTerm({ term: "", variants: [] });
                setVariants("");
              }}
            >
              Cancel
            </button>
          )}
        </div>
        <div className="list">
          {terms?.length === 0 && <div className="small muted">No terms yet.</div>}
          {terms?.map((e) => (
            <div className="row" key={e.id ?? e.term}>
              <div className="row-main">
                <div className="row-text">
                  {e.term} {e.learned && <span className="tag">learned</span>}
                </div>
                {e.variants.length > 0 && <div className="row-meta">Heard as: {e.variants.join(", ")}</div>}
              </div>
              <div className="row-actions">
                <button
                  className="btn ghost small"
                  onClick={() => {
                    setTerm(e);
                    setVariants(e.variants.join(", "));
                  }}
                >
                  Edit
                </button>
                <button
                  className="btn ghost small"
                  onClick={() => e.id && vocabularyApi.deleteEntry(e.id).then(setVocab).catch(fail)}
                >
                  Delete
                </button>
              </div>
            </div>
          ))}
        </div>
      </div>

      <h2 className="section-title">Snippets</h2>
      <div className="card ai-card">
        <div className="small muted">Say the trigger phrase and Dint Voice types the full text.</div>
        <div className="vocab-form">
          <input
            className="ai-input"
            placeholder="Trigger, e.g. my address"
            value={snippet.trigger}
            onChange={(e) => setSnippet({ ...snippet, trigger: e.target.value })}
          />
          <button
            className="btn primary small"
            onClick={saveSnippet}
            disabled={!snippet.trigger.trim() || !snippet.expansion.trim()}
          >
            {snippet.id ? "Save" : "Add"}
          </button>
          {snippet.id && (
            <button className="btn ghost small" onClick={() => setSnippet({ trigger: "", expansion: "" })}>
              Cancel
            </button>
          )}
        </div>
        <textarea
          className="ai-textarea"
          placeholder="Text to insert"
          value={snippet.expansion}
          onChange={(e) => setSnippet({ ...snippet, expansion: e.target.value })}
        />
        <div className="list">
          {snippets?.length === 0 && <div className="small muted">No snippets yet.</div>}
          {snippets?.map((s) => (
            <div className="row" key={s.id ?? s.trigger}>
              <div className="row-main">
                <div className="row-text">“{s.trigger}”</div>
                <div className="row-meta">{s.expansion}</div>
              </div>
              <div className="row-actions">
                <button className="btn ghost small" onClick={() => setSnippet(s)}>
                  Edit
                </button>
                {s.id && (
                  <button
                    className="btn ghost small"
                    onClick={async () => setVocab(await vocabularyApi.deleteSnippet(s.id!))}
                  >
                    Delete
                  </button>
                )}
              </div>
            </div>
          ))}
        </div>
      </div>
    </section>
  );
}
