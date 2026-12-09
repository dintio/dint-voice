/** Inline error callout; `backticked` parts (e.g. shell commands) render as code. */
export function ErrorNote(props: { text: string }) {
  const parts = props.text.split("`");
  return (
    <div className="error-note small" role="alert">
      {parts.map((p, i) => (i % 2 === 1 ? <code key={i}>{p}</code> : p))}
    </div>
  );
}
