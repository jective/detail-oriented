/**
 * Undo/redo middleware for Zustand.
 *
 * Brief §9 requires parameter undo/redo. This middleware tracks a *slice* of the store
 * (the export settings and per-item overrides) rather than the whole state, so undoing a
 * parameter change does not also undo an unrelated selection or viewer change.
 *
 * Behaviour:
 *  · every `set` that changes the tracked slice pushes the previous slice onto `past`
 *    and clears `future`;
 *  · consecutive changes carrying the same label within `coalesceMs` collapse into one
 *    step, so dragging a slider is a single undo;
 *  · `transact(label, fn)` groups several changes into one step (nested calls join the
 *    outer step);
 *  · `withoutHistory(fn)` applies changes with no history effect — used when applying an
 *    undo, hydrating persisted state, or loading a project.
 *
 * Tested in `src/store/history.test.ts`.
 */
import type { StateCreator, StoreApi } from "zustand";

export type HistoryOptions<T, S> = {
  /** The slice to track. Must return a value that survives `structuredClone`. */
  partialize: (state: T) => S;
  /** Write a tracked slice back into the store. */
  apply: (slice: S) => Partial<T>;
  /** Maximum undo depth. Older steps are discarded. */
  limit?: number;
  /** Same-label changes closer together than this collapse into one step. */
  coalesceMs?: number;
  /** Injected clock, so tests do not depend on wall time. */
  now?: () => number;
};

export type HistoryEntry<S> = { slice: S; label: string };

export type HistoryState<S> = {
  history: {
    past: Array<HistoryEntry<S>>;
    future: Array<HistoryEntry<S>>;
    /** Label of the step `undo()` would revert, for the button tooltip. */
    undoLabel: string | null;
    /** Label of the step `redo()` would reapply. */
    redoLabel: string | null;
  };
  undo: () => void;
  redo: () => void;
  canUndo: () => boolean;
  canRedo: () => boolean;
  clearHistory: () => void;
  transact: <R>(label: string, fn: () => R) => R;
  withoutHistory: <R>(fn: () => R) => R;
};

/** Structural equality that also handles bigint, Date and typed arrays by value. */
export function deepEqual(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (typeof a !== typeof b) return false;
  if (a === null || b === null || typeof a !== "object" || typeof b !== "object") return false;
  if (Array.isArray(a) !== Array.isArray(b)) return false;
  if (Array.isArray(a) && Array.isArray(b)) {
    if (a.length !== b.length) return false;
    return a.every((v, i) => deepEqual(v, b[i]));
  }
  const ka = Object.keys(a);
  const kb = Object.keys(b);
  if (ka.length !== kb.length) return false;
  return ka.every(
    (k) =>
      Object.prototype.hasOwnProperty.call(b, k) &&
      deepEqual((a as Record<string, unknown>)[k], (b as Record<string, unknown>)[k]),
  );
}

const DEFAULT_LABEL = "Change";

/** The creator receives the full store's `set`/`get` but returns only the domain slice. */
export type HistoryCreator<T extends object, S> = (
  set: StoreApi<T & HistoryState<S>>["setState"],
  get: StoreApi<T & HistoryState<S>>["getState"],
  api: StoreApi<T & HistoryState<S>>,
) => T;

