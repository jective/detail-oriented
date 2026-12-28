/**
 * Queue state: items, incremental scan results, selection, sorting, filtering,
 * per-item runtime status and the lazy thumbnail cache.
 *
 * Sorting and filtering are pure functions over the item list so they can be tested
 * without React, and the visible list is memoised by the selector rather than stored, so
 * a 10,000-item queue does not duplicate its rows on every keystroke.
 */
import { create } from "zustand";
import type { DoError } from "../bindings/error";
import type { Format } from "../bindings/format";
import type { ImageInfo } from "../bindings/inspect";
import type { ItemResult, Progress, Stage } from "../bindings/job";
import type { QueueItem, ScanEvent } from "../ipc/commands";
import { getIpc } from "./ipc-binding";
import { toDoError } from "./app-store";

export type QueueSortKey = "name" | "size" | "status" | "savings";
export type SortDirection = "asc" | "desc";

/** Coarse status shown as a badge, derived from scan/inspect/batch state. */
export type ItemStatus =
  "pending" | "inspecting" | "ready" | "working" | "complete" | "failed" | "skipped" | "canceled";

export type ItemRuntime = {
  stage?: Stage;
  progress?: Progress;
  message?: string;
  error?: DoError;
  result?: ItemResult;
  inspecting?: boolean;
};

export type QueueFilter = {
  text: string;
  statuses: ItemStatus[];
  formats: Format[];
};

export const EMPTY_FILTER: QueueFilter = { text: "", statuses: [], formats: [] };

export type ScanState = {
  scanId: string | null;
  scanned: number;
  skippedDuplicates: number;
  errors: number;
  finished: boolean;
  canceled: boolean;
};

export type QueueState = {
  items: QueueItem[];
  /** id → runtime status, kept separate so item identity is stable. */
  runtime: Record<string, ItemRuntime>;
  selection: string[];
  /** Anchor for shift-click range selection. */
  anchor: string | null;
  sortKey: QueueSortKey;
  sortDirection: SortDirection;
  filter: QueueFilter;
  scan: ScanState;
  thumbnails: Record<string, { url: string; width: number; height: number }>;
  thumbnailErrors: Record<string, string>;
  listError: DoError | null;
  loading: boolean;

  refresh: () => Promise<void>;
  addItems: (items: QueueItem[]) => void;
  /** Replace the whole list. Used by tests and by the 10k virtualization benchmark. */
  setItems: (items: QueueItem[]) => void;
  applyScanEvent: (event: ScanEvent) => void;
  startScan: (roots: string[], recursive: boolean, followSymlinks: boolean) => Promise<void>;
  /** Open the native directory picker, then scan whatever the user chose. */
  scanPickedFolders: (recursive: boolean, followSymlinks: boolean) => Promise<void>;
  cancelScan: () => Promise<void>;
  pickSources: () => Promise<void>;
  addDroppedPaths: (paths: string[]) => Promise<void>;
  remove: (ids: string[]) => Promise<void>;
  clear: () => Promise<void>;
  select: (id: string, mode: "replace" | "toggle" | "range") => void;
  selectAll: () => void;
  selectNone: () => void;
  setSort: (key: QueueSortKey) => void;
  setFilter: (patch: Partial<QueueFilter>) => void;
  setRuntime: (id: string, patch: ItemRuntime) => void;
  applyItemResult: (result: ItemResult) => void;
  clearRuntime: () => void;
  inspect: (id: string) => Promise<ImageInfo | null>;
  requestThumbnail: (id: string, longEdge: number) => Promise<void>;
  revealInFileManager: (id: string) => Promise<void>;
};

const STAGE_STATUS: Record<Stage, ItemStatus> = {
  queued: "pending",
  inspecting: "inspecting",
  decoding: "working",
  processing: "working",
  encoding: "working",
  verifying: "working",
  writing: "working",
  complete: "complete",
  canceled: "canceled",
  failed: "failed",
  skipped: "skipped",
};

