/**
 * Automated accessibility checks over the real screens, with `axe-core`.
 *
 * What this does and does not cover, stated plainly because an "axe clean" badge is easy
 * to over-read:
 *
 * - **Covered.** Accessible names on every interactive control, roles and required parent
 *   /child roles, ARIA attribute validity, label associations, duplicate ids, heading and
 *   landmark structure, `aria-hidden` on focusable content, region labelling. These are the
 *   failures that make a control unusable with a screen reader, and one of them was real:
 *   Radix's `Slider` puts `role="slider"` on the **Thumb**, not on `Root`, so the
 *   `aria-label` `SliderField` passed to `Root` named a plain `<span>` and the slider
 *   itself had **no accessible name at all** (measured in the running window with the
 *   DevTools Accessibility domain: `role=slider name=""`). Fixed in
 *   `src/components/ui/fields.tsx` by naming the Thumb.
 * - **Not covered — `color-contrast`.** axe measures contrast by compositing rendered
 *   colours, which needs a canvas; jsdom has none, so the rule cannot run here and is
 *   disabled explicitly rather than silently skipped. Contrast is measured instead by
 *   `contrastTable()` in `src/styles/tokens.test.ts`, which computes every token pair in
 *   both themes from the CSS and **fails** below 4.5:1 (text) or 3:1 (UI boundary). The
 *   measured table is in `docs/dev/frontend.md`.
 * - **Not covered — anything that needs layout.** Target sizes, focus-order geometry,
 *   reflow and scroll-behaviour rules depend on a real box model. Focus visibility and the
 *   tab order were checked in the running Tauri window instead; see
 *   `docs/dev/frontend.md` § "Verified inside Tauri".
 *
 * Everything renders against `FakeIpc`, so nothing here says anything about the backend.
 */
import { render, screen, waitFor } from "@testing-library/react";
import axe, { type AxeResults, type Result, type RunOptions } from "axe-core";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { App } from "./App";
import { FakeIpc } from "./ipc/fake/fake-ipc";
import { resetAppStore, useAppStore, type DialogId } from "./store/app-store";
import { resetBatchStore } from "./store/batch-store";
import { resetLibraryStore } from "./store/library-store";
import { resetMetricsStores } from "./store/metrics-store";
import { resetPreviewStore, usePreviewStore } from "./store/preview-store";
import { resetQueueStore, useQueueStore } from "./store/queue-store";
import { resetSettingsStore } from "./store/settings-store";
import { resetViewerStore } from "./store/viewer-store";

let fake: FakeIpc;

const AXE_OPTIONS: RunOptions = {
  runOnly: { type: "tag", values: ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"] },
  // See the header: this rule needs a canvas, which jsdom does not have. Contrast is
  // measured by src/styles/tokens.test.ts instead.
  rules: { "color-contrast": { enabled: false } },
};

/** Format violations so a failure names the rule, the impact and the offending markup. */
function describeViolations(violations: Result[]): string {
  return violations
    .map((v) => {
      const nodes = v.nodes
        .slice(0, 4)
        .map((n) => `      ${n.target.join(" ")}\n        ${n.html.slice(0, 160)}`)
        .join("\n");
      return `  [${v.impact ?? "n/a"}] ${v.id}: ${v.help}\n${nodes}`;
    })
    .join("\n");
}

async function auditDocument(): Promise<Result[]> {
  const results: AxeResults = await axe.run(document.body, AXE_OPTIONS);
  return results.violations;
}

function setWindowWidth(width: number): void {
  Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width });
  window.dispatchEvent(new Event("resize"));
}

async function renderApp(): Promise<void> {
  render(<App client={fake} />);
  await waitFor(() => {
    expect(screen.queryByText("Starting DetailOriented Pro…")).toBeNull();
  });
  await waitFor(() => {
    expect(useQueueStore.getState().items.length).toBeGreaterThan(0);
  });
}

beforeEach(() => {
  resetAppStore();
  resetQueueStore();
  resetSettingsStore();
  resetBatchStore();
  resetPreviewStore();
  resetViewerStore();
  resetLibraryStore();
  resetMetricsStores();
  document.documentElement.removeAttribute("data-theme");
  setWindowWidth(1600);
  fake = new FakeIpc({ latencyMs: 0 });
});

