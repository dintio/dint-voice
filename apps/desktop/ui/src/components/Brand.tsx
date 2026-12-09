import { useId } from "react";

/**
 * Dint brand: a geometric lowercase "d" whose bowl carries a three-bar voice
 * waveform cut out of it. Drawn on a 48-unit grid; the wordmark extends the
 * same grid to 112 units wide. Colours come from CSS (`currentColor` /
 * `--brand-*` variables in styles/brand.css) so the mark follows the theme.
 * The SVG assets in public/brand/ are the same geometry (see docs/DESIGN.md).
 */

type BrandProps = {
  /** "mark": the d only; "logo": d + "int" wordmark. */
  variant?: "mark" | "logo";
  /** Rendered height in px; width follows the aspect ratio. */
  size?: number;
  /** Accessible name. Pass `null` when adjacent text already names the brand (decorative). */
  title?: string | null;
  className?: string;
};

/** The d with the waveform cut-out, in mark coordinates (0..48). */
function MarkShape({ maskId }: { maskId: string }) {
  return (
    <>
      <mask id={maskId} maskUnits="userSpaceOnUse" x="0" y="0" width="48" height="48">
        <rect width="48" height="48" fill="#fff" />
        <g fill="#000">
          <rect x="15" y="24.5" width="3" height="7" rx="1.5" />
          <rect x="21" y="21" width="3" height="14" rx="1.5" />
          <rect x="27" y="23.5" width="3" height="9" rx="1.5" />
        </g>
      </mask>
      <g className="brand-mark-fill" mask={`url(#${maskId})`}>
        <circle cx="22.5" cy="28" r="14" />
        <rect x="30.75" y="6" width="8" height="36" rx="4" />
      </g>
    </>
  );
}

export function Brand({ variant = "mark", size = 24, title = "Dint", className }: BrandProps) {
  // Unique per instance: several marks can be on screen at once.
  const uid = useId().replace(/[^a-zA-Z0-9_-]/g, "");
  const maskId = `dint-cut-${uid}`;
  const titleId = `dint-title-${uid}`;
  const logo = variant === "logo";
  const width = logo ? (size * 112) / 48 : size;
  const labelled = title != null && title !== "";

  return (
    <svg
      className={["brand-svg", logo ? "brand-svg-logo" : "brand-svg-mark", className].filter(Boolean).join(" ")}
      viewBox={logo ? "0 0 112 48" : "0 0 48 48"}
      width={width}
      height={size}
      role={labelled ? "img" : undefined}
      aria-labelledby={labelled ? titleId : undefined}
      aria-hidden={labelled ? undefined : true}
      focusable="false"
    >
      {labelled && <title id={titleId}>{title}</title>}
      <MarkShape maskId={maskId} />
      {logo && (
        <>
          <path
            className="brand-word"
            d="M51 18V38M65 38V26a8 8 0 0 1 16 0V38M95 10V32a6 6 0 0 0 6 6h2M89 18H104"
            fill="none"
            strokeWidth={8}
            strokeLinecap="round"
            strokeLinejoin="round"
          />
          <circle className="brand-mark-fill" cx="51" cy="7" r="4.5" />
        </>
      )}
    </svg>
  );
}
