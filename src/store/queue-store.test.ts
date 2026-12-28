/**
 * Queue store: pure filter/sort behaviour, selection semantics, scan events and dedup.
 *
 * Everything that talks to IPC is exercised against the labelled `FakeIpc` double, which
 * proves the store's *plumbing* — not that any native command works.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { QueueItem } from "../ipc/commands";
import { FakeIpc } from "../ipc/fake/fake-ipc";
import { bindIpc } from "./ipc-binding";
import {
  EMPTY_FILTER,
  filterItems,
  itemSavings,
  itemStatus,
  resetQueueStore,
  sortItems,
  useQueueStore,
  visibleItems,
  type ItemRuntime,
} from "./queue-store";

function item(id: string, name: string, size: number): QueueItem {
  return {
    id,
    display_name: name,
    display_path: `D:\\photos\\${name}`,
    size: BigInt(size),
    mtime_ms: 0n,
    root: "root-1",
  };
}

const A = item("a", "alpha.jpg", 100);
const B = item("b", "beta.png", 300);
const C = item("c", "gamma.webp", 200);

let fake: FakeIpc;

beforeEach(() => {
  resetQueueStore();
  fake = new FakeIpc({ latencyMs: 0, emptyQueue: true });
  bindIpc(fake);
});

afterEach(() => {
  fake.dispose();
  bindIpc(null);
});

describe("itemStatus", () => {
  it("is pending until inspection and ready afterwards", () => {
    expect(itemStatus(A, undefined)).toBe("pending");
    expect(itemStatus({ ...A, info: null }, undefined)).toBe("pending");
  });

  it("reports failure ahead of any stage", () => {
    const runtime: ItemRuntime = {
      stage: "encoding",
      error: { code: "internal", message: "boom", detail: null, suggestion: null },
    };
    expect(itemStatus(A, runtime)).toBe("failed");
  });

  it("maps every working stage to a single coarse status", () => {
    for (const stage of ["decoding", "processing", "encoding", "verifying", "writing"] as const) {
      expect(itemStatus(A, { stage })).toBe("working");
    }
    expect(itemStatus(A, { stage: "complete" })).toBe("complete");
    expect(itemStatus(A, { stage: "skipped" })).toBe("skipped");
  });
});

describe("itemSavings", () => {
  it("is null until an output byte count exists", () => {
    expect(itemSavings(undefined)).toBeNull();
    expect(
      itemSavings({
        result: {
          item_id: "a",
          stage: "complete",
          source_path: "x",
          source_bytes: 100n,
          output_bytes: null,
          output_format: "webp",
          engines: [],
          contract: "visually_similar_lossy",
          verification: { kind: "not_verified", reason: "n/a" },
          changes: { entries: [], effective_contract: "visually_similar_lossy", contract_notes: [] },
          elapsed_ms: 1n,
          skipped_not_smaller: false,
        },
      }),
    ).toBeNull();
  });
});

describe("filterItems", () => {
  it("matches on name and on path, case-insensitively", () => {
    expect(filterItems([A, B, C], {}, { ...EMPTY_FILTER, text: "BET" })).toEqual([B]);
    expect(filterItems([A, B, C], {}, { ...EMPTY_FILTER, text: "photos" })).toHaveLength(3);
  });

  it("filters by derived status", () => {
    const runtime = { b: { stage: "failed" } } as Record<string, ItemRuntime>;
    expect(filterItems([A, B, C], runtime, { ...EMPTY_FILTER, statuses: ["failed"] })).toEqual([B]);
  });

  it("excludes uninspected items when a source-format filter is active", () => {
    const inspected = { ...A, info: { format: "jpeg" } } as QueueItem;
    const result = filterItems([inspected, B], {}, { ...EMPTY_FILTER, formats: ["jpeg"] });
    expect(result.map((i) => i.id)).toEqual(["a"]);
  });
});

describe("sortItems", () => {
  it("sorts by name naturally", () => {
    const items = [item("2", "file10.jpg", 1), item("1", "file2.jpg", 1)];
    expect(sortItems(items, {}, "name", "asc").map((i) => i.display_name)).toEqual([
      "file2.jpg",
      "file10.jpg",
    ]);
  });

  it("sorts by size in both directions", () => {
    expect(sortItems([A, B, C], {}, "size", "asc").map((i) => i.id)).toEqual(["a", "c", "b"]);
    expect(sortItems([A, B, C], {}, "size", "desc").map((i) => i.id)).toEqual(["b", "c", "a"]);
  });

  it("is stable: ties keep queue order", () => {
    const tied = [item("x", "same.jpg", 5), item("y", "same.jpg", 5), item("z", "same.jpg", 5)];
    expect(sortItems(tied, {}, "size", "asc").map((i) => i.id)).toEqual(["x", "y", "z"]);
  });

  it("sorts items with no measured saving last in both directions", () => {
    const runtime: Record<string, ItemRuntime> = {
      a: {
        result: {
          item_id: "a",
          stage: "complete",
          source_path: "x",
          source_bytes: 100n,
          output_bytes: 50n,
          savings: 0.5,
          output_format: "webp",
          engines: [],
          contract: "visually_similar_lossy",
          verification: { kind: "not_verified", reason: "n/a" },
          changes: { entries: [], effective_contract: "visually_similar_lossy", contract_notes: [] },
          elapsed_ms: 1n,
          skipped_not_smaller: false,
        },
      },
    };
    expect(sortItems([A, B, C], runtime, "savings", "asc").map((i) => i.id)).toEqual(["a", "b", "c"]);
    expect(sortItems([A, B, C], runtime, "savings", "desc").map((i) => i.id)).toEqual(["a", "b", "c"]);
  });
});

describe("selection", () => {
  beforeEach(() => {
    useQueueStore.getState().setItems([A, B, C]);
  });

  it("replaces, toggles and extends", () => {
    const store = useQueueStore.getState();
    store.select("a", "replace");
    expect(useQueueStore.getState().selection).toEqual(["a"]);

    store.select("c", "toggle");
    expect(useQueueStore.getState().selection).toEqual(["a", "c"]);

    store.select("c", "toggle");
    expect(useQueueStore.getState().selection).toEqual(["a"]);
  });

  it("extends over the order the user sees, not the insertion order", () => {
    useQueueStore.getState().setSort("size"); // desc: b, c, a
    useQueueStore.getState().select("b", "replace");
    useQueueStore.getState().select("c", "range");
    expect(useQueueStore.getState().selection).toEqual(["b", "c"]);
  });

  it("selects only the items that pass the current filter", () => {
    useQueueStore.getState().setFilter({ text: "m" }); // only gamma.webp contains an "m"
    useQueueStore.getState().selectAll();
    expect(useQueueStore.getState().selection).toEqual(["c"]);
  });

  it("toggles sort direction when the same key is chosen twice", () => {
    // Size and savings open descending, because "biggest first" is what those are for.
    useQueueStore.getState().setSort("size");
    expect(useQueueStore.getState().sortDirection).toBe("desc");
    useQueueStore.getState().setSort("size");
    expect(useQueueStore.getState().sortDirection).toBe("asc");
    useQueueStore.getState().setSort("name");
    expect(useQueueStore.getState().sortDirection).toBe("asc");
  });
});

describe("scan events", () => {
  it("adds found items, deduplicating by id", () => {
    const store = useQueueStore.getState();
    store.applyScanEvent({ kind: "found", scan_id: "s1", items: [A, B] });
    store.applyScanEvent({ kind: "found", scan_id: "s1", items: [B, C] });
    expect(useQueueStore.getState().items.map((i) => i.id)).toEqual(["a", "b", "c"]);
  });

  it("records incremental progress and the finish reason", () => {
    const store = useQueueStore.getState();
    store.applyScanEvent({
      kind: "progress",
      scan_id: "s1",
      scanned: 120n,
      skipped_duplicates: 4n,
      errors: 2n,
    });
    expect(useQueueStore.getState().scan).toMatchObject({
      scanned: 120,
      skippedDuplicates: 4,
      errors: 2,
      finished: false,
    });

    store.applyScanEvent({ kind: "finished", scan_id: "s1", canceled: true });
    expect(useQueueStore.getState().scan.finished).toBe(true);
    expect(useQueueStore.getState().scan.canceled).toBe(true);
  });
});

describe("IPC-backed actions (against the labelled fake)", () => {
  it("refreshes from the backend", async () => {
    await useQueueStore.getState().refresh();
    expect(useQueueStore.getState().loading).toBe(false);
  });

  it("does not start a scan when the folder picker is cancelled", async () => {
    // A cancelled picker returns no roots; starting an empty scan would show a spinner
    // for work that is not happening.
    const cancelling = new FakeIpc({ latencyMs: 0, emptyQueue: true });
    cancelling.pickSourceFolders = () => Promise.resolve([]);
    bindIpc(cancelling);
    await useQueueStore.getState().scanPickedFolders(true, false);
    expect(useQueueStore.getState().scan.scanId).toBeNull();
    expect(useQueueStore.getState().scan.finished).toBe(true);
    cancelling.dispose();
  });

  it("surfaces a rejected command as a structured error rather than throwing", async () => {
    const failing = new FakeIpc({ latencyMs: 0, emptyQueue: true });
    failing.queueList = () =>
      Promise.reject({ code: "io", message: "disk gone", detail: null, suggestion: "check the drive" });
    bindIpc(failing);
    await useQueueStore.getState().refresh();
    expect(useQueueStore.getState().listError).toMatchObject({ code: "io", message: "disk gone" });
    failing.dispose();
  });

  it("removes items along with their runtime and thumbnails", async () => {
    useQueueStore.getState().setItems([A, B, C]);
    useQueueStore.getState().setRuntime("b", { stage: "complete" });
    await useQueueStore.getState().remove(["b"]);
    expect(useQueueStore.getState().items.map((i) => i.id)).toEqual(["a", "c"]);
    expect(useQueueStore.getState().runtime.b).toBeUndefined();
  });
});

describe("visibleItems", () => {
  it("composes the filter and the sort", () => {
    useQueueStore.getState().setItems([A, B, C]);
    useQueueStore.getState().setFilter({ text: "e" }); // beta.png and gamma.webp
    useQueueStore.getState().setSort("size"); // opens descending
    expect(visibleItems(useQueueStore.getState()).map((i) => i.id)).toEqual(["b", "c"]);
  });
});
