/**
 * Copy budget (UI contract § 10).
 *
 * § 10 is a hard requirement: "At rest, a control shows label, value, unit. Nothing else."
 * Explanations live behind progressive disclosure. This test measures that instead of
 * trusting it, by counting the **static prose** visible at rest in the three panels.
 *
 * ## What counts as static prose
 *
 * A word is counted when it is inside a *prose container* — `<p>`, `<li>`, `<caption>`,
 * `<summary>`, or a `.do-hint` block — and none of the following is true:
 *
 *  · the element is monospace (`.font-mono`). Token role § 8 reserves the mono face for
 *    byte counts, hashes, sample values, units and engine mappings — i.e. for *data* and
 *    for the unit a control is allowed to show at rest. Mono is therefore the machine
 *    readable half of "label · value · unit" and is out of scope by construction;
 *  · it is a control's own name (`<label>`, `.do-label`), a heading, or a section title;
 *  · it is screen-reader-only text, `[hidden]`, or `[aria-hidden]`;
 *  · it is inside a **closed** `<details>` (the disclosure's summary still counts, because
 *    the summary is visible at rest);
 *  · it is inside a Radix popover/tooltip. Those are portalled to `document.body`, so they
 *    are outside every panel region and never reachable by this walk anyway — which is the
 *    point: moving a paragraph into an info popover removes it from this count.
 *
 * Badges and chips (`<span>`) are not prose containers and are not counted: § 10 explicitly
 * permits honesty markers as "chips or glyphs with 1–3 words", and the badge text in § 4 is
 * the whole badge. `<dt>`/`<dd>` data rows are values, not copy, and are also excluded.
 *
 * A "word" is a whitespace-separated token containing at least one letter, so "149,554",
 * "×" and "—" do not inflate the total.
 *
 * ## The budget
 *
 * § 10 targets ≤ 25 words in the settings panel; the enforced ceiling here is **60**, which
 * is the brief's own working figure for this pass and leaves room for the one-line empty and
 * error states § 10 does allow. The before/after totals are printed on every run and are
 * recorded in `docs/dev/frontend.md` § "Copy budget".
 *
 * Everything renders against `FakeIpc`, with one item selected and an **exact** preview on
 * screen — the state that carries the most reporting, so the measurement is taken at the
 * app's most talkative moment rather than at its quietest.
 */
import { render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { App } from "./App";
import { FakeIpc } from "./ipc/fake/fake-ipc";
import { resetAppStore } from "./store/app-store";
import { resetBatchStore } from "./store/batch-store";
import { resetLibraryStore } from "./store/library-store";
import { resetMetricsStores } from "./store/metrics-store";
import { resetPreviewStore, usePreviewStore } from "./store/preview-store";
import { resetQueueStore, useQueueStore } from "./store/queue-store";
import { resetSettingsStore, useSettingsStore } from "./store/settings-store";
import { resetViewerStore, useViewerStore } from "./store/viewer-store";

/**
 * Word counts measured on 2026-09-08 against the build immediately before the § 10 pass,
 * kept so every run prints the reduction rather than only the current figure. Also recorded
 * in `docs/dev/frontend.md` § "Copy budget".
 *
 * **How exact these are.** They were measured by running this walk against the pre-pass
 * `src/`, which reported 1,024 / 155 / 23. The `[data-chip]` exemption did not exist yet at
 * that moment, so that run read each prose container's whole `textContent`. In the pre-pass
 * build exactly one prose container held a chip — the change-summary `<li>`, whose category
 * badge contributed the three words "quantization", "chroma" and "metadata" — so the
 * settings figure is carried here as **1,021**, three lower than the raw reading. The viewer
 * and queue figures are unaffected: neither had a chip inside a prose container. The
 * repository has no commits yet, so the pre-pass tree cannot be checked out and re-measured;
 * this adjustment is stated rather than hidden, and it moves the reduction the honest way.
 */
const BEFORE = { settings: 1021, viewer: 155, queue: 23 } as const;

const PROSE = "p, li, caption, summary, div.do-hint, span.do-hint";
const EXCLUDED_ANCESTORS = "label, .do-label, .do-section-title, h1, h2, h3, h4, h5, h6, .sr-only";

let fake: FakeIpc;

function setWindowWidth(width: number): void {
  Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width });
  window.dispatchEvent(new Event("resize"));
}

