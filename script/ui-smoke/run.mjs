#!/usr/bin/env node
// Browser smoke test + screenshots for the desktop UI, with a mocked Tauri backend.
// No project dependencies are added: Playwright comes from `pnpm dlx`.
//
// Run from the repo root:
//   pnpm --package=playwright@1.62.1 dlx node script/ui-smoke/run.mjs
// Options (env):
//   SMOKE_PORT=5199        port for the Vite dev server this script starts (must be free)
//   SMOKE_OUT=<dir>        output dir (default .artifacts/ui-smoke/<timestamp>)
//   SMOKE_ONLY=main,onboarding,overlay,quick,settings   subset of suites
//   SMOKE_BROWSER_CHANNEL=chrome   use installed Chrome instead of Playwright's Chromium
// Browsers: needs Playwright's Chromium in ~/Library/Caches/ms-playwright
//   (pnpm --package=playwright@1.62.1 dlx playwright install chromium) or SMOKE_BROWSER_CHANNEL=chrome.
// Output: screenshots (*.png), report.json and report.md in the output dir. Exit 1 on failures.
// See script/ui-smoke/README.md.
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import net from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "../..");
const uiDir = path.join(repo, "apps/desktop/ui");
const stamp = new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19);
const outDir = path.resolve(process.env.SMOKE_OUT || path.join(repo, ".artifacts/ui-smoke", stamp));
const port = Number(process.env.SMOKE_PORT || 5199);
const only = (process.env.SMOKE_ONLY || "main,onboarding,overlay,quick,settings").split(",").map((s) => s.trim());

// ---------- Playwright from pnpm dlx (found via PATH .bin dirs) ----------
function loadPlaywright() {
  const tries = [process.env.PLAYWRIGHT_MODULE, ...(process.env.PATH || "").split(path.delimiter).filter((p) => p.endsWith(`node_modules${path.sep}.bin`)).map((p) => path.dirname(p))].filter(Boolean);
  for (const dir of tries) {
    try {
      const req = createRequire(path.join(dir, "noop.js"));
      return req("playwright");
    } catch {}
  }
  try {
    return createRequire(import.meta.url)("playwright");
  } catch {}
  console.error("Playwright not found. Run via: pnpm --package=playwright@1.62.1 dlx node script/ui-smoke/run.mjs");
  process.exit(2);
}
const { chromium } = loadPlaywright();

// ---------- Vite ----------
function portFree(p) {
  return new Promise((resolve) => {
    const s = net.createServer().once("error", () => resolve(false)).once("listening", () => s.close(() => resolve(true)));
    s.listen(p, "127.0.0.1");
  });
}

