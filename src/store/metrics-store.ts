/**
 * Metrics and Optimize-to-Target state. Both are cancellable background work with
 * explicit progress and errors (brief §8).
 */
import { create } from "zustand";
import type { DoError } from "../bindings/error";
import type { CropRect } from "../bindings/geometry";
import type {
  AnalysisExtent,
  ComparisonBasis,
  CompositeBackground,
  DifferenceMapKind,
  MetricId,
  MetricsBuffers,
  MetricsResult,
  SdrPathStatus,
  TargetConstraints,
  TargetSearchResult,
} from "../bindings/metrics";
import type { PreviewResult } from "../bindings/preview";
import type { ExportSettings } from "../bindings/settings";
import { getIpc } from "./ipc-binding";
import { toDoError } from "./app-store";
import { useQueueStore } from "./queue-store";
import { useSettingsStore } from "./settings-store";

/**
 * What happened to an HDR source on the way to the buffers being scored.
 *
 * `do_metrics::measure` **refuses** `hdr_unmapped` with `unsupported_variant`, because both
 * reference tools are SDR metrics; passing `sdr` for an HDR image to get a number out is
 * exactly the fabrication the refusal exists to prevent. So this restates the preview's own
 * report (`sdr_rendering_of_hdr`) and the tone-mapping policy the settings actually carry —
 * it never guesses.
 */
function sdrPathFor(itemId: string, preview: PreviewResult): SdrPathStatus {
  const settings = useSettingsStore.getState().effective(itemId);
  const hdr = settings?.color.hdr;
  if (preview.sdr_rendering_of_hdr) {
    return {
      kind: "hdr_mapped_to_sdr",
      policy:
        hdr && hdr.mode === "tone_map"
          ? `tone map, ${hdr.operator} operator, ${String(hdr.target_nits)} nits target`
          : "the preview pipeline produced an SDR rendering",
    };
  }
  const info = useQueueStore.getState().items.find((i) => i.id === itemId)?.info ?? null;
  if (info?.hdr_signaled === true) {
    return {
      kind: "hdr_unmapped",
      reason:
        "the source carries HDR signalling and the preview did not report an SDR rendering of it, " +
        "so there is no SDR mapping these buffers could be scored against",
    };
  }
  return { kind: "sdr" };
}

/**
 * Bounding box of a protection region, in source pixels.
 *
 * `do-metrics` does not read protection masks, so `AnalysisExtent::Region` requires the
 * caller to resolve the region id to a rectangle; a missing one is a `ProtocolError` naming
 * the field. A polygon's bounding box is the honest reduction here — the extent is reported
 * with the score, so the readout says which region and the rectangle is what was measured.
 */
function regionRectFor(itemId: string, extent: AnalysisExtent): CropRect | null {
  if (extent.kind !== "region") return null;
  const region = useSettingsStore
    .getState()
    .masksFor(itemId)
    .regions.find((r) => r.id === extent.region_id);
  if (!region || region.points.length === 0) return null;
  const xs = region.points.map(([x]) => x);
  const ys = region.points.map(([, y]) => y);
  const x = Math.floor(Math.min(...xs));
  const y = Math.floor(Math.min(...ys));
  return {
    x,
    y,
    width: Math.max(1, Math.ceil(Math.max(...xs)) - x),
    height: Math.max(1, Math.ceil(Math.max(...ys)) - y),
  };
}

/**
 * The three display buffers of one `PreviewResult`, which is the only place they exist.
 *
 * `MetricsRequest::buffers` was added by workstream F after this store was written, and
 * leaving it unset made **every** measurement fail with `protocol_error`
 * ("MetricsRequest::buffers is None") — the scratch files behind a cache key carry no
 * geometry of their own, so the caller holding the `PreviewResult` has to supply them. See
 * `docs/dev/handoffs.md` § "D2 → backend".
 */
function buffersFor(itemId: string, preview: PreviewResult, extent: AnalysisExtent): MetricsBuffers {
  const rect = regionRectFor(itemId, extent);
  return {
    output_display: preview.output_display,
    reference_display: preview.reference_display,
    original_display: preview.original_display,
    sdr_path: sdrPathFor(itemId, preview),
    ...(rect === null ? {} : { region_rect: rect }),
  };
}

export type MetricsState = {
  metrics: MetricId[];
  maps: DifferenceMapKind[];
  background: CompositeBackground;
  extent: AnalysisExtent;
  result: MetricsResult | null;
  running: boolean;
  error: DoError | null;
  requestId: bigint | null;

  setMetrics: (metrics: MetricId[]) => void;
  setMaps: (maps: DifferenceMapKind[]) => void;
  setBackground: (background: CompositeBackground) => void;
  setExtent: (extent: AnalysisExtent) => void;
  /**
   * Measure the preview that is on screen.
   *
   * The whole `PreviewResult` is taken rather than just its cache key, because the request
   * has to carry that preview's three display buffers — nothing else has them.
   */
  run: (itemId: string, preview: PreviewResult, basis: ComparisonBasis) => Promise<void>;
  cancel: () => Promise<void>;
  applyResult: (result: MetricsResult) => void;
  applyError: (error: DoError) => void;
  clear: () => void;
};