/** Status of one item, derived from its runtime record. */
export function itemStatus(item: QueueItem, runtime: ItemRuntime | undefined): ItemStatus {
  if (!runtime) return item.info ? "ready" : "pending";
  if (runtime.error) return "failed";
  if (runtime.inspecting) return "inspecting";
  if (runtime.stage) return STAGE_STATUS[runtime.stage];
  return item.info ? "ready" : "pending";
}

export const STATUS_LABELS: Record<ItemStatus, string> = {
  pending: "Not inspected",
  inspecting: "Inspecting",
  ready: "Ready",
  working: "Working",
  complete: "Complete",
  failed: "Failed",
  skipped: "Skipped",
  canceled: "Canceled",
};

const STATUS_ORDER: ItemStatus[] = [
  "failed",
  "working",
  "inspecting",
  "pending",
  "ready",
  "skipped",
  "canceled",
  "complete",
];

/** Savings for sorting: only a completed export gives a real number. */
export function itemSavings(runtime: ItemRuntime | undefined): number | null {
  const result = runtime?.result;
  if (!result || result.output_bytes === null || result.output_bytes === undefined) return null;
  return result.savings ?? null;
}

/** Pure filter, exported for tests. */
export function filterItems(
  items: readonly QueueItem[],
  runtime: Record<string, ItemRuntime>,
  filter: QueueFilter,
): QueueItem[] {
  const needle = filter.text.trim().toLowerCase();
  const statuses = new Set(filter.statuses);
  const formats = new Set(filter.formats);
  return items.filter((item) => {
    if (needle.length > 0) {
      const haystack = `${item.display_name}\n${item.display_path}`.toLowerCase();
      if (!haystack.includes(needle)) return false;
    }
    if (statuses.size > 0 && !statuses.has(itemStatus(item, runtime[item.id]))) return false;
    if (formats.size > 0) {
      const format = item.info?.format;
      if (!format || !formats.has(format)) return false;
    }
    return true;
  });
}

/** Pure sort, exported for tests. Stable: ties keep queue order. */
export function sortItems(
  items: readonly QueueItem[],
  runtime: Record<string, ItemRuntime>,
  key: QueueSortKey,
  direction: SortDirection,
): QueueItem[] {
  const sign = direction === "asc" ? 1 : -1;
  const withIndex = items.map((item, index) => ({ item, index }));
  withIndex.sort((a, b) => {
    let cmp = 0;
    switch (key) {
      case "name":
        cmp = a.item.display_name.localeCompare(b.item.display_name, undefined, {
          numeric: true,
          sensitivity: "base",
        });
        break;
      case "size":
        cmp = a.item.size < b.item.size ? -1 : a.item.size > b.item.size ? 1 : 0;
        break;
      case "status":
        cmp =
          STATUS_ORDER.indexOf(itemStatus(a.item, runtime[a.item.id])) -
          STATUS_ORDER.indexOf(itemStatus(b.item, runtime[b.item.id]));
        break;
      case "savings": {
        const sa = itemSavings(runtime[a.item.id]);
        const sb = itemSavings(runtime[b.item.id]);
        // Items with no measured result sort last in both directions: an unknown
        // saving must never look like the best or worst result.
        if (sa === null && sb === null) cmp = 0;
        else if (sa === null) return 1;
        else if (sb === null) return -1;
        else cmp = sa - sb;
        break;
      }
    }
    if (cmp !== 0) return cmp * sign;
    return a.index - b.index;
  });
  return withIndex.map((w) => w.item);
}

const EMPTY_SCAN: ScanState = {
  scanId: null,
  scanned: 0,
  skippedDuplicates: 0,
  errors: 0,
  finished: true,
  canceled: false,
};

