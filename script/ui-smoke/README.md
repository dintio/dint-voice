# UI smoke test (mocked Tauri)

Browser screenshots + layout checks for the desktop UI (`apps/desktop/ui`), with the Tauri IPC replaced by
synthetic data (`tauri-mock.js`). No real backend, no network, no project dependencies added.

```sh
# from the repo root; needs apps/desktop/ui/node_modules (pnpm install)
pnpm --package=playwright@1.62.1 dlx node script/ui-smoke/run.mjs
# browser once: pnpm --package=playwright@1.62.1 dlx playwright install chromium
```

Env: `SMOKE_PORT` (default 5199), `SMOKE_OUT`, `SMOKE_ONLY=main,onboarding,overlay,quick,settings`,
`SMOKE_BROWSER_CHANNEL=chrome`.

Covers, in light and dark:
- main window at 1000x720 and 720x480: all 7 sidebar pages, Settings bottom, meeting detail;
- onboarding steps 1–8 + finish at both sizes;
- overlay pill (300x56) states; quick window (300x340) states + error message;
- standalone settings window 720x480.

Checks: page horizontal overflow, horizontal-scroll containers with overflowing content, controls off-screen or
clipped by an overflow ancestor, console errors/page errors/failed requests, unmocked commands, plus per-suite
assertions (headings, aria-current, footer visibility, pill fit, quick window height, keyboard nav).

Output in `.artifacts/ui-smoke/<timestamp>/`: `*.png`, `report.md`, `report.json`, `index.html` (gallery).
Exit code 1 when any check fails. Failures are product findings unless shown otherwise; do not loosen checks to
get green.
