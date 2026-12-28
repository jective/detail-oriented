/**
 * Preview scheduling.
 *
 * Brief §8: a 150–250 ms debounce controls *scheduling*; it is not a promise that an
 * expensive encoder finishes in that time. Request ids increase monotonically and stale
 * results are suppressed. The exactness toggle is a user choice between the quick
 * approximate preview and the full exact-export preview, and the UI always shows which
 * one is on screen.
 */
import { create } from "zustand";
import type { DoError } from "../bindings/error";
import type { PreviewFidelity, PreviewResult } from "../bindings/preview";
import type { ExportSettings } from "../bindings/settings";
import { getIpc } from "./ipc-binding";
import { toDoError } from "./app-store";
import { useQueueStore } from "./queue-store";

/** Scheduling debounce. Not a completion guarantee. */
export const PREVIEW_DEBOUNCE_MS = 180;

/** Long edge an approximate preview reduces the image to before encoding. */
export const APPROXIMATE_MAX_EDGE = 1600;

/**
 * The `max_edge` to send with an approximate preview, or `null` for "do not reduce".
 *
 * `max_edge` reads as a cap, but `do_pipeline::preview` implements it as
 * `ResizeMode::LongEdge { pixels: max_edge }` with `allow_upscale = false`. Asking for
 * 1600 px from a 1024 px source is therefore an **upscale**, which the geometry planner
 * refuses with `incompatible_parameters` — so sending it unconditionally failed every
 * approximate preview of an image smaller than the cap, which is most of them. Sending it
 * only when the source really is larger keeps the reduction where it saves work and asks
 * for nothing where it would not. See `docs/dev/handoffs.md` § "D2 → backend" for the
 * backend-side fix this defends against.
 *
 * The source dimensions come from the inspection result; with no inspection yet there is no
 * size to compare against, so nothing is sent and the backend applies the export settings
 * unchanged (and still reports the byte count as an estimate, which it says in a note).
 */
function approximateMaxEdge(itemId: string): number | null {
  const info = useQueueStore.getState().items.find((i) => i.id === itemId)?.info ?? null;
  if (!info) return null;
  return Math.max(info.width, info.height) > APPROXIMATE_MAX_EDGE ? APPROXIMATE_MAX_EDGE : null;
}

export type PreviewState = {
  /** Requested fidelity. */
  fidelity: PreviewFidelity;
  /** Result currently on screen, or null. */
  result: PreviewResult | null;
  /** The request we are waiting for, if any. */
  pendingRequestId: bigint | null;
  pendingFidelity: PreviewFidelity | null;
  error: DoError | null;
  /** Item the current result belongs to. */
  itemId: string | null;

  setFidelity: (fidelity: PreviewFidelity) => void;
  /** Schedule a preview after the debounce, cancelling any earlier in-flight request. */
  schedule: (itemId: string, settings: ExportSettings, frameIndex: number) => void;
  /** Request immediately (used by the "Preview exact export" action). */
  request: (
    itemId: string,
    settings: ExportSettings,
    frameIndex: number,
    fidelity: PreviewFidelity,
  ) => Promise<void>;
  /** Apply an incoming `preview://result`, dropping stale ones. */
  applyResult: (result: PreviewResult) => void;
  applyError: (itemId: string, requestId: bigint, error: DoError) => void;
  cancel: () => Promise<void>;
  clear: () => void;
};

let nextRequestId = 1n;
let debounceTimer: ReturnType<typeof setTimeout> | null = null;

