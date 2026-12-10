# Design: Dint brand identity

## The mark

The Dint mark is a **sound stamp**: a soft scalloped badge (10 lobes) with a geometric lowercase **d** knocked out of it. The d's bowl carries a **three-bar voice waveform**, left in the stamp colour.

- **Why a d:** the name is short and the letter is distinctive; a monogram stays legible at 16 px (tray, favicon) where a full wordmark cannot.
- **Why a waveform:** it says "voice" without the generic microphone every dictation app uses. The d is negative space and the bars stay in the stamp colour, so the mark is a single solid shape and works in one colour.
- **Why a stamp:** a closed, friendly silhouette reads as an app badge at every size and gives the small d a solid ground.
- **Construction (48-unit grid):** stamp outline `r = 20.2 · (1 + 0.055 · cos 10θ)` around `(24, 24)`, smoothed through 40 samples; the d below is drawn on its own 48 grid and placed at 60 % scale centred on the stamp. d: bowl circle `r=14` centred at `(22.5, 28)`; stem `8 × 36` with fully rounded ends at `x=30.75`; three cut-out bars `3` wide with `1.5` radius, heights `7 / 14 / 9` (an asymmetric, speech-like rhythm, not an equaliser).
- **Wordmark:** "int" is drawn as rounded `8`-unit strokes on the same grid, so letters and mark share stroke weight and terminals. The tittle of the i is forest green and echoes the mark. The product name ("Voice") is set in the system UI font next to the logo, never drawn into it.

## Palette

| Token | Hex | Use |
|---|---|---|
| Forest | `#1f5a3c` | Identity colour: mark on light grounds and on the ivory app icon, `theme-color` |
| Forest light | `#5fbf8a` | Mark on dark grounds (charcoal / dark theme) for contrast |
| Ivory | `#f7f4ec` | Light ground; app icon background; wordmark on dark |
| Charcoal | `#1b1d1c` | Dark ground; wordmark on light |

Forest on ivory is ~7.4:1 and forest light on charcoal ~7.5:1: both pass WCAG AA for graphics (3:1) and large text.

In the UI the brand colours are exposed as CSS variables in `apps/desktop/ui/src/styles/brand.css` (`--brand-emerald` (forest), `--brand-emerald-light`, `--brand-ivory`, `--brand-charcoal`, plus `--brand-mark` / `--brand-word` which switch with the theme, including the explicit `data-theme` override). The wordmark uses the theme's `--fg`, so it always matches body text. UI accent colours stay in the theme variables (`--accent` etc.); the brand palette does not replace them.

## Assets

Vector sources, served by the UI from `/brand/` (`apps/desktop/ui/public/brand/`):

| File | Content |
|---|---|
| `dint-mark.svg` | Mark, forest (favicon) |
| `dint-mark-ivory.svg` | Mark, ivory: for forest or charcoal grounds |
| `dint-mark-mono.svg` | Mark, black: single-colour print / template use |
| `dint-logo.svg` | Mark + wordmark, forest + charcoal, for light grounds |
| `dint-logo-dark.svg` | Mark + wordmark, forest light + ivory, for dark grounds |
| `dint-app-icon.svg` | 1024 px app icon: forest stamp on an ivory rounded square (824 px, macOS grid with margin) |

App icons in `apps/desktop/icons/` are generated from the icon SVG (copy kept as `icons/source.svg`, raster in `icons/source-1024.png`):

```sh
pnpm tauri icon apps/desktop/ui/public/brand/dint-app-icon.svg -o /tmp/dint-icons
# copy the desktop files that already exist in apps/desktop/icons/ (png, icns, ico, Square*Logo, StoreLogo)
```

Only the existing desktop files are replaced; `tauri.conf.json` is unchanged.

Tray: on macOS the tray uses `icons/tray-template.png`, a transparent 44×44 (22 pt @2x) render of the monochrome mark, as a template image (alpha only, tinted by the menu bar), so it shows the stamp with the "d" knocked out instead of a rounded square. Windows and Linux use the full-colour `icons/32x32.png`. Regenerate the template with:

```sh
rsvg-convert -w 44 -h 44 apps/desktop/ui/public/brand/dint-mark-mono.svg -o apps/desktop/icons/tray-template.png
```

A unit test in `apps/desktop/src/tray.rs` checks it stays transparent, with the stamp, the knocked-out d and the waveform bar in place.

## In code

- `components/Brand.tsx`: `<Brand variant="mark" | "logo" size title />`. Same geometry as the SVG files; colours come from CSS. With `title` (default "Dint") it is an accessible `role="img"`; pass `title={null}` when visible text already names the brand (the sidebar does this and adds an `sr-only` "Dint Voice"; onboarding and the quick popup use the mark next to visible product text). Windows that render without `App` (quick popup, onboarding) import `styles/brand.css` themselves. Mask ids are unique per instance (`useId`).
- `components/Icon.tsx`: `<Icon name />` line icons (24 grid, styled by context CSS) for the nav.
- Sidebar (`App.tsx`): logo lockup, then grouped navigation (**Capture**: Dictations, Meetings, Recordings; **Customize**: Vocabulary, Voice modes, Plugins) and **Settings** in the footer with the update dot (screen-reader text "Update available"). Buttons carry `aria-current="page"`.

## Don'ts

- Don't add a microphone, outline, or drop shadow to the mark; don't recolour the waveform bars or the knocked-out d.
- Don't set "dint" in a font: use the SVG / `Brand` component.
- Keep clear space of at least the stem width (8 units) around the mark.