/** True when the element is inside a `<details>` that is currently closed. */
function insideClosedDetails(element: Element): boolean {
  let node: Element | null = element;
  while (node) {
    const parent: Element | null = node.parentElement;
    if (parent instanceof HTMLDetailsElement && !parent.open && node.tagName !== "SUMMARY") return true;
    node = parent;
  }
  return false;
}

function hiddenFromView(element: Element): boolean {
  let node: Element | null = element;
  while (node) {
    if (node.hasAttribute("hidden") || node.getAttribute("aria-hidden") === "true") return true;
    node = node.parentElement;
  }
  return false;
}

/**
 * Words of static prose visible at rest inside one region.
 *
 * Text nodes are walked individually rather than reading `textContent` off each prose
 * container, because a container can hold both prose and exempt content: a change-summary
 * `<li>` is a `data-chip` category badge, then the backend's own one-line summary, then a
 * "Discards" glyph. Only the middle part is text this component authored, and reading
 * `textContent` would charge the two chips against the budget § 10 exempts them from.
 */
export function staticWords(root: HTMLElement): { count: number; samples: string[] } {
  const texts: string[] = [];

  for (const element of Array.from(root.querySelectorAll(PROSE))) {
    // Only the outermost prose container is walked; a nested one is covered by it.
    if (element.parentElement?.closest(PROSE)) continue;
    if (element.closest(EXCLUDED_ANCESTORS)) continue;
    if (element.closest(".font-mono")) continue;
    if (element.closest("[data-chip]")) continue;
    if (hiddenFromView(element)) continue;
    if (insideClosedDetails(element)) continue;

    const parts: string[] = [];
    const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node !== null; node = walker.nextNode()) {
      const holder = node.parentElement;
      if (!holder) continue;
      if (holder.closest(EXCLUDED_ANCESTORS)) continue;
      if (holder.closest(".font-mono")) continue;
      if (holder.closest("[data-chip]")) continue;
      if (hiddenFromView(holder)) continue;
      if (insideClosedDetails(holder)) continue;
      parts.push(node.textContent ?? "");
    }
    const text = parts.join(" ").replace(/\s+/g, " ").trim();
    if (text.length > 0) texts.push(text);
  }

  const count = texts
    .join(" ")
    .split(/\s+/)
    .filter((token) => /[A-Za-z]/.test(token)).length;
  return { count, samples: texts };
}

/**
 * Every word visible at rest inside one region — labels, values, units, chips, headings,
 * button captions and prose alike. This is the *total* the owner asked to see next to the
 * prose figure: § 10's budget is defined on explanatory copy, and `staticWords` measures
 * that, but a panel can be within its prose budget and still be crowded. Reporting both
 * keeps the two questions apart instead of redefining one as the other.
 *
 * The same visibility rules apply (hidden, aria-hidden, closed `<details>` bodies and
 * portalled popovers are not on screen), and the same token rule (a word has a letter).
 */
export function visibleWords(root: HTMLElement): number {
  const parts: string[] = [];
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node !== null; node = walker.nextNode()) {
    const holder = node.parentElement;
    if (!holder) continue;
    if (holder.closest("script, style, .sr-only")) continue;
    if (hiddenFromView(holder)) continue;
    if (insideClosedDetails(holder)) continue;
    parts.push(node.textContent ?? "");
  }
  return parts
    .join(" ")
    .split(/\s+/)
    .filter((token) => /[A-Za-z]/.test(token)).length;
}

