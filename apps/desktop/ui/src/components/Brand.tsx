import { useId } from "react";

/**
 * Dint brand: a scalloped "sound stamp" with a geometric lowercase "d" knocked
 * out of it; the d's bowl carries a three-bar voice waveform. Drawn on a 48-unit grid; the wordmark extends the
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

/** Scalloped "stamp" outline (10 soft lobes) in mark coordinates (0..48). */
const STAMP_PATH =
  "M24 2.69C25.05 2.69 26.18 3.52 27.16 4.05C28.14 4.57 28.9 5.52 29.9 5.85C30.9 6.17 32.07 5.85 33.17 6C34.28 6.15 35.67 6.14 36.53 6.76C37.38 7.38 37.8 8.71 38.28 9.72C38.77 10.72 38.82 11.93 39.44 12.78C40.06 13.63 41.19 14.06 42 14.83C42.8 15.6 43.94 16.41 44.27 17.41C44.59 18.42 44.15 19.74 43.95 20.84C43.75 21.94 43.09 22.95 43.09 24C43.09 25.05 43.75 26.06 43.95 27.16C44.15 28.26 44.59 29.58 44.27 30.59C43.94 31.59 42.8 32.4 42 33.17C41.19 33.94 40.06 34.37 39.44 35.22C38.82 36.07 38.77 37.28 38.28 38.28C37.8 39.29 37.38 40.62 36.53 41.24C35.67 41.86 34.28 41.85 33.17 42C32.07 42.15 30.9 41.83 29.9 42.15C28.9 42.48 28.14 43.43 27.16 43.95C26.18 44.48 25.05 45.31 24 45.31C22.95 45.31 21.82 44.48 20.84 43.95C19.86 43.43 19.1 42.48 18.1 42.15C17.1 41.83 15.93 42.15 14.83 42C13.72 41.85 12.33 41.86 11.47 41.24C10.62 40.62 10.2 39.29 9.72 38.28C9.23 37.28 9.18 36.07 8.56 35.22C7.94 34.37 6.81 33.94 6 33.17C5.2 32.4 4.06 31.59 3.73 30.59C3.41 29.58 3.85 28.26 4.05 27.16C4.25 26.06 4.91 25.05 4.91 24C4.91 22.95 4.25 21.94 4.05 20.84C3.85 19.74 3.41 18.42 3.73 17.41C4.06 16.41 5.2 15.6 6 14.83C6.81 14.06 7.94 13.63 8.56 12.78C9.18 11.93 9.23 10.72 9.72 9.72C10.2 8.71 10.62 7.38 11.47 6.76C12.33 6.14 13.72 6.15 14.83 6C15.93 5.85 17.1 6.17 18.1 5.85C19.1 5.52 19.86 4.57 20.84 4.05C21.82 3.52 22.95 2.69 24 2.69Z";

/**
 * The stamp with the d knocked out of it; the waveform bars stay inside the d
 * in the stamp colour. Mark coordinates (0..48); the d sits at 60% scale.
 */
function MarkShape({ maskId }: { maskId: string }) {
  return (
    <>
      <mask id={maskId} maskUnits="userSpaceOnUse" x="0" y="0" width="48" height="48">
        <rect width="48" height="48" fill="#fff" />
        <g transform="translate(24 24) scale(0.6) translate(-23.6 -24)">
          <g fill="#000">
            <circle cx="22.5" cy="28" r="14" />
            <rect x="30.75" y="6" width="8" height="36" rx="4" />
          </g>
          <g fill="#fff">
            <rect x="15" y="24.5" width="3" height="7" rx="1.5" />
            <rect x="21" y="21" width="3" height="14" rx="1.5" />
            <rect x="27" y="23.5" width="3" height="9" rx="1.5" />
          </g>
        </g>
      </mask>
      <path className="brand-mark-fill" mask={`url(#${maskId})`} d={STAMP_PATH} />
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
            d="M55 18V38M69 38V26a8 8 0 0 1 16 0V38M99 10V32a6 6 0 0 0 6 6h2M93 18H108"
            fill="none"
            strokeWidth={8}
            strokeLinecap="round"
            strokeLinejoin="round"
          />
          <circle className="brand-mark-fill" cx="55" cy="7" r="4.5" />
        </>
      )}
    </svg>
  );
}
