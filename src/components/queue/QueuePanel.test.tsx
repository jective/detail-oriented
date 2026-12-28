/**
 * Queue panel with a very large queue.
 *
 * The point of virtualization is that the DOM cost is bounded by the viewport, not by the
 * queue length. This test loads 10,000 items and asserts that (a) only a viewport-sized
 * window of rows exists in the DOM, (b) filtering that many items stays interactive, and
 * (c) the panel still announces the true totals.
 *
 * The timings printed by `measure()` are recorded in docs/dev/frontend.md. They are jsdom
 * numbers on one machine — useful as a regression signal for the *algorithm* (linear, not
 * quadratic; no per-item DOM), and not a claim about frame rate in the real webview.
 */
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { QueueItem } from "../../ipc/commands";
import { FakeIpc } from "../../ipc/fake/fake-ipc";
import { IpcProvider } from "../../ipc/provider";
import { bindIpc } from "../../store/ipc-binding";
import { resetQueueStore, useQueueStore, visibleItems } from "../../store/queue-store";
import { resetSettingsStore } from "../../store/settings-store";
import { TooltipRoot } from "../ui/primitives";
import { QueuePanel } from "./QueuePanel";

const ITEM_COUNT = 10_000;

function syntheticQueue(count: number): QueueItem[] {
  const items: QueueItem[] = [];
  for (let i = 0; i < count; i += 1) {
    const index = String(i).padStart(5, "0");
    items.push({
      id: `item-${index}`,
      display_name: `${i % 3 === 0 ? "shoot" : "screen"}-${index}.${i % 2 === 0 ? "jpg" : "png"}`,
      display_path: `D:\\bulk\\${String(i % 40)}\\file-${index}`,
      size: BigInt(100_000 + i * 7),
      mtime_ms: BigInt(1_700_000_000_000 + i),
      root: "root-1",
    });
  }
  return items;
}

/** Wall time of `fn`, in milliseconds. */
function measure(fn: () => void): number {
  const start = performance.now();
  fn();
  return performance.now() - start;
}

let fake: FakeIpc;
const timings: Record<string, number> = {};

function renderPanel(): void {
  render(
    <IpcProvider client={fake}>
      <TooltipRoot>
        <QueuePanel />
      </TooltipRoot>
    </IpcProvider>,
  );
}

beforeEach(() => {
  resetQueueStore();
  resetSettingsStore();
  fake = new FakeIpc({ latencyMs: 0, emptyQueue: true });
  bindIpc(fake);
});

afterEach(() => {
  fake.dispose();
  bindIpc(null);
});

