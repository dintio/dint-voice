// Every menu item explains in one line what its page is for: as a tooltip in
// the sidebar and under the page title.
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("@tauri-apps/plugin-process", () => ({ relaunch: vi.fn() }));
vi.mock("@tauri-apps/plugin-updater", () => ({ check: vi.fn(async () => null) }));
// Rejecting every command keeps the pages in their loading/error state; the
// header and description must still be there.
const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));
// Skip onboarding: render the app shell directly.
vi.mock("../onboarding/Onboarding", () => ({ OnboardingGate: ({ children }: { children: unknown }) => children }));

import { App } from "../App";
import { PAGE_INFO, type Page } from "./pageInfo";

beforeEach(() => {
  invoke.mockReset();
  invoke.mockImplementation(async () => {
    throw new Error("offline");
  });
});
afterEach(cleanup);

const PAGES = Object.keys(PAGE_INFO) as Page[];

describe("page descriptions", () => {
  it("has a short description for every menu item", () => {
    expect(PAGES).toEqual([
      "dictations",
      "meetings",
      "recordings",
      "vocabulary",
      "modes",
      "models",
      "plugins",
      "settings",
    ]);
    for (const p of PAGES) {
      const d = PAGE_INFO[p].description;
      expect(d.length, p).toBeGreaterThan(20);
      expect(d.length, p).toBeLessThanOrEqual(140);
    }
  });

  it("shows the description as a tooltip in the sidebar", () => {
    render(<App />);
    for (const p of PAGES) {
      const nav = screen.getByRole("button", { name: PAGE_INFO[p].label });
      expect(nav.getAttribute("title")).toBe(PAGE_INFO[p].description);
    }
  });

  it.each(PAGES)("shows the description under the %s page title", async (p) => {
    render(<App />);
    fireEvent.click(screen.getByRole("button", { name: PAGE_INFO[p].label }));
    const heading = await screen.findByRole("heading", { level: 1, name: PAGE_INFO[p].label });
    await waitFor(() => expect(heading.closest("section")!.textContent).toContain(PAGE_INFO[p].description));
  });
});
