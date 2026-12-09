/** Horizontal input level bar, `level` in 0..1. */
export function LevelMeter({ level }: { level: number }) {
  const pct = Math.round(Math.min(1, Math.max(0, level)) * 100);
  return (
    <div className="level-meter" role="meter" aria-label="Input level" aria-valuenow={pct} aria-valuemin={0} aria-valuemax={100}>
      <div className="level-fill" style={{ width: `${pct}%` }} />
    </div>
  );
}