export function withHistory<T extends object, S>(
  options: HistoryOptions<T, S>,
  creator: HistoryCreator<T, S>,
): StateCreator<T & HistoryState<S>, [], []> {
  const limit = options.limit ?? 100;
  const coalesceMs = options.coalesceMs ?? 400;
  const now = options.now ?? (() => Date.now());

  return (set, get, api) => {
    type Full = T & HistoryState<S>;

    let suspended = 0;
    let depth = 0;
    let groupLabel: string | null = null;
    /** Slice captured when the current transaction opened. */
    let groupBaseline: S | null = null;
    let lastPushLabel: string | null = null;
    let lastPushAt = -Infinity;

    const snapshot = (state: Full): S => structuredClone(options.partialize(state));

    const setHistory = (mutate: (h: HistoryState<S>["history"]) => HistoryState<S>["history"]): void => {
      const current = get().history;
      const next = mutate(current);
      set({
        history: {
          ...next,
          undoLabel: next.past.length > 0 ? (next.past[next.past.length - 1]?.label ?? null) : null,
          redoLabel: next.future.length > 0 ? (next.future[next.future.length - 1]?.label ?? null) : null,
        },
      } as Partial<Full>);
    };

    const pushPast = (slice: S, label: string): void => {
      const t = now();
      const coalesce =
        lastPushLabel === label && t - lastPushAt < coalesceMs && get().history.past.length > 0;
      lastPushLabel = label;
      lastPushAt = t;
      if (coalesce) {
        // Keep the older snapshot; only clear the redo stack.
        setHistory((h) => ({ ...h, future: [] }));
        return;
      }
      setHistory((h) => {
        const past = [...h.past, { slice, label }];
        return { ...h, past: past.length > limit ? past.slice(past.length - limit) : past, future: [] };
      });
    };

    const trackedSet: StoreApi<Full>["setState"] = (partial, replace) => {
      if (suspended > 0) {
        set(partial as Parameters<typeof set>[0], replace as false | undefined);
        return;
      }
      const before = snapshot(get());
      set(partial as Parameters<typeof set>[0], replace as false | undefined);
      const after = options.partialize(get());
      if (deepEqual(before, after)) return;

      if (depth > 0) {
        // Inside a transaction: remember the baseline once, push on close.
        groupBaseline ??= before;
        return;
      }
      pushPast(before, DEFAULT_LABEL);
    };

    /**
     * Labelled setter used by store actions: identical to `trackedSet` but records the
     * label so the undo button can name the step and consecutive same-label changes
     * coalesce.
     */
    const labelledSet = (label: string, partial: Partial<Full> | ((s: Full) => Partial<Full>)): void => {
      if (suspended > 0) {
        set(partial as Parameters<typeof set>[0]);
        return;
      }
      const before = snapshot(get());
      set(partial as Parameters<typeof set>[0]);
      const after = options.partialize(get());
      if (deepEqual(before, after)) return;
      if (depth > 0) {
        groupBaseline ??= before;
        groupLabel ??= label;
        return;
      }
      pushPast(before, label);
    };

    const history: HistoryState<S> = {
      history: { past: [], future: [], undoLabel: null, redoLabel: null },
      canUndo: () => get().history.past.length > 0,
      canRedo: () => get().history.future.length > 0,
      undo: () => {
        const { past } = get().history;
        const entry = past[past.length - 1];
        if (!entry) return;
        const current = snapshot(get());
        suspended += 1;
        try {
          set(options.apply(entry.slice) as Partial<Full>);
        } finally {
          suspended -= 1;
        }
        lastPushLabel = null;
        setHistory((h) => ({
          ...h,
          past: h.past.slice(0, -1),
          future: [...h.future, { slice: current, label: entry.label }],
        }));
      },
      redo: () => {
        const { future } = get().history;
        const entry = future[future.length - 1];
        if (!entry) return;
        const current = snapshot(get());
        suspended += 1;
        try {
          set(options.apply(entry.slice) as Partial<Full>);
        } finally {
          suspended -= 1;
        }
        lastPushLabel = null;
        setHistory((h) => ({
          ...h,
          future: h.future.slice(0, -1),
          past: [...h.past, { slice: current, label: entry.label }],
        }));
      },
      clearHistory: () => {
        lastPushLabel = null;
        setHistory(() => ({ past: [], future: [], undoLabel: null, redoLabel: null }));
      },
      transact: (label, fn) => {
        depth += 1;
        if (depth === 1) {
          groupLabel = label;
          groupBaseline = null;
        }
        try {
          return fn();
        } finally {
          depth -= 1;
          if (depth === 0) {
            const baseline = groupBaseline;
            const usedLabel = groupLabel ?? label;
            groupBaseline = null;
            groupLabel = null;
            if (baseline !== null) {
              lastPushLabel = null; // an explicit transaction is never coalesced
              pushPast(baseline, usedLabel);
              lastPushLabel = usedLabel;
            }
          }
        }
      },
      withoutHistory: (fn) => {
        suspended += 1;
        try {
          return fn();
        } finally {
          suspended -= 1;
        }
      },
    };

    /**
     * `creator` receives `labelledSet` as an extra argument through the store api, so
     * store actions can name their undo steps. It is attached to the api object rather
     * than the state so it never appears in snapshots.
     */
    (api as StoreApi<Full> & { labelledSet?: typeof labelledSet }).labelledSet = labelledSet;

    return { ...creator(trackedSet, get, api), ...history };
  };
}

/** Retrieve the labelled setter installed by `withHistory` for a store api. */
export function labelledSetterOf<T>(api: StoreApi<T>): (label: string, partial: Partial<T>) => void {
  const found = (api as StoreApi<T> & { labelledSet?: (label: string, partial: Partial<T>) => void })
    .labelledSet;
  if (!found) throw new Error("labelledSet is only available on stores created with withHistory().");
  return found;
}
