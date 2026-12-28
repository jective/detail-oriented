/**
 * Undo/redo middleware.
 *
 * The behaviours asserted here are the ones the settings panel depends on: only the
 * tracked slice is undone, dragging a slider collapses into one step, an explicit
 * transaction is one step, hydration is invisible to history, and the depth limit drops
 * the oldest steps rather than the newest.
 */
import { beforeEach, describe, expect, it } from "vitest";
import { create } from "zustand";
import { deepEqual, labelledSetterOf, withHistory, type HistoryState } from "./history";

type Slice = { value: number; nested: { list: number[] } };
type State = Slice & {
  untracked: string;
  bump: (by: number) => void;
  setUntracked: (v: string) => void;
  setList: (list: number[]) => void;
};

let clock = 0;
const now = (): number => clock;

function makeStore() {
  clock = 0;
  return create<State & HistoryState<Slice>>()(
    withHistory<State, Slice>(
      {
        partialize: (s) => ({ value: s.value, nested: s.nested }),
        apply: (slice) => ({ value: slice.value, nested: slice.nested }),
        limit: 4,
        coalesceMs: 100,
        now,
      },
      (set, get) => ({
        value: 0,
        nested: { list: [] },
        untracked: "",
        bump: (by) => {
          set({ value: get().value + by });
        },
        setUntracked: (untracked) => {
          set({ untracked });
        },
        setList: (list) => {
          set({ nested: { list } });
        },
      }),
    ),
  );
}

let store: ReturnType<typeof makeStore>;

beforeEach(() => {
  store = makeStore();
});

describe("deepEqual", () => {
  it("compares nested structures by value", () => {
    expect(deepEqual({ a: [1, { b: 2 }] }, { a: [1, { b: 2 }] })).toBe(true);
    expect(deepEqual({ a: [1, { b: 2 }] }, { a: [1, { b: 3 }] })).toBe(false);
  });

  it("distinguishes arrays from objects and differing key counts", () => {
    expect(deepEqual([1, 2], { 0: 1, 1: 2 })).toBe(false);
    expect(deepEqual({ a: 1 }, { a: 1, b: undefined })).toBe(false);
  });
});

describe("withHistory", () => {
  it("records a step per tracked change and restores it", () => {
    store.getState().bump(1);
    clock += 1000;
    store.getState().bump(2);
    expect(store.getState().value).toBe(3);
    expect(store.getState().history.past).toHaveLength(2);

    store.getState().undo();
    expect(store.getState().value).toBe(1);
    store.getState().undo();
    expect(store.getState().value).toBe(0);
    expect(store.getState().canUndo()).toBe(false);

    store.getState().redo();
    expect(store.getState().value).toBe(1);
  });

  it("ignores changes outside the tracked slice", () => {
    store.getState().setUntracked("hello");
    expect(store.getState().history.past).toHaveLength(0);
    expect(store.getState().canUndo()).toBe(false);
  });

  it("ignores a set that leaves the slice equal", () => {
    store.getState().bump(0);
    expect(store.getState().history.past).toHaveLength(0);
  });

  it("collapses same-labelled changes inside the coalesce window into one step", () => {
    const labelled = labelledSetterOf(store);
    labelled("Quality", { value: 10 });
    clock += 10;
    labelled("Quality", { value: 20 });
    clock += 10;
    labelled("Quality", { value: 30 });
    expect(store.getState().history.past).toHaveLength(1);

    store.getState().undo();
    // The whole drag is one step, back to where it started.
    expect(store.getState().value).toBe(0);
  });

  it("does not collapse across the coalesce window or across labels", () => {
    const labelled = labelledSetterOf(store);
    labelled("Quality", { value: 10 });
    clock += 500;
    labelled("Quality", { value: 20 });
    labelled("Effort", { value: 30 });
    expect(store.getState().history.past).toHaveLength(3);
  });

  it("names the step the undo and redo buttons would apply", () => {
    labelledSetterOf(store)("Switch destination to WEBP", { value: 7 });
    expect(store.getState().history.undoLabel).toBe("Switch destination to WEBP");
    store.getState().undo();
    expect(store.getState().history.redoLabel).toBe("Switch destination to WEBP");
    expect(store.getState().history.undoLabel).toBeNull();
  });

  it("groups a transaction into a single step", () => {
    store.getState().transact("Reset section", () => {
      store.getState().bump(1);
      store.getState().bump(1);
      store.getState().bump(1);
    });
    expect(store.getState().value).toBe(3);
    expect(store.getState().history.past).toHaveLength(1);
    expect(store.getState().history.undoLabel).toBe("Reset section");
    store.getState().undo();
    expect(store.getState().value).toBe(0);
  });

  it("joins nested transactions into the outer step", () => {
    store.getState().transact("Outer", () => {
      store.getState().bump(1);
      store.getState().transact("Inner", () => {
        store.getState().bump(1);
      });
    });
    expect(store.getState().history.past).toHaveLength(1);
    expect(store.getState().history.undoLabel).toBe("Outer");
  });

  it("applies withoutHistory changes with no history effect", () => {
    store.getState().withoutHistory(() => {
      store.getState().bump(5);
    });
    expect(store.getState().value).toBe(5);
    expect(store.getState().history.past).toHaveLength(0);
  });

  it("clears the redo stack when a new change is made after an undo", () => {
    store.getState().bump(1);
    clock += 1000;
    store.getState().bump(1);
    store.getState().undo();
    expect(store.getState().canRedo()).toBe(true);
    clock += 1000;
    store.getState().bump(9);
    expect(store.getState().canRedo()).toBe(false);
  });

  it("drops the oldest steps once the limit is reached", () => {
    for (let i = 0; i < 10; i += 1) {
      clock += 1000;
      store.getState().bump(1);
    }
    expect(store.getState().history.past).toHaveLength(4);
    // Undoing every retained step reaches the oldest retained snapshot, not zero.
    for (let i = 0; i < 4; i += 1) store.getState().undo();
    expect(store.getState().value).toBe(6);
  });

  it("snapshots deeply, so mutating live state does not corrupt a stored step", () => {
    store.getState().setList([1, 2]);
    clock += 1000;
    store.getState().setList([1, 2, 3]);
    store.getState().undo();
    expect(store.getState().nested.list).toEqual([1, 2]);
  });

  it("clearHistory empties both stacks", () => {
    store.getState().bump(1);
    store.getState().clearHistory();
    expect(store.getState().canUndo()).toBe(false);
    expect(store.getState().canRedo()).toBe(false);
  });
});