describe("QueuePanel with 10,000 items", () => {
  it("keeps only a viewport-sized window of rows in the DOM", () => {
    useQueueStore.getState().setItems(syntheticQueue(ITEM_COUNT));
    timings.render = measure(renderPanel);

    const list = screen.getByRole("listbox", { name: "Queued files" });
    const rows = within(list).getAllByRole("option");

    // 900px of viewport at 56px per row is ~16 rows, plus overscan on both sides.
    expect(rows.length).toBeGreaterThan(0);
    expect(rows.length).toBeLessThan(60);
    expect(useQueueStore.getState().items).toHaveLength(ITEM_COUNT);
  });

  it("mounts a 10,000-item queue in far less than linear DOM cost", () => {
    // Honest statement of what virtualization buys: the *DOM* is bounded by the viewport
    // (asserted above), but mounting is still O(n) in cheap array work, because the
    // virtualizer allocates one measurement record per item. A hundredfold increase in
    // item count must therefore cost far less than a hundredfold increase in time.
    useQueueStore.getState().setItems(syntheticQueue(100));
    timings.mount100 = measure(renderPanel);
    cleanup();

    resetQueueStore();
    useQueueStore.getState().setItems(syntheticQueue(ITEM_COUNT));
    timings.mount10k = measure(renderPanel);

    const ratio = timings.mount10k / Math.max(1, timings.mount100);
    // 100x the items. Anything approaching 100x the time would mean per-item DOM.
    expect(ratio).toBeLessThan(25);
  });

  it("reports the true total, not the number of rendered rows", () => {
    useQueueStore.getState().setItems(syntheticQueue(ITEM_COUNT));
    renderPanel();
    expect(screen.getByRole("heading", { name: /Queue/ }).textContent).toContain(String(ITEM_COUNT));
  });

  it("sorts and filters 10,000 items well inside an interactive budget", () => {
    const items = syntheticQueue(ITEM_COUNT);
    useQueueStore.getState().setItems(items);

    timings.sort = measure(() => {
      useQueueStore.getState().setSort("size");
      visibleItems(useQueueStore.getState());
    });
    timings.filter = measure(() => {
      useQueueStore.getState().setFilter({ text: "shoot" });
      visibleItems(useQueueStore.getState());
    });

    // Generous ceilings: the assertion is "not accidentally quadratic", not a frame budget.
    expect(timings.sort).toBeLessThan(1500);
    expect(timings.filter).toBeLessThan(500);
    expect(visibleItems(useQueueStore.getState())).toHaveLength(Math.ceil(ITEM_COUNT / 3));
  });

  it("narrows the list when the user types in the filter box", async () => {
    const user = userEvent.setup();
    useQueueStore.getState().setItems(syntheticQueue(200));
    renderPanel();

    await user.type(screen.getByLabelText("Filter the queue by file name or path"), "shoot");
    expect(useQueueStore.getState().filter.text).toBe("shoot");
    expect(screen.getByRole("heading", { name: /Queue/ }).textContent).toContain("of 200");
  });

  it("shows the empty state, not an empty list, when nothing is queued", () => {
    renderPanel();
    expect(screen.getByText("No files queued")).toBeTruthy();
    expect(screen.queryByRole("listbox")).toBeNull();
  });

  it("distinguishes an empty queue from a queue hidden by filters", () => {
    useQueueStore.getState().setItems(syntheticQueue(50));
    useQueueStore.getState().setFilter({ text: "no-such-file" });
    renderPanel();
    expect(screen.getByText("No items match these filters")).toBeTruthy();
  });

  it("marks the list as multi-selectable for assistive technology", () => {
    useQueueStore.getState().setItems(syntheticQueue(20));
    renderPanel();
    const list = screen.getByRole("listbox", { name: "Queued files" });
    expect(list.getAttribute("aria-multiselectable")).toBe("true");
  });

  it("selects a row on click and reflects it in aria-selected", async () => {
    const user = userEvent.setup();
    useQueueStore.getState().setItems(syntheticQueue(20));
    renderPanel();

    const rows = within(screen.getByRole("listbox")).getAllByRole("option");
    const first = rows[0];
    expect(first).toBeTruthy();
    await user.click(first as HTMLElement);
    expect(useQueueStore.getState().selection).toHaveLength(1);
  });

  it("adds dropped paths through the backend rather than resolving them in the webview", async () => {
    renderPanel();
    fake.emitDragDrop({ type: "drop", paths: ["D:\\dropped\\a.jpg", "D:\\dropped\\folder"] });
    await new Promise((resolve) => setTimeout(resolve, 0));
    // The store recorded a scan started by `add_dropped_paths`; the paths themselves were
    // never turned into queue items by the frontend.
    expect(useQueueStore.getState().scan.scanId).not.toBeNull();
  });

  it("prints the measured timings for docs/dev/frontend.md", () => {
    // Not an assertion — a record of what this run measured, so the documented numbers can
    // be refreshed honestly instead of being remembered.
    const summary = Object.entries(timings)
      .map(([name, ms]) => `${name}=${ms.toFixed(1)}ms`)
      .join(" ");
    expect(summary.length).toBeGreaterThan(0);
    console.log(`[queue-perf] items=${String(ITEM_COUNT)} ${summary}`);
  });
});
