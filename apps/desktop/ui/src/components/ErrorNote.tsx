/** Inline error callout; `backticked` parts (e.g. shell commands) render as code. */
export function ErrorNote(props: { text: string }) {
  const split = props.text.split("`");
  // Only format when backticks are balanced; otherwise show the text as-is.
  const parts = split.length % 2 === 1 ? split : [props.text];
  return (
    <div className="error-note small selectable" role="alert">
      {parts.map((p, i) => (i % 2 === 1 ? <code key={i}>{p}</code> : p))}
    </div>
  );
}