export const usePreviewStore = create<PreviewState>()((set, get) => ({
  fidelity: "approximate",
  result: null,
  pendingRequestId: null,
  pendingFidelity: null,
  error: null,
  itemId: null,

  setFidelity: (fidelity) => {
    set({ fidelity });
  },

  schedule: (itemId, settings, frameIndex) => {
    if (debounceTimer !== null) clearTimeout(debounceTimer);
    debounceTimer = setTimeout(() => {
      debounceTimer = null;
      void get().request(itemId, settings, frameIndex, get().fidelity);
    }, PREVIEW_DEBOUNCE_MS);
  },

  request: async (itemId, settings, frameIndex, fidelity) => {
    const previous = get().pendingRequestId;
    const ipc = getIpc();
    if (previous !== null) {
      try {
        await ipc.previewCancel(Number(previous));
      } catch {
        /* cancelling a request that already finished is not an error worth showing */
      }
    }
    const requestId = nextRequestId;
    nextRequestId += 1n;
    set({ pendingRequestId: requestId, pendingFidelity: fidelity, error: null, itemId });
    try {
      await ipc.previewRequest({
        request_id: requestId,
        item_id: itemId,
        settings,
        fidelity,
        frame_index: frameIndex,
        crop: null,
        max_edge: fidelity === "approximate" ? approximateMaxEdge(itemId) : null,
      });
    } catch (cause) {
      set({
        pendingRequestId: null,
        pendingFidelity: null,
        error: toDoError(cause, "The preview could not be scheduled."),
      });
    }
  },

  applyResult: (result) => {
    const pending = get().pendingRequestId;
    // Stale-result suppression: anything older than the outstanding request is dropped.
    if (pending !== null && result.request_id < pending) return;
    set({
      result,
      itemId: result.item_id,
      pendingRequestId: null,
      pendingFidelity: null,
      error: null,
    });
  },

  applyError: (itemId, requestId, error) => {
    const pending = get().pendingRequestId;
    if (pending !== null && requestId < pending) return;
    set({ error, pendingRequestId: null, pendingFidelity: null, itemId });
  },

  cancel: async () => {
    if (debounceTimer !== null) {
      clearTimeout(debounceTimer);
      debounceTimer = null;
    }
    const pending = get().pendingRequestId;
    if (pending === null) return;
    set({ pendingRequestId: null, pendingFidelity: null });
    try {
      await getIpc().previewCancel(Number(pending));
    } catch {
      /* ignore */
    }
  },

  clear: () => {
    if (debounceTimer !== null) {
      clearTimeout(debounceTimer);
      debounceTimer = null;
    }
    set({ result: null, error: null, pendingRequestId: null, pendingFidelity: null, itemId: null });
  },
}));

/** The badge state the viewer must show, per brief §8. */
export type ApproximationBadge =
  | { kind: "exact"; label: "Exact export preview"; note: string }
  | { kind: "approximate"; label: "Approximate preview"; note: string }
  | { kind: "pending"; label: "Preview pending"; note: string }
  | { kind: "none"; label: "No preview"; note: string };

export function approximationBadge(state: PreviewState): ApproximationBadge {
  if (state.pendingFidelity !== null) {
    return {
      kind: "pending",
      label: "Preview pending",
      note:
        state.pendingFidelity === "exact"
          ? "Encoding the full output with the export settings, muxing metadata, then decoding it. This takes as long as the encoder takes."
          : "Rendering a reduced-resolution approximation.",
    };
  }
  if (!state.result) {
    return { kind: "none", label: "No preview", note: "Select an item to preview its output." };
  }
  if (state.result.fidelity === "exact") {
    return {
      kind: "exact",
      label: "Exact export preview",
      note: "The complete output was encoded with these settings, metadata muxed, then decoded and displayed. The byte count is the real file size.",
    };
  }
  return {
    kind: "approximate",
    label: "Approximate preview",
    note: "A reduced-resolution or crop-only encode. Artefacts and byte counts differ from the export; the size shown is an explicitly qualified estimate.",
  };
}

export function resetPreviewStore(): void {
  nextRequestId = 1n;
  if (debounceTimer !== null) {
    clearTimeout(debounceTimer);
    debounceTimer = null;
  }
  usePreviewStore.setState({
    fidelity: "approximate",
    result: null,
    pendingRequestId: null,
    pendingFidelity: null,
    error: null,
    itemId: null,
  });
}
