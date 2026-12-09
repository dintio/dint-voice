/** Horizontal input level bar, `level` in 0..1, with an optional label. */
export function LevelMeter({ level, label }: { level: number; label?: string }) {
  const pct = Math.round(Math.min(1, Math.max(0, level)) * 100);
  const bar = (
    <div className="level-meter" role="meter" aria-label={label ? `${label} level` : "Input level"} aria-valuenow={pct} aria-valuemin={0} aria-valuemax={100}>
      <div className="level-fill" style={{ width: `${pct}%` }} />
    </div>
  );
  if (!label) return bar;
  return (
    <span className="level-meter-labelled">
      <span className="muted small">{label}</span>
      {bar}
    </span>
  );
}