export const useQueueStore = create<QueueState>()((set, get) => ({
  items: [],
  runtime: {},
  selection: [],
  anchor: null,
  sortKey: "name",
  sortDirection: "asc",
  filter: EMPTY_FILTER,
  scan: EMPTY_SCAN,
  thumbnails: {},
  thumbnailErrors: {},
  listError: null,
  loading: false,

  refresh: async () => {
    set({ loading: true, listError: null });
    try {
      const items = await getIpc().queueList();
      set({ items, loading: false });
    } catch (cause) {
      set({ loading: false, listError: toDoError(cause, "The queue could not be read.") });
    }
  },

  addItems: (incoming) => {
    const existing = new Set(get().items.map((i) => i.id));
    const fresh = incoming.filter((i) => !existing.has(i.id));
    if (fresh.length === 0) return;
    set({ items: [...get().items, ...fresh] });
  },

  setItems: (items) => {
    set({ items, selection: [], anchor: null });
  },

  applyScanEvent: (event) => {
    switch (event.kind) {
      case "found":
        get().addItems(event.items);
        break;
      case "progress":
        set({
          scan: {
            ...get().scan,
            scanId: event.scan_id,
            scanned: Number(event.scanned),
            skippedDuplicates: Number(event.skipped_duplicates),
            errors: Number(event.errors),
            finished: false,
            canceled: false,
          },
        });
        break;
      case "finished":
        set({ scan: { ...get().scan, scanId: null, finished: true, canceled: event.canceled } });
        break;
    }
  },

  startScan: async (roots, recursive, followSymlinks) => {
    set({ scan: { ...EMPTY_SCAN, finished: false, canceled: false } });
    try {
      const { scan_id } = await getIpc().scanStart(roots, recursive, followSymlinks);
      set({ scan: { ...get().scan, scanId: scan_id } });
    } catch (cause) {
      set({ scan: { ...EMPTY_SCAN }, listError: toDoError(cause, "Scanning could not be started.") });
    }
  },

  scanPickedFolders: async (recursive, followSymlinks) => {
    let roots: string[];
    try {
      roots = await getIpc().pickSourceFolders();
    } catch (cause) {
      set({ listError: toDoError(cause, "The folder picker could not be opened.") });
      return;
    }
    // Cancelling the picker is not an error and must not start an empty scan.
    if (roots.length === 0) return;
    await get().startScan(roots, recursive, followSymlinks);
  },

  cancelScan: async () => {
    const id = get().scan.scanId;
    if (!id) return;
    try {
      await getIpc().scanCancel(id);
    } catch (cause) {
      set({ listError: toDoError(cause, "The scan could not be canceled.") });
    }
  },

  pickSources: async () => {
    try {
      const added = await getIpc().pickSources();
      get().addItems(added);
    } catch (cause) {
      set({ listError: toDoError(cause, "The file picker could not be opened.") });
    }
  },

  addDroppedPaths: async (paths) => {
    if (paths.length === 0) return;
    set({ scan: { ...EMPTY_SCAN, finished: false } });
    try {
      const { scan_id } = await getIpc().addDroppedPaths(paths);
      set({ scan: { ...get().scan, scanId: scan_id } });
    } catch (cause) {
      set({ scan: { ...EMPTY_SCAN }, listError: toDoError(cause, "The dropped paths could not be added.") });
    }
  },

  remove: async (ids) => {
    const drop = new Set(ids);
    try {
      await getIpc().queueRemove(ids);
    } catch (cause) {
      set({ listError: toDoError(cause, "The items could not be removed.") });
      return;
    }
    const runtime = { ...get().runtime };
    const thumbnails = { ...get().thumbnails };
    for (const id of ids) {
      delete runtime[id];
      for (const key of Object.keys(thumbnails)) {
        if (key.startsWith(`${id}@`)) delete thumbnails[key];
      }
    }
    set({
      items: get().items.filter((i) => !drop.has(i.id)),
      selection: get().selection.filter((id) => !drop.has(id)),
      runtime,
      thumbnails,
    });
  },

  clear: async () => {
    try {
      await getIpc().queueClear();
    } catch (cause) {
      set({ listError: toDoError(cause, "The queue could not be cleared.") });
      return;
    }
    set({ items: [], selection: [], anchor: null, runtime: {}, thumbnails: {}, thumbnailErrors: {} });
  },

  select: (id, mode) => {
    const { selection, anchor, items, runtime, filter, sortKey, sortDirection } = get();
    if (mode === "replace") {
      set({ selection: [id], anchor: id });
      return;
    }
    if (mode === "toggle") {
      const next = selection.includes(id) ? selection.filter((s) => s !== id) : [...selection, id];
      set({ selection: next, anchor: id });
      return;
    }
    // range: use the order the user actually sees
    const visible = sortItems(filterItems(items, runtime, filter), runtime, sortKey, sortDirection);
    const from = anchor ? visible.findIndex((i) => i.id === anchor) : -1;
    const to = visible.findIndex((i) => i.id === id);
    if (from < 0 || to < 0) {
      set({ selection: [id], anchor: id });
      return;
    }
    const [lo, hi] = from <= to ? [from, to] : [to, from];
    set({ selection: visible.slice(lo, hi + 1).map((i) => i.id) });
  },

  selectAll: () => {
    const { items, runtime, filter, sortKey, sortDirection } = get();
    const visible = sortItems(filterItems(items, runtime, filter), runtime, sortKey, sortDirection);
    set({ selection: visible.map((i) => i.id), anchor: visible[0]?.id ?? null });
  },

  selectNone: () => {
    set({ selection: [], anchor: null });
  },

  setSort: (key) => {
    const { sortKey, sortDirection } = get();
    if (sortKey === key) {
      set({ sortDirection: sortDirection === "asc" ? "desc" : "asc" });
      return;
    }
    set({ sortKey: key, sortDirection: key === "size" || key === "savings" ? "desc" : "asc" });
  },

  setFilter: (patch) => {
    set({ filter: { ...get().filter, ...patch } });
  },

  setRuntime: (id, patch) => {
    const current = get().runtime[id] ?? {};
    set({ runtime: { ...get().runtime, [id]: { ...current, ...patch } } });
  },

  applyItemResult: (result) => {
    const current = get().runtime[result.item_id] ?? {};
    set({
      runtime: {
        ...get().runtime,
        [result.item_id]: {
          ...current,
          result,
          stage: result.stage,
          ...(result.error ? { error: result.error } : {}),
        },
      },
    });
  },

  clearRuntime: () => {
    set({ runtime: {} });
  },

  inspect: async (id) => {
    get().setRuntime(id, { inspecting: true });
    try {
      const info = await getIpc().inspectItem(id);
      set({
        items: get().items.map((item) => (item.id === id ? { ...item, info } : item)),
      });
      get().setRuntime(id, { inspecting: false });
      return info;
    } catch (cause) {
      get().setRuntime(id, {
        inspecting: false,
        error: toDoError(cause, "This file could not be inspected."),
      });
      return null;
    }
  },

  requestThumbnail: async (id, longEdge) => {
    const key = `${id}@${String(longEdge)}`;
    if (get().thumbnails[key] || get().thumbnailErrors[key]) return;
    // Reserve the key so a fast scroll does not request the same row repeatedly.
    set({ thumbnails: { ...get().thumbnails } });
    try {
      const thumb = await getIpc().thumbnail(id, longEdge);
      set({ thumbnails: { ...get().thumbnails, [key]: thumb } });
    } catch (cause) {
      set({
        thumbnailErrors: {
          ...get().thumbnailErrors,
          [key]: toDoError(cause, "No thumbnail could be produced.").message,
        },
      });
    }
  },

  revealInFileManager: async (id) => {
    const item = get().items.find((i) => i.id === id);
    if (!item) return;
    try {
      await getIpc().openPathInFileManager(item.display_path);
    } catch (cause) {
      set({ listError: toDoError(cause, "The file manager could not be opened.") });
    }
  },
}));

/** Visible items in display order. Memoise in components with `useMemo`. */
export function visibleItems(state: QueueState): QueueItem[] {
  return sortItems(
    filterItems(state.items, state.runtime, state.filter),
    state.runtime,
    state.sortKey,
    state.sortDirection,
  );
}

export function resetQueueStore(): void {
  useQueueStore.setState({
    items: [],
    runtime: {},
    selection: [],
    anchor: null,
    sortKey: "name",
    sortDirection: "asc",
    filter: EMPTY_FILTER,
    scan: EMPTY_SCAN,
    thumbnails: {},
    thumbnailErrors: {},
    listError: null,
    loading: false,
  });
}
