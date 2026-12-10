/**
 * Line icons on a 24-unit grid. Stroke styling (width, caps, colour) comes from
 * the surrounding CSS (e.g. `.nav svg`), so an icon follows its context.
 */
export const ICONS = {
  dictations: "M4 6h16M4 12h16M4 18h10",
  meetings: "M5 5h14v14H5zM5 9h14M9 3v4M15 3v4",
  recordings: "M3 6h13v12H3zM16 10l5-3v10l-5-3",
  vocabulary: "M5 4h11a3 3 0 0 1 3 3v13H8a3 3 0 0 1-3-3zM5 17a3 3 0 0 1 3-3h11",
  modes: "M4 7h10M4 12h16M4 17h7M17 4v6M14 7h6",
  models: "M9 3v3M15 3v3M9 18v3M15 18v3M3 9h3M3 15h3M18 9h3M18 15h3M6 6h12v12H6zM10 10h4v4h-4z",
  plugins: "M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z",
  settings:
    "M12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6zM12 2v3M12 19v3M2 12h3M19 12h3M4.9 4.9l2.1 2.1M17 17l2.1 2.1M4.9 19.1 7 17M17 7l2.1-2.1",
} as const;

export type IconName = keyof typeof ICONS;

type IconProps = {
  name: IconName;
  size?: number;
  /** Accessible name; omit for decorative icons next to a visible label. */
  title?: string;
  className?: string;
};

export function Icon({ name, size, title, className }: IconProps) {
  return (
    <svg
      viewBox="0 0 24 24"
      width={size}
      height={size}
      className={className}
      role={title ? "img" : undefined}
      aria-label={title}
      aria-hidden={title ? undefined : true}
      focusable="false"
    >
      <path d={ICONS[name]} />
    </svg>
  );
}