async function renderAtRest(): Promise<void> {
  render(<App client={fake} />);
  await waitFor(() => {
    expect(screen.queryByText("Starting DetailOriented Pro…")).toBeNull();
  });
  await waitFor(() => {
    expect(useQueueStore.getState().items.length).toBeGreaterThan(0);
  });

  const first = useQueueStore.getState().items[0];
  if (!first) throw new Error("the double started with an empty queue");
  useQueueStore.getState().select(first.id, "replace");

  // An exact preview is the most talkative state: an exact byte count, its basis, the
  // cache key and the "Exact export preview" badge are all live.
  await waitFor(() => {
    expect(usePreviewStore.getState().result).not.toBeNull();
  });
  const settings = useSettingsStore.getState().effective(first.id);
  usePreviewStore.getState().setFidelity("exact");
  await usePreviewStore.getState().request(first.id, settings, useViewerStore.getState().frameIndex, "exact");
  await waitFor(() => {
    expect(usePreviewStore.getState().result?.fidelity).toBe("exact");
  });
  // The settings panel revalidates on a 250 ms debounce; the change summary is part of
  // what is being measured, so wait for it rather than measuring the panel mid-flight.
  await waitFor(
    () => {
      expect(useSettingsStore.getState().validation[first.id]).toBeDefined();
    },
    { timeout: 4000 },
  );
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

describe("copy budget (UI contract § 10)", () => {
  it("keeps static prose at rest inside the budget, and reports the reduction", async () => {
    await renderAtRest();

    const settingsRegion = screen.getByRole("region", { name: "Export settings" });
    const viewerRegion = screen.getByTestId("viewer-readouts");
    const queueRegion = screen.getByRole("region", { name: "Queue" });
    const settings = staticWords(settingsRegion);
    const viewer = staticWords(viewerRegion);
    const queue = staticWords(queueRegion);
    const visible = {
      settings: visibleWords(settingsRegion),
      viewer: visibleWords(viewerRegion),
      queue: visibleWords(queueRegion),
    };

    const total = settings.count + viewer.count + queue.count;
    const beforeTotal = BEFORE.settings + BEFORE.viewer + BEFORE.queue;
    const drop = (n: number, before: number): string =>
      `${String(before)} → ${String(n)} (−${before === 0 ? "0" : ((1 - n / before) * 100).toFixed(1)}%)`;

    // The printed reduction is the deliverable of this test, not a debugging leftover.
    // The surviving lines are printed too, so what is left is reviewable rather than a
    // number to be taken on trust. Two figures per region: the explanatory prose § 10
    // budgets, and every visible word including labels, values, units and chips.
    console.log(
      [
        "[copy-budget] static prose words visible at rest, before → after",
        `  settings panel   ${drop(settings.count, BEFORE.settings)}`,
        `  viewer readouts  ${drop(viewer.count, BEFORE.viewer)}`,
        `  queue panel      ${drop(queue.count, BEFORE.queue)}`,
        `  total            ${drop(total, beforeTotal)}`,
        "[copy-budget] every visible word at rest (labels, values, units, chips and prose)",
        `  settings panel   ${String(visible.settings)}`,
        `  viewer readouts  ${String(visible.viewer)}`,
        `  queue panel      ${String(visible.queue)}`,
        ...(settings.samples.length > 0
          ? ["  settings panel, what remains:", ...settings.samples.map((t) => `    · ${t}`)]
          : []),
        ...(viewer.samples.length > 0
          ? ["  viewer readouts, what remains:", ...viewer.samples.map((t) => `    · ${t}`)]
          : []),
        ...(queue.samples.length > 0
          ? ["  queue panel, what remains:", ...queue.samples.map((t) => `    · ${t}`)]
          : []),
      ].join("\n"),
    );

    expect(settings.count, `settings panel prose:\n  ${settings.samples.join("\n  ")}`).toBeLessThanOrEqual(
      60,
    );
    expect(viewer.count, `viewer readout prose:\n  ${viewer.samples.join("\n  ")}`).toBeLessThanOrEqual(20);
    expect(queue.count, `queue panel prose:\n  ${queue.samples.join("\n  ")}`).toBeLessThanOrEqual(10);
  }, 30000);
});