let nextMetricsId = 1n;

export const useMetricsStore = create<MetricsState>()((set, get) => ({
  metrics: ["ssimulacra2", "butteraugli"],
  maps: ["butteraugli", "abs_luma"],
  background: { kind: "black" },
  extent: { kind: "full_image" },
  result: null,
  running: false,
  error: null,
  requestId: null,

  setMetrics: (metrics) => {
    set({ metrics });
  },
  setMaps: (maps) => {
    set({ maps });
  },
  setBackground: (background) => {
    set({ background });
  },
  setExtent: (extent) => {
    set({ extent });
  },

  run: async (itemId, preview, basis) => {
    const requestId = nextMetricsId;
    nextMetricsId += 1n;
    const extent = get().extent;
    set({ running: true, error: null, requestId });
    try {
      await getIpc().metricsRequest({
        request_id: requestId,
        item_id: itemId,
        cache_key: preview.cache_key,
        basis,
        extent,
        metrics: get().metrics,
        background: get().background,
        difference_maps: get().maps,
        buffers: buffersFor(itemId, preview, extent),
      });
    } catch (cause) {
      set({ running: false, error: toDoError(cause, "The measurement could not be started.") });
    }
  },

  cancel: async () => {
    const id = get().requestId;
    set({ running: false });
    if (id === null) return;
    try {
      await getIpc().metricsCancel(Number(id));
    } catch {
      /* ignore */
    }
  },

  applyResult: (result) => {
    const pending = get().requestId;
    if (pending !== null && result.request_id < pending) return;
    set({ result, running: false, error: null });
  },

  applyError: (error) => {
    set({ error, running: false });
  },

  clear: () => {
    set({ result: null, error: null, running: false, requestId: null });
  },
}));

export type TargetState = {
  maxBytes: number | null;
  minQuality: [MetricId, number] | null;
  maxCandidates: number;
  maxSeconds: number;
  basis: ComparisonBasis;
  result: TargetSearchResult | null;
  running: boolean;
  error: DoError | null;
  requestId: bigint | null;

  setMaxBytes: (bytes: number | null) => void;
  setMinQuality: (value: [MetricId, number] | null) => void;
  setMaxCandidates: (count: number) => void;
  setMaxSeconds: (seconds: number) => void;
  setBasis: (basis: ComparisonBasis) => void;
  start: (itemId: string, settings: ExportSettings) => Promise<void>;
  cancel: () => Promise<void>;
  applyResult: (result: TargetSearchResult) => void;
  applyError: (error: DoError) => void;
  clear: () => void;
};

let nextTargetId = 1n;

export function targetConstraints(state: TargetState): TargetConstraints {
  return {
    max_bytes: state.maxBytes === null ? null : BigInt(Math.max(0, Math.round(state.maxBytes))),
    min_quality: state.minQuality,
    max_candidates: state.maxCandidates,
    max_seconds: state.maxSeconds,
    basis: state.basis,
  };
}

export const useTargetStore = create<TargetState>()((set, get) => ({
  maxBytes: 250_000,
  minQuality: null,
  maxCandidates: 8,
  maxSeconds: 120,
  basis: "compression_only",
  result: null,
  running: false,
  error: null,
  requestId: null,

  setMaxBytes: (maxBytes) => {
    set({ maxBytes });
  },
  setMinQuality: (minQuality) => {
    set({ minQuality });
  },
  setMaxCandidates: (maxCandidates) => {
    set({ maxCandidates: Math.max(1, Math.min(64, Math.round(maxCandidates))) });
  },
  setMaxSeconds: (maxSeconds) => {
    set({ maxSeconds: Math.max(5, Math.min(3600, Math.round(maxSeconds))) });
  },
  setBasis: (basis) => {
    set({ basis });
  },

  start: async (itemId, settings) => {
    const requestId = nextTargetId;
    nextTargetId += 1n;
    set({ running: true, error: null, requestId, result: null });
    try {
      await getIpc().targetSearchStart({
        request_id: requestId,
        item_id: itemId,
        base_settings: settings,
        constraints: targetConstraints(get()),
      });
    } catch (cause) {
      set({ running: false, error: toDoError(cause, "The target search could not be started.") });
    }
  },

  cancel: async () => {
    const id = get().requestId;
    set({ running: false });
    if (id === null) return;
    try {
      await getIpc().targetSearchCancel(Number(id));
    } catch {
      /* ignore */
    }
  },

  applyResult: (result) => {
    const pending = get().requestId;
    if (pending !== null && result.request_id < pending) return;
    set({ result, running: false });
  },

  applyError: (error) => {
    set({ error, running: false });
  },

  clear: () => {
    set({ result: null, error: null, running: false, requestId: null });
  },
}));

export function resetMetricsStores(): void {
  nextMetricsId = 1n;
  nextTargetId = 1n;
  useMetricsStore.setState({ result: null, running: false, error: null, requestId: null });
  useTargetStore.setState({ result: null, running: false, error: null, requestId: null });
}