afterEach(() => {
  fake.dispose();
});

describe("accessibility (axe-core)", () => {
  /**
   * A clean audit only means something if the audit can fail. This renders the exact
   * defect that was found in the running app — Radix's slider Thumb carries
   * `role="slider"` and, before the fix, carried no name — and asserts axe reports it, so
   * the passing tests below are evidence rather than a silently misconfigured run.
   */
  it("reports an unnamed slider, so a clean result is not a misconfigured run", async () => {
    render(
      <div>
        <span className="label">Quality</span>
        <span role="slider" tabIndex={0} aria-valuenow={78} aria-valuemin={0} aria-valuemax={100} />
      </div>,
    );
    const violations = await auditDocument();
    const ids = violations.map((v) => v.id);
    expect(ids, `axe reported ${ids.join(", ") || "nothing"}`).toContain("aria-input-field-name");
  }, 60000);

  it("has no violations in the three-panel layout", async () => {
    await renderApp();
    const violations = await auditDocument();
    expect(violations.length, `\n${describeViolations(violations)}`).toBe(0);
  }, 60000);

  it("has no violations in the compact tab layout", async () => {
    setWindowWidth(900);
    await renderApp();
    const violations = await auditDocument();
    expect(violations.length, `\n${describeViolations(violations)}`).toBe(0);
  }, 60000);

  it("has no violations with an item selected and a preview on screen", async () => {
    await renderApp();
    const first = useQueueStore.getState().items[0];
    if (!first) throw new Error("the double started with an empty queue");
    useQueueStore.getState().select(first.id, "replace");
    await waitFor(() => {
      expect(usePreviewStore.getState().result).not.toBeNull();
    });
    const violations = await auditDocument();
    expect(violations.length, `\n${describeViolations(violations)}`).toBe(0);
  }, 60000);

  /**
   * The § 10 copy pass moved every explanation behind an `ⓘ` popover, which means the audit
   * above — which only ever sees them closed — no longer covers the text it moved. Radix
   * gives popover content `role="dialog"`, so an unnamed one is an `aria-dialog-name`
   * violation, and the popover's own trigger has no visible text. This opens one and audits
   * the page with it up, so the affordance is checked in the state that matters.
   */
  it("has no violations with a parameter's info popover open", async () => {
    await renderApp();
    const first = useQueueStore.getState().items[0];
    if (first) useQueueStore.getState().select(first.id, "replace");

    const triggers = screen.getAllByRole("button", { name: /^About / });
    expect(triggers.length).toBeGreaterThan(0);
    const trigger = triggers[0];
    if (!trigger) throw new Error("no info affordance rendered");
    // Opened by focus, not by a click, for the reason documented in `App.test.tsx`: the
    // jsdom shim gives every element the whole viewport as its box, so the resizable panel
    // group claims a click anywhere as a separator drag. Focus is also the path that
    // matters here — it is how a keyboard user reaches the affordance.
    trigger.focus();
    // The content is named after the same control as the trigger, and is described-by
    // linked from it only while it is open.
    await waitFor(() => {
      expect(trigger.getAttribute("aria-describedby")).not.toBeNull();
    });
    const described = trigger.getAttribute("aria-describedby");
    expect(described === null ? null : document.getElementById(described)).not.toBeNull();

    const violations = await auditDocument();
    expect(violations.length, `\n${describeViolations(violations)}`).toBe(0);
  }, 60000);

  const dialogs: DialogId[] = [
    "help",
    "presets",
    "projects",
    "batch",
    "optimize",
    "capabilities",
    "metadata",
    "histograms",
    "metrics",
  ];

  for (const dialog of dialogs) {
    it(`has no violations in the ${String(dialog)} dialog`, async () => {
      await renderApp();
      const first = useQueueStore.getState().items[0];
      if (first) useQueueStore.getState().select(first.id, "replace");
      useAppStore.getState().openDialog(dialog);
      await waitFor(() => {
        expect(screen.getAllByRole("dialog").length).toBeGreaterThan(0);
      });
      const violations = await auditDocument();
      expect(violations.length, `\n${describeViolations(violations)}`).toBe(0);
    }, 60000);
  }
});