async function startVite() {
  if (!(await portFree(port))) {
    console.error(`Port ${port} is in use; set SMOKE_PORT to a free port.`);
    process.exit(2);
  }
  const vite = path.join(uiDir, "node_modules/.bin/vite");
  if (!existsSync(vite)) {
    console.error(`Vite not found at ${vite}; run pnpm install first.`);
    process.exit(2);
  }
  // --strictPort so we never silently test some other server; --bypass-lock so this can run next to `tauri dev`.
  const child = spawn(vite, ["--port", String(port), "--strictPort", "--host", "127.0.0.1", "--bypass-lock"], {
    cwd: uiDir,
    env: { ...process.env, TAURI_DEV_HOST: "", BROWSER: "none" },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let log = "";
  child.stdout.on("data", (d) => (log += d));
  child.stderr.on("data", (d) => (log += d));
  for (const sig of ["SIGINT", "SIGTERM"]) process.on(sig, () => (child.kill(), process.exit(130)));
  const url = `http://127.0.0.1:${port}/`;
  for (let i = 0; i < 150; i++) {
    if (child.exitCode !== null) throw new Error(`vite exited:\n${log}`);
    try {
      const r = await fetch(url);
      if (r.ok) return { child, url, log: () => log };
    } catch {}
    await new Promise((r) => setTimeout(r, 200));
  }
  child.kill();
  throw new Error(`vite did not start:\n${log}`);
}

// ---------- checks in the page ----------
// Returns layout problems: page-level horizontal overflow and controls that are clipped or off-screen.
function layoutProbe() {
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const out = { docOverflowX: 0, scrollersOverflowX: [], controlsOffscreen: [], controlsClipped: [], textOverflow: [] };
  const de = document.documentElement;
  out.docOverflowX = Math.max(de.scrollWidth, document.body.scrollWidth) - vw;
  const describe = (el) => {
    let s = el.tagName.toLowerCase();
    if (el.id) s += `#${el.id}`;
    if (el.className && typeof el.className === "string") s += "." + el.className.trim().split(/\s+/).slice(0, 3).join(".");
    const t = (el.getAttribute("aria-label") || el.textContent || el.value || "").trim().replace(/\s+/g, " ").slice(0, 40);
    return t ? `${s} "${t}"` : s;
  };
  const visible = (el) => {
    const cs = getComputedStyle(el);
    if (cs.visibility === "hidden" || cs.display === "none") return false;
    if (el.closest(".sr-only")) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  };
  // Containers that scroll or clip horizontally but whose content is wider than them.
  for (const el of document.querySelectorAll("body *")) {
    const cs = getComputedStyle(el);
    if (!visible(el)) continue;
    if ((cs.overflowX === "auto" || cs.overflowX === "scroll") && el.scrollWidth - el.clientWidth > 1) {
      // Intentional horizontal scrollers (pre/code/tables) are allowed.
      if (!el.matches("pre, code, table, .mono, textarea")) {
        // Name the descendant that sticks out furthest, so the report points at the culprit.
        const er = el.getBoundingClientRect();
        let culprit = null;
        let worst = 1;
        for (const d of el.querySelectorAll("*")) {
          const over = d.getBoundingClientRect().right - er.right;
          if (over > worst) (worst = over), (culprit = d);
        }
        out.scrollersOverflowX.push(`${describe(el).slice(0, 60)} +${el.scrollWidth - el.clientWidth}px${culprit ? ` (widest: ${describe(culprit).slice(0, 70)})` : ""}`);
      }
    }
  }
  const controls = document.querySelectorAll("button, input, select, textarea, a[href], [role=menuitem], [role=switch], [role=tab]");
  for (const el of controls) {
    if (!visible(el)) continue;
    const r = el.getBoundingClientRect();
    if (r.right > vw + 1 || r.left < -1) out.controlsOffscreen.push(`${describe(el)} [${Math.round(r.left)}..${Math.round(r.right)} of ${vw}]`);
    // Clipped horizontally by an ancestor with overflow != visible.
    for (let p = el.parentElement; p && p !== document.body; p = p.parentElement) {
      const cs = getComputedStyle(p);
      if (cs.overflowX !== "visible") {
        const pr = p.getBoundingClientRect();
        const right = r.right - pr.right;
        const left = pr.left - r.left;
        if (right > 1 || left > 1) {
          const side = right > 1 ? `right ${Math.round(right)}px` : `left ${Math.round(left)}px`;
          out.controlsClipped.push(`${describe(el)} clipped by ${describe(p).slice(0, 60)} (${side})`);
        }
        break;
      }
    }
    // Control's own label wider than the control (text cut without ellipsis).
    if ((el.tagName === "BUTTON" || el.tagName === "SELECT") && el.scrollWidth - el.clientWidth > 2) {
      const cs = getComputedStyle(el);
      if (cs.textOverflow !== "ellipsis") out.textOverflow.push(`${describe(el)} +${el.scrollWidth - el.clientWidth}px`);
    }
  }
  out.viewport = `${vw}x${vh}`;
  return out;
}

// ---------- runner ----------
const results = [];
let failures = 0;
const unique = (a) => [...new Set(a)];

async function newPage(browser, { width, height, theme, config, hash = "" }, baseUrl) {
  const ctx = await browser.newContext({ viewport: { width, height }, deviceScaleFactor: 2, colorScheme: theme, reducedMotion: "reduce", locale: "en-US" });
  await ctx.addInitScript((c) => (window.__DINT_SMOKE__ = c), { theme, ...config });
  await ctx.addInitScript({ content: readFileSync(path.join(here, "tauri-mock.js"), "utf8") });
  const page = await ctx.newPage();
  const logs = [];
  page.on("console", (m) => {
    if (m.type() === "error" || m.type() === "warning") logs.push(`${m.type()}: ${m.text()}`);
  });
  page.on("pageerror", (e) => logs.push(`pageerror: ${e.message}`));
  page.on("requestfailed", (r) => {
    if (!r.url().startsWith("data:")) logs.push(`requestfailed: ${r.url()} ${r.failure()?.errorText}`);
  });
  await page.goto(baseUrl + hash, { waitUntil: "networkidle" });
  return { ctx, page, logs };
}

function record(name, file, checks, logs, page, extra = {}) {
  const problems = [];
  const warnings = [];
  if (checks) {
    if (checks.docOverflowX > 1) problems.push(`document overflows horizontally by ${checks.docOverflowX}px`);
    checks.scrollersOverflowX.forEach((s) => problems.push(`horizontal scroller overflow: ${s}`));
    checks.controlsOffscreen.forEach((s) => problems.push(`control off-screen: ${s}`));
    checks.controlsClipped.forEach((s) => problems.push(`control clipped: ${s}`));
    checks.textOverflow.forEach((s) => warnings.push(`control text wider than control: ${s}`));
  }
  for (const l of unique(logs)) (l.startsWith("warning") ? warnings : problems).push(`console ${l}`);
  for (const p of extra.problems || []) problems.push(p);
  for (const w of extra.warnings || []) warnings.push(w);
  if (problems.length) failures++;
  results.push({ name, screenshot: file && path.relative(repo, file), ok: problems.length === 0, problems, warnings, unmocked: extra.unmocked || [] });
  const tag = problems.length ? "FAIL" : warnings.length ? "warn" : " ok ";
  console.log(`[${tag}] ${name}${problems.length ? "\n   - " + problems.join("\n   - ") : ""}${warnings.length ? "\n   ~ " + warnings.join("\n   ~ ") : ""}`);
}

const flakes = [];
async function shot(page, name) {
  const file = path.join(outDir, `${name}.png`);
  await page.waitForTimeout(250);
  try {
    await page.screenshot({ path: file, timeout: 10000, animations: "disabled" });
  } catch (e) {
    // Headless Chromium occasionally stalls on a capture under load; retry once and record it.
    flakes.push(`${name}: ${String(e.message).split("\n")[0]}`);
    await page.waitForTimeout(500);
    await page.screenshot({ path: file, timeout: 20000, animations: "disabled" });
  }
  return file;
}

async function unmocked(page) {
  return page.evaluate(() => [...new Set(window.__dintMock.unknown)]);
}

const THEMES = ["light", "dark"];
const MAIN_SIZES = [
  [1000, 720],
  [720, 480],
];
const NAV = [
  ["Dictations", "Dictations"],
  ["Meetings", "Meetings"],
  ["Recordings", "Recordings"],
  ["Vocabulary", "Vocabulary"],
  ["Voice modes", "Voice modes"],
  ["Models", "Models"],
  ["Plugins", "Plugins"],
  ["Settings", "Settings"],
];

async function suiteMain(browser, url) {
  for (const theme of THEMES) {
    for (const [w, h] of MAIN_SIZES) {
      const { ctx, page, logs } = await newPage(browser, { width: w, height: h, theme, config: { onboardingDone: true } }, url);
      const dataTheme = await page.evaluate(() => document.documentElement.dataset.theme);
      const sidebar = page.locator("nav.sidebar");
      await sidebar.waitFor();
      for (const [label, heading] of NAV) {
        logs.length = 0;
        const problems = [];
        const btn = sidebar.getByRole("button", { name: label, exact: true });
        if (!(await btn.isVisible())) problems.push(`nav button "${label}" not visible`);
        await btn.click();
        const h1 = page.locator("main.content h1").first();
        try {
          await h1.waitFor({ timeout: 3000 });
          const text = (await h1.textContent())?.trim();
          if (text !== heading) problems.push(`h1 is "${text}", expected "${heading}"`);
        } catch {
          problems.push(`no h1 after clicking "${label}"`);
        }
        if ((await btn.getAttribute("aria-current")) !== "page") problems.push(`nav "${label}" lacks aria-current=page`);
        if (dataTheme !== theme) problems.push(`data-theme is ${dataTheme}, expected ${theme}`);
        await page.waitForTimeout(150);
        const checks = await page.evaluate(layoutProbe);
        const slug = label.toLowerCase().replace(/\s+/g, "-");
        const file = await shot(page, `main-${theme}-${w}x${h}-${slug}`);
        // Settings and Models are long: also capture the bottom of their scroll area.
        if (label === "Settings" || label === "Models") {
          await page.evaluate(() => document.querySelector(".page.scroll")?.scrollTo(0, 1e6));
          await shot(page, `main-${theme}-${w}x${h}-${slug}-bottom`);
          const bottom = await page.evaluate(layoutProbe);
          checks.controlsOffscreen.push(...bottom.controlsOffscreen);
          checks.controlsClipped.push(...bottom.controlsClipped);
          checks.scrollersOverflowX.push(...bottom.scrollersOverflowX);
          checks.docOverflowX = Math.max(checks.docOverflowX, bottom.docOverflowX);
        }
        record(`main ${theme} ${w}x${h} ${label}`, file, checks, logs, page, { problems, unmocked: await unmocked(page) });
      }
      // Meeting detail view.
      logs.length = 0;
      await sidebar.getByRole("button", { name: "Meetings", exact: true }).click();
      await page.locator(".row.clickable").first().click();
      // Park the pointer so screenshots don't show hover styles from the click position.
      await page.mouse.move(0, h - 1);
      await page.waitForTimeout(300);
      const checks = await page.evaluate(layoutProbe);
      const detailScrollTop = await page.evaluate(() => document.querySelector(".meeting-detail")?.scrollTop ?? 0);
      const file = await shot(page, `main-${theme}-${w}x${h}-meeting-detail`);
      // The detail may open scrolled (transcript auto-scroll); also capture its top with the title.
      const detailWarnings = [];
      if (detailScrollTop > 0) {
        detailWarnings.push(`meeting detail opened scrolled down ${detailScrollTop}px (title not visible on open)`);
        await page.evaluate(() => document.querySelector(".meeting-detail")?.scrollTo(0, 0));
        await shot(page, `main-${theme}-${w}x${h}-meeting-detail-top`);
      }
      record(`main ${theme} ${w}x${h} Meeting detail`, file, checks, logs, page, { warnings: detailWarnings, unmocked: await unmocked(page) });
      const um = await unmocked(page);
      if (um.length) console.log(`   unmocked commands: ${um.join(", ")}`);
      await ctx.close();
    }
  }
}

async function suiteOnboarding(browser, url) {
  for (const theme of THEMES) {
    for (const [w, h] of MAIN_SIZES) {
      const { ctx, page, logs } = await newPage(browser, { width: w, height: h, theme, config: { onboardingDone: false } }, url);
      await page.locator(".onb").waitFor();
      for (let step = 1; step <= 8; step++) {
        const problems = [];
        await page.waitForTimeout(200);
        const label = (await page.locator(".onb-step-label").textContent())?.replace(/\s+/g, " ").trim();
        if (!label?.startsWith(`Step ${step} of 8`)) problems.push(`step label "${label}", expected Step ${step} of 8`);
        const name = (await page.locator(".onb-step-name").textContent())?.trim().toLowerCase().replace(/\s+/g, "-");
        // Footer actions must be visible without scrolling.
        for (const sel of [".onb-foot .btn.primary", ".onb-back"]) {
          const box = await page.locator(sel).first().boundingBox();
          if (!box || box.y + box.height > h + 1 || box.x + box.width > w + 1) problems.push(`${sel} not fully in viewport (${JSON.stringify(box)})`);
        }
        const checks = await page.evaluate(layoutProbe);
        const file = await shot(page, `onboarding-${theme}-${w}x${h}-${step}-${name}`);
        record(`onboarding ${theme} ${w}x${h} step ${step} ${name}`, file, checks, logs, page, { problems, unmocked: await unmocked(page) });
        logs.length = 0;
        if (name === "ai") {
          // "Local": device check + built-in model picker.
          await page.locator(".onb-option").nth(0).click();
          await page.locator(".onb-option").nth(2).click();
          const shown = await page.locator(".onb-model.recommended").waitFor({ timeout: 3000 }).then(() => true, () => false);
          const recommendedCount = await page.locator(".onb-model.recommended").count();
          const visibleCount = await page.locator(".onb-model:visible").count();
          const recommendedFound = await page.locator(".onb-found.recommended").count();
          const localChecks = await page.evaluate(layoutProbe);
          const localFile = await shot(page, `onboarding-${theme}-${w}x${h}-${step}-ai-local`);
          record(`onboarding ${theme} ${w}x${h} step ${step} ai local`, localFile, localChecks, logs, page, { problems: [...(shown ? [] : ["local model picker not shown"]), ...(recommendedCount === 1 ? [] : [`expected 1 recommended local model, got ${recommendedCount}`]), ...(visibleCount > 1 ? [] : [`expected multiple local model options, got ${visibleCount}`]), ...(recommendedFound === 1 ? [] : ["a model already on the computer should be the recommendation"])], unmocked: await unmocked(page) });
          logs.length = 0;
          await page.locator(".onb-option").nth(0).click();
          // Nothing on this computer: the download suggested for its memory is recommended.
          await page.evaluate(() => {
            const h = window.__dintMock.handlers;
            h.__found = h.local_models_found;
            h.local_models_found = () => ({ found: [], best: null });
          });
          await page.locator(".onb-option").nth(2).click();
          await page.locator(".onb-model.recommended").waitFor({ timeout: 3000 }).catch(() => {});
          const noneFound = await page.evaluate(() => ({
            found: document.querySelectorAll(".onb-found").length,
            recommended: [...document.querySelectorAll(".onb-model.recommended .card-title")].map((e) => e.textContent ?? ""),
          }));
          const noneProblems = [
            ...(noneFound.found === 0 ? [] : ["found models shown while none were found"]),
            ...(noneFound.recommended.length === 1 && /2B/i.test(noneFound.recommended[0]) ? [] : [`expected the suggested 2B download as the only recommendation, got ${JSON.stringify(noneFound.recommended)}`]),
          ];
          const noneFile = await shot(page, `onboarding-${theme}-${w}x${h}-${step}-ai-local-none-found`);
          record(`onboarding ${theme} ${w}x${h} step ${step} ai local (nothing found)`, noneFile, await page.evaluate(layoutProbe), logs, page, { problems: noneProblems, unmocked: await unmocked(page) });
          logs.length = 0;
          await page.evaluate(() => {
            const h = window.__dintMock.handlers;
            h.local_models_found = h.__found;
          });
          await page.locator(".onb-option").nth(0).click();
        }
        if (step < 8) {
          const next = page.locator(".onb-foot .btn.primary");
          if (await next.isDisabled()) {
            record(`onboarding ${theme} ${w}x${h} step ${step} Next`, null, null, [], page, { problems: ["Next button disabled with synthetic data"] });
            break;
          }
          await next.click();
        } else {
          await page.locator(".onb-foot .btn.primary").click();
          const ok = await page.locator("nav.sidebar").waitFor({ timeout: 3000 }).then(() => true, () => false);
          record(`onboarding ${theme} ${w}x${h} finish -> app`, null, null, logs, page, { problems: ok ? [] : ["Finish did not show the main app"] });
        }
      }
      await ctx.close();
    }
  }
}

const OVERLAY_STATES = {
  listening: { state: "listening", visible: true, icon: "recording", text: "", level: 0.5, timer: "0:07", target_app: "Mail", buttons: ["system_audio", "stop", "lock"], balloon: null, clickable: true, fix_tab: null },
  "listening-text": { state: "listening", visible: true, icon: "recording", text: "Hold to talk – long hint text that must be cut", level: 0.4, timer: "12:34", target_app: "Mail", buttons: ["system_audio", "stop"], balloon: null, clickable: true, fix_tab: null },
  processing: { state: "processing", visible: true, icon: "spinner", text: "", level: null, timer: null, target_app: null, buttons: [], balloon: null, clickable: false, fix_tab: null },
  meeting: { state: "meeting", visible: true, icon: "recording", text: "Meeting · 00:42:10", level: null, timer: "42:10", target_app: null, buttons: ["pause_meeting", "stop_meeting"], balloon: null, clickable: true, fix_tab: null },
  corrected: { state: "corrected", visible: true, icon: "check", text: "Corrected 2 words in a long sentence that overflows", level: null, timer: null, target_app: null, buttons: ["undo", "fix"], balloon: null, clickable: true, fix_tab: null },
  error: { state: "error", visible: true, icon: "error", text: "Microphone not available – check System Settings", level: null, timer: null, target_app: null, buttons: [], balloon: null, clickable: false, fix_tab: null },
};

async function suiteOverlay(browser, url) {
  for (const theme of THEMES) {
    for (const [name, view] of Object.entries(OVERLAY_STATES)) {
      const { ctx, page, logs } = await newPage(browser, { width: 300, height: 56, theme, config: { overlay: view } }, url + "#/overlay");
      await page.locator(".overlay-pill").waitFor();
      if (view.state === "listening") {
        for (let i = 0; i < 40; i++) await page.evaluate((l) => window.__dintMock.emit("dictation-status", { state: "recording", level: l }), Math.abs(Math.sin(i / 3)));
        await page.waitForTimeout(50);
      }
      const problems = [];
      const fit = await page.evaluate(() => {
        const pill = document.querySelector(".overlay-pill").getBoundingClientRect();
        const kids = [...document.querySelectorAll(".overlay-pill > *, .overlay-pill button")].map((e) => [e.className, e.getBoundingClientRect()]);
        const out = kids.filter(([, r]) => r.width > 0 && (r.right > pill.right + 1 || r.left < pill.left - 1 || r.bottom > pill.bottom + 1 || r.top < pill.top - 1)).map(([c, r]) => `${c} [${Math.round(r.left)},${Math.round(r.top)} ${Math.round(r.width)}x${Math.round(r.height)}]`);
        const text = document.querySelector(".overlay-text:not(.small)") || document.querySelector(".overlay-text");
        return {
          pill: [pill.left, pill.top, pill.right, pill.bottom].map(Math.round),
          outside: out,
          wraps: text ? text.getBoundingClientRect().height > 22 : false,
          shown: document.querySelector(".overlay-root").classList.contains("shown"),
        };
      });
      const [l, t, r, b] = fit.pill;
      if (l < 0 || t < 0 || r > 300 || b > 56) problems.push(`pill ${JSON.stringify(fit.pill)} exceeds 300x56`);
      fit.outside.forEach((o) => problems.push(`overlay child outside pill: ${o}`));
      if (fit.wraps) problems.push("overlay text wraps to more than one line");
      if (!fit.shown) problems.push("overlay not shown");
      const checks = await page.evaluate(layoutProbe);
      const file = await shot(page, `overlay-${theme}-${name}`);
      record(`overlay ${theme} ${name}`, file, checks, logs, page, { problems, unmocked: await unmocked(page) });
      await ctx.close();
    }
  }
}

async function suiteQuick(browser, url) {
  const states = {
    ready: { dictating: false, meeting: false, hasLastDictation: true },
    dictating: { dictating: true, meeting: false, hasLastDictation: false },
    meeting: { dictating: false, meeting: true, hasLastDictation: true },
  };
  for (const theme of THEMES) {
    for (const [name, quick] of Object.entries(states)) {
      const { ctx, page, logs } = await newPage(browser, { width: 300, height: 340, theme, config: { quick } }, url + "#/quick");
      await page.locator(".quick-list").waitFor();
      await page.waitForTimeout(150);
      const problems = [];
      const m = await page.evaluate(() => ({
        items: document.querySelectorAll(".quick-item").length,
        docH: document.documentElement.scrollHeight,
        footer: document.querySelector(".quick-footer")?.getBoundingClientRect().bottom ?? 1e9,
        lastItem: [...document.querySelectorAll(".quick-item")].pop()?.getBoundingClientRect().bottom ?? 1e9,
      }));
      if (m.items !== 6) problems.push(`expected 6 quick items, got ${m.items}`);
      if (m.docH > 341) problems.push(`quick window content height ${m.docH}px > 340`);
      if (m.footer > 341) problems.push(`footer bottom at ${Math.round(m.footer)}px, outside 340`);
      if (m.lastItem > 341) problems.push(`last item bottom at ${Math.round(m.lastItem)}px, outside 340`);
      // Keyboard navigation moves the active item.
      await page.keyboard.press("ArrowDown");
      const active = await page.evaluate(() => document.querySelector(".quick-item.active")?.id);
      if (active !== "quick-1") problems.push(`ArrowDown: active item ${active}, expected quick-1`);
      await page.keyboard.press("ArrowUp");
      const checks = await page.evaluate(layoutProbe);
      const file = await shot(page, `quick-${theme}-${name}`);
      record(`quick ${theme} ${name}`, file, checks, logs, page, { problems, unmocked: await unmocked(page) });
      await ctx.close();
    }
    // Error message state.
    const { ctx, page, logs } = await newPage(browser, { width: 300, height: 340, theme, config: {} }, url + "#/quick");
    await page.locator(".quick-list").waitFor();
    await page.evaluate(() => (window.__dintMock.handlers.quick_action = () => { throw "E_NO_TARGET: No text field is focused, so the dictation could not be pasted."; }));
    await page.locator(".quick-item").nth(2).click();
    await page.locator(".quick-message").waitFor({ timeout: 2000 }).catch(() => {});
    const m = await page.evaluate(() => ({ docH: document.documentElement.scrollHeight, footer: document.querySelector(".quick-footer")?.getBoundingClientRect().bottom ?? 1e9 }));
    const problems = [];
    if (m.docH > 341) problems.push(`with message: content height ${m.docH}px > 340`);
    if (m.footer > 341) problems.push(`with message: footer bottom at ${Math.round(m.footer)}px, outside 340`);
    const checks = await page.evaluate(layoutProbe);
    const file = await shot(page, `quick-${theme}-message`);
    record(`quick ${theme} message`, file, checks, logs, page, { problems, unmocked: await unmocked(page) });
    await ctx.close();
  }
}

async function suiteSettingsWindow(browser, url) {
  for (const theme of THEMES) {
    const { ctx, page, logs } = await newPage(browser, { width: 720, height: 480, theme, config: {} }, url + "#/settings");
    await page.locator("main.content h1").waitFor();
    const checks = await page.evaluate(layoutProbe);
    const file = await shot(page, `settings-window-${theme}-720x480`);
    record(`settings window ${theme} 720x480`, file, checks, logs, page, { unmocked: await unmocked(page) });
    await ctx.close();

    // Dint local models: a ranked list to download/use instead of a model-id field.
    const local = await newPage(browser, { width: 720, height: 480, theme, config: { aiProvider: "dint-local" } }, url + "#/settings");
    await local.page.locator(".local-picker-list").waitFor({ timeout: 4000 }).catch(() => {});
    await local.page.locator(".local-picker-list").scrollIntoViewIfNeeded().catch(() => {});
    const p = await local.page.evaluate(() => ({
      rows: document.querySelectorAll(".local-picker-list .local-pick").length,
      recommended: document.querySelectorAll(".local-picker-list .local-pick.recommended").length,
      inUse: document.querySelectorAll(".local-picker-list .local-pick.active").length,
      modelIdInput: !!document.querySelector('input[placeholder="Model id"]'),
      rank1: document.querySelector(".local-picker-list .local-rank")?.textContent,
      status: document.querySelector(".local-picker-head")?.textContent ?? "",
    }));
    const problems = [];
    if (p.rows < 2) problems.push(`expected the local model list, got ${p.rows} rows`);
    if (p.recommended !== 1) problems.push(`expected 1 recommended local model, got ${p.recommended}`);
    if (p.inUse !== 1) problems.push(`expected the model in use to be marked, got ${p.inUse}`);
    if (p.modelIdInput) problems.push("free-text model id shown for Dint local models");
    if (p.rank1 !== "#1") problems.push(`first row rank ${p.rank1}, expected #1`);
    if (!p.status.includes("Hugging Face")) problems.push(`list status missing: ${p.status}`);
    const lchecks = await local.page.evaluate(layoutProbe);
    const lfile = await shot(local.page, `settings-window-${theme}-720x480-local-models`);
    record(`settings window ${theme} 720x480 local models`, lfile, lchecks, local.logs, local.page, { problems, unmocked: await unmocked(local.page) });
    await local.ctx.close();
  }
}

// ---------- main ----------
mkdirSync(outDir, { recursive: true });
const server = await startVite();
console.log(`vite on ${server.url}  ->  output ${path.relative(repo, outDir)}`);
let browser;
try {
  browser = await chromium.launch(process.env.SMOKE_BROWSER_CHANNEL ? { channel: process.env.SMOKE_BROWSER_CHANNEL } : {});
  if (only.includes("main")) await suiteMain(browser, server.url);
  if (only.includes("onboarding")) await suiteOnboarding(browser, server.url);
  if (only.includes("overlay")) await suiteOverlay(browser, server.url);
  if (only.includes("quick")) await suiteQuick(browser, server.url);
  if (only.includes("settings")) await suiteSettingsWindow(browser, server.url);
} catch (e) {
  failures++;
  console.error("smoke run crashed:", e);
  results.push({ name: "runner", ok: false, problems: [String(e?.stack || e)], warnings: [] });
} finally {
  await browser?.close();
  server.child.kill();
}

if (flakes.length) console.log(`screenshot retries: ${flakes.join("; ")}`);
const allUnmocked = unique(results.flatMap((r) => r.unmocked || []));
writeFileSync(path.join(outDir, "report.json"), JSON.stringify({ url: server.url, failures, unmocked: allUnmocked, screenshotRetries: flakes, results }, null, 2));
const md = [
  `# UI smoke report (${stamp})`,
  "",
  `Checks: ${results.length}, failed: ${failures}. Unmocked commands: ${allUnmocked.join(", ") || "none"}.`,
  "",
  "| Result | Check | Screenshot | Notes |",
  "| --- | --- | --- | --- |",
  ...results.map((r) => `| ${r.ok ? "ok" : "**FAIL**"} | ${r.name} | ${r.screenshot ? path.basename(r.screenshot) : ""} | ${[...r.problems, ...r.warnings.map((w) => "~ " + w)].join("<br>").replace(/\|/g, "\\|")} |`),
  "",
].join("\n");
writeFileSync(path.join(outDir, "report.md"), md);
// Gallery for visual review: open index.html in a browser.
const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
const cards = results
  .filter((r) => r.screenshot)
  .map((r) => `<figure class="${r.ok ? "ok" : "fail"}"><img src="${esc(path.basename(r.screenshot))}" loading="lazy"><figcaption>${esc(r.name)}${r.problems.length ? "<br><b>" + r.problems.map(esc).join("<br>") + "</b>" : ""}</figcaption></figure>`)
  .join("\n");
writeFileSync(
  path.join(outDir, "index.html"),
  `<!doctype html><meta charset="utf-8"><title>UI smoke ${stamp}</title><style>body{font:13px system-ui;margin:16px;background:#888}main{display:flex;flex-wrap:wrap;gap:12px;align-items:flex-start}figure{margin:0;background:#fff;padding:6px;border-radius:6px;border:3px solid #2a2}figure.fail{border-color:#d22}img{display:block;max-width:520px;height:auto}figcaption{max-width:520px;padding-top:4px}</style><h1>UI smoke ${stamp}: ${results.length} checks, ${failures} failed</h1><main>${cards}</main>`,
);
console.log(`\n${results.length} checks, ${failures} failed. Report: ${path.relative(repo, path.join(outDir, "report.md"))}`);
process.exit(failures ? 1 : 0);
