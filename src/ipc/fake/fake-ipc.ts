/**
 * FakeIpc — the labelled test double for `IpcClient`.
 *
 * Used by vitest and by `pnpm dev` in a plain browser (where `isTauriRuntime()` is false).
 * It fabricates plausible responses so layout, keyboard access, validation messages and
 * error/empty/loading states can be developed and tested. It compresses nothing: every
 * byte count, score and duration it returns is invented, and the UI shows a permanent
 * "Demo data — no encoder is running" banner while it is in use.
 *
 * Nothing about native IPC correctness may be concluded from tests that run against this.
 */
import type { UnlistenFn } from "@tauri-apps/api/event";
import type { CapabilityRegistry } from "../../bindings/capability";
import type { DoError } from "../../bindings/error";
import type { ImageInfo } from "../../bindings/inspect";
import type { ItemResult, JobStatus, ProgressEvent, Stage } from "../../bindings/job";
import type {
  DifferenceMap,
  DifferenceMapKind,
  Histogram,
  HistogramSet,
  HistogramStage,
  MetricScore,
  MetricsRequest,
  MetricsResult,
  TargetCandidate,
  TargetSearchRequest,
  TargetSearchResult,
} from "../../bindings/metrics";
import type { OutputSettings, PreflightIssue, PreflightReport } from "../../bindings/output";
import type { Preset, PresetValidation } from "../../bindings/preset";
import type { PreviewRequest, PreviewResult } from "../../bindings/preview";
import type { Project, ProjectReloadReport } from "../../bindings/project";
import type { ExportSettings, ProtectionMasks } from "../../bindings/settings";
import {
  EVENTS,
  type AppSettings,
  type QueueItem,
  type ReportFormat,
  type ScanEvent,
  type ValidationResult,
} from "../commands";
import type { DragDropPayload, IpcClient, IpcEventMap, IpcEventName } from "../client";
import { defaultEncodeParams, isEncodeFormat, type EncodeFormat } from "../../settings/defaults";
import { getAtPath, PRIMARY_QUALITY_KEY, setAtPath } from "../../settings/schema";
import { demoPresets, demoQueue, demoRegistry } from "./demo-data";
import { deriveValidation, resolveResize } from "./validation";
import {
  FakeArtifactStore,
  differenceMap,
  renderSynthetic,
  toThumbnailDataUrl,
  type SyntheticKind,
} from "./synthetic";

const PREVIEW_LONG_EDGE = 900;
const SETTINGS_STORAGE_KEY = "detail-oriented.demo.app-settings";

type Timer = ReturnType<typeof setTimeout>;

/**
 * What the double remembers about the most recent preview of one item, so that
 * `histograms(itemId, cacheKey)` can answer from *that* preview's buffers and refuse a
 * stale key — the same contract the real `histograms` command has.
 */
type PreviewMemo = {
  cacheKey: string;
  /** The three synthetic RGBA blocks `buildPreview` handed to the artifact store. */
  source: Uint8ClampedArray;
  processed: Uint8ClampedArray;
  /** Present only for an exact preview: an approximate one has no complete artifact. */
  decodedOutput: Uint8ClampedArray | null;
};

export const DEFAULT_APP_SETTINGS: AppSettings = {
  theme: "system",
  panel_sizes: [22, 52, 26],
  advanced_mode: false,
  reduced_motion: "system",
  last_output: {
    location: { kind: "same_folder" },
    naming: { template: "{name}-optimized.{ext}" },
    collision: "rename",
    preserve_mtime: false,
  },
};

/** Options so tests can make the double deterministic. */
export type FakeIpcOptions = {
  /** Start with an empty queue (to exercise the empty state). Default: demo items. */
  emptyQueue?: boolean;
  /** Milliseconds before async results are delivered. 0 makes everything immediate. */
  latencyMs?: number;
  /** Persist app settings to localStorage so `pnpm dev` remembers panel sizes. */
  persistSettings?: boolean;
  /** Force an error from `capabilities()` to exercise the error state. */
  failCapabilities?: boolean;
};

export class FakeIpc implements IpcClient {
  readonly isReal = false;
  readonly artifacts = new FakeArtifactStore();

  private readonly listeners = new Map<string, Set<(payload: unknown) => void>>();
  private readonly dragHandlers = new Set<(payload: DragDropPayload) => void>();
  private readonly timers = new Set<Timer>();
  private readonly registry: CapabilityRegistry = demoRegistry();
  private readonly kinds = new Map<string, SyntheticKind>();
  private readonly thumbnails = new Map<string, { url: string; width: number; height: number }>();
  private readonly canceledPreviews = new Set<string>();
  private readonly previewMemos = new Map<string, PreviewMemo>();
  private readonly canceledScans = new Set<string>();
  private readonly jobs = new Map<string, JobStatus>();
  private queue: QueueItem[] = [];
  private presets: Preset[] = demoPresets();
  private settings: AppSettings = { ...DEFAULT_APP_SETTINGS };
  private outputRoot: { handle: string; display_path: string } | null = null;
  private counter = 0;
  private readonly latency: number;
  private readonly persist: boolean;
  private readonly failCapabilities: boolean;

  constructor(options: FakeIpcOptions = {}) {
    this.latency = options.latencyMs ?? 120;
    this.persist = options.persistSettings ?? false;
    this.failCapabilities = options.failCapabilities ?? false;
    if (!options.emptyQueue) {
      const items = demoQueue();
      this.queue = items.map(({ syntheticKind: _kind, ...item }) => item);
      for (const item of items) this.kinds.set(item.id, item.syntheticKind);
    }
    if (this.persist) this.settings = this.loadSettings();
  }

  /** Stop every pending timer. Call from test teardown and on unmount. */
  dispose(): void {
    for (const t of this.timers) clearTimeout(t);
    this.timers.clear();
    this.listeners.clear();
    this.dragHandlers.clear();
  }

  /* ------------------------------------------------------------- events --- */

  listen<E extends IpcEventName>(event: E, handler: (payload: IpcEventMap[E]) => void): Promise<UnlistenFn> {
    const set = this.listeners.get(event) ?? new Set();
    const wrapped = (payload: unknown): void => {
      handler(payload as IpcEventMap[E]);
    };
    set.add(wrapped);
    this.listeners.set(event, set);
    return Promise.resolve(() => {
      set.delete(wrapped);
    });
  }

  onDragDrop(handler: (payload: DragDropPayload) => void): Promise<UnlistenFn> {
    this.dragHandlers.add(handler);
    return Promise.resolve(() => {
      this.dragHandlers.delete(handler);
    });
  }

  /** Test/dev helper: simulate a native drop of the given paths. */
  emitDragDrop(payload: DragDropPayload): void {
    for (const handler of [...this.dragHandlers]) handler(payload);
  }

  private emit<E extends IpcEventName>(event: E, payload: IpcEventMap[E]): void {
    const set = this.listeners.get(event);
    if (!set) return;
    for (const handler of [...set]) handler(payload);
  }

  private later(fn: () => void, ms = this.latency): void {
    if (ms <= 0) {
      fn();
      return;
    }
    const t = setTimeout(() => {
      this.timers.delete(t);
      fn();
    }, ms);
    this.timers.add(t);
  }

  private nextId(prefix: string): string {
    this.counter += 1;
    return `${prefix}-${String(this.counter).padStart(4, "0")}`;
  }

  /* ------------------------------------------------------------ commands --- */

  appVersion(): Promise<string> {
    return Promise.resolve(`${this.registry.app_version} (demo data)`);
  }

  capabilities(): Promise<CapabilityRegistry> {
    if (this.failCapabilities) {
      const error: DoError = {
        code: "internal",
        message: "The capability probe could not be read.",
        detail: "FakeIpc was constructed with failCapabilities: true.",
        suggestion: "Restart the application. If it persists, report the diagnostic detail.",
      };
      return Promise.reject(error);
    }
    return Promise.resolve(this.registry);
  }

  appSettingsGet(): Promise<AppSettings> {
    return Promise.resolve({ ...this.settings });
  }

  appSettingsSet(settings: AppSettings): Promise<void> {
    this.settings = { ...settings };
    if (this.persist) {
      try {
        localStorage.setItem(SETTINGS_STORAGE_KEY, JSON.stringify(settings));
      } catch {
        /* storage may be unavailable; demo mode does not depend on it */
      }
    }
    return Promise.resolve();
  }

  private loadSettings(): AppSettings {
    try {
      const raw = localStorage.getItem(SETTINGS_STORAGE_KEY);
      if (!raw) return { ...DEFAULT_APP_SETTINGS };
      const parsed = JSON.parse(raw) as Partial<AppSettings>;
      return { ...DEFAULT_APP_SETTINGS, ...parsed };
    } catch {
      return { ...DEFAULT_APP_SETTINGS };
    }
  }

  pickSources(): Promise<QueueItem[]> {
    const added = this.synthesiseItems(2, "picked");
    return Promise.resolve(added);
  }

  /**
   * No native picker exists in the browser; the double answers with two demo scan-root
   * handles. The real `pick_source_folders` returns handles too — never paths — so these
   * are opaque strings rather than plausible-looking directories.
   */
  pickSourceFolders(): Promise<string[]> {
    return Promise.resolve([this.nextId("root"), this.nextId("root")]);
  }

  pickOutputFolder(): Promise<{ handle: string; display_path: string } | null> {
    this.outputRoot = { handle: this.nextId("root"), display_path: "D:\\Exports\\detail-oriented" };
    return Promise.resolve(this.outputRoot);
  }

  addDroppedPaths(paths: string[]): Promise<{ scan_id: string }> {
    const scanId = this.nextId("scan");
    this.runScan(scanId, Math.max(1, paths.length * 3));
    return Promise.resolve({ scan_id: scanId });
  }

  scanStart(roots: string[], recursive: boolean, _followSymlinks: boolean): Promise<{ scan_id: string }> {
    const scanId = this.nextId("scan");
    this.runScan(scanId, roots.length * (recursive ? 9 : 3));
    return Promise.resolve({ scan_id: scanId });
  }

  scanCancel(scanId: string): Promise<void> {
    this.canceledScans.add(scanId);
    return Promise.resolve();
  }

  private runScan(scanId: string, count: number): void {
    let scanned = 0;
    let duplicates = 0;
    const batch = (remaining: number): void => {
      if (this.canceledScans.has(scanId)) {
        this.emit(EVENTS.scan, { kind: "finished", scan_id: scanId, canceled: true } satisfies ScanEvent);
        this.canceledScans.delete(scanId);
        return;
      }
      if (remaining <= 0) {
        this.emit(EVENTS.scan, { kind: "finished", scan_id: scanId, canceled: false } satisfies ScanEvent);
        return;
      }
      const take = Math.min(3, remaining);
      const items = this.synthesiseItems(take, "scanned");
      scanned += take;
      duplicates += take > 2 ? 1 : 0;
      this.emit(EVENTS.scan, { kind: "found", scan_id: scanId, items });
      this.emit(EVENTS.scan, {
        kind: "progress",
        scan_id: scanId,
        scanned: BigInt(scanned),
        skipped_duplicates: BigInt(duplicates),
        errors: 0n,
      });
      this.later(
        () => {
          batch(remaining - take);
        },
        Math.max(20, this.latency),
      );
    };
    this.later(
      () => {
        batch(count);
      },
      Math.max(10, this.latency / 2),
    );
  }

  /** Build demo queue entries by cycling the synthetic kinds. */
  private synthesiseItems(count: number, origin: string): QueueItem[] {
    const kinds: SyntheticKind[] = ["photo", "graphic", "transparency", "gradient16"];
    const created: QueueItem[] = [];
    for (let i = 0; i < count; i += 1) {
      this.counter += 1;
      const kind = kinds[this.counter % kinds.length] ?? "photo";
      const id = `demo-${origin}-${String(this.counter).padStart(4, "0")}`;
      const width = kind === "graphic" ? 2560 : 4000;
      const height = kind === "graphic" ? 1440 : 2667;
      const bytes = 400_000 + ((this.counter * 987_413) % 6_000_000);
      const item: QueueItem = {
        id,
        display_name: `${kind}-${String(this.counter).padStart(4, "0")}.${kind === "graphic" ? "png" : "jpg"}`,
        display_path: `D:\\Demo\\${origin}\\${kind}-${String(this.counter).padStart(4, "0")}.${kind === "graphic" ? "png" : "jpg"}`,
        size: BigInt(bytes),
        mtime_ms: BigInt(Date.now() - this.counter * 86_400_000),
        info: {
          format: kind === "graphic" ? "png" : "jpeg",
          variant: kind === "graphic" ? "PNG 8-bit RGB, non-interlaced" : "baseline JPEG, 4:2:0, 3 scans",
          inspected_by: "libvips",
          width,
          height,
          orientation: 1,
          density: { x: 72, y: 72, unit: "per_inch" },
          pixel_model: kind === "transparency" ? "rgba" : kind === "graphic" ? "rgb" : "ycbcr",
          channels: kind === "transparency" ? 4 : 3,
          precision: "int8",
          alpha: kind === "transparency" ? "straight" : "none",
          icc: null,
          cicp: null,
          chroma: kind === "graphic" ? null : "yuv420",
          progressive: kind !== "graphic",
          frames: [{ index: 0, width, height, x: 0, y: 0 }],
          is_animation: false,
          loop_count: null,
          layers: null,
          hdr_signaled: false,
          file_size: BigInt(bytes),
          file_digest: `demo${String(this.counter).padStart(60, "0")}`,
          metadata: [{ kind: "exif", bytes: 3120 }],
          jxl_reconstruction_eligible: kind !== "graphic",
          warnings: [],
        },
        root: `D:\\Demo\\${origin}`,
      };
      this.kinds.set(id, kind);
      this.queue.push(item);
      created.push(item);
    }
    return created;
  }

  queueList(): Promise<QueueItem[]> {
    return Promise.resolve([...this.queue]);
  }

  queueRemove(ids: string[]): Promise<void> {
    const drop = new Set(ids);
    this.queue = this.queue.filter((item) => !drop.has(item.id));
    return Promise.resolve();
  }

  queueClear(): Promise<void> {
    this.queue = [];
    return Promise.resolve();
  }

  inspectItem(id: string): Promise<ImageInfo> {
    const item = this.queue.find((q) => q.id === id);
    if (!item?.info) {
      const error: DoError = {
        code: "unrecognized_input",
        message: `Item ${id} is not in the queue.`,
        detail: null,
        suggestion: "Reload the queue.",
      };
      return Promise.reject(error);
    }
    return Promise.resolve(item.info);
  }

  thumbnail(id: string, longEdge: number): Promise<{ url: string; width: number; height: number }> {
    const cacheKey = `${id}@${String(longEdge)}`;
    const cached = this.thumbnails.get(cacheKey);
    if (cached) return Promise.resolve(cached);
    const kind = this.kinds.get(id) ?? "photo";
    const item = this.queue.find((q) => q.id === id);
    const aspect = item?.info ? item.info.width / item.info.height : 1.5;
    const width = aspect >= 1 ? longEdge : Math.max(1, Math.round(longEdge * aspect));
    const height = aspect >= 1 ? Math.max(1, Math.round(longEdge / aspect)) : longEdge;
    const pixels = renderSynthetic(kind, width, height);
    const result = { url: toThumbnailDataUrl(pixels, width, height), width, height };
    this.thumbnails.set(cacheKey, result);
    return new Promise((resolve) => {
      this.later(
        () => {
          resolve(result);
        },
        Math.max(5, this.latency / 3),
      );
    });
  }

  validateSettings(id: string, settings: ExportSettings): Promise<ValidationResult> {
    const info = this.queue.find((q) => q.id === id)?.info ?? undefined;
    return Promise.resolve(deriveValidation(settings, info));
  }

  migrateSettings(
    settings: ExportSettings,
    format: string,
  ): Promise<{ settings: ExportSettings; notes: string[] }> {
    if (!isEncodeFormat(format)) {
      const error: DoError = {
        code: "unsupported_by_format",
        message: `${format} cannot be an export destination in this build.`,
        detail: null,
        suggestion: "See About › Codec Capabilities for the formats this installation can write.",
      };
      return Promise.reject(error);
    }
    return Promise.resolve(migrateEncodeParams(settings, format));
  }

  previewRequest(req: PreviewRequest): Promise<void> {
    const key = req.request_id.toString();
    this.canceledPreviews.delete(key);
    const item = this.queue.find((q) => q.id === req.item_id);
    const kind = this.kinds.get(req.item_id) ?? "photo";
    const info = item?.info ?? undefined;
    // Exact previews are slower in the double, as they are in reality.
    const delay = req.fidelity === "exact" ? this.latency * 6 : this.latency;
    this.later(() => {
      if (this.canceledPreviews.has(key)) return;
      this.emit(EVENTS.preview, this.buildPreview(req, kind, info));
    }, delay);
    return Promise.resolve();
  }

  previewCancel(requestId: number): Promise<void> {
    this.canceledPreviews.add(String(requestId));
    return Promise.resolve();
  }

  private buildPreview(req: PreviewRequest, kind: SyntheticKind, info: ImageInfo | undefined): PreviewResult {
    const target = resolveResize(req.settings, info);
    const sourceW = target?.width ?? info?.width ?? 1600;
    const sourceH = target?.height ?? info?.height ?? 1067;
    const scale = Math.min(1, PREVIEW_LONG_EDGE / Math.max(sourceW, sourceH));
    const w = Math.max(1, Math.round(sourceW * scale));
    const h = Math.max(1, Math.round(sourceH * scale));

    const original = renderSynthetic(kind, w, h);
    const reference = renderSynthetic(kind, w, h, degradationFor(req.settings, false));
    const output = renderSynthetic(kind, w, h, degradationFor(req.settings, true));

    const originalDesc = this.artifacts.put(original, w, h, "srgb8-display");
    const referenceDesc = this.artifacts.put(reference, w, h, "srgb8-display");
    const outputDesc = this.artifacts.put(output, w, h, "srgb8-display");
    const samplesDesc = this.artifacts.put(output, w, h, "source");

    const validation = deriveValidation(req.settings, info);
    const notes: string[] = [];
    const bytes = fabricateBytes(req.settings, sourceW, sourceH);
    const byteCount: PreviewResult["byte_count"] =
      req.fidelity === "exact"
        ? { kind: "exact", bytes: BigInt(bytes) }
        : ((): PreviewResult["byte_count"] => {
            notes.push(
              req.crop
                ? `reduced encode of the ${String(req.crop.width)} × ${String(req.crop.height)} viewport crop at 1:1`
                : `reduced encode at ${String(w)} × ${String(h)}, scaled up to the full frame`,
            );
            return { kind: "estimate", bytes: BigInt(Math.round(bytes * 1.08)), basis_note_index: 0 };
          })();
    notes.push("Demo data: no encoder ran. Byte counts and timings here are fabricated by FakeIpc.");

    const cacheKey = `demo:${req.item_id}:${req.fidelity}:${JSON.stringify(req.settings.encode).length.toString(36)}`;
    this.previewMemos.set(req.item_id, {
      cacheKey,
      source: original,
      processed: reference,
      decodedOutput: req.fidelity === "exact" ? output : null,
    });

    return {
      request_id: req.request_id,
      item_id: req.item_id,
      fidelity: req.fidelity,
      cache_key: cacheKey,
      encoded_artifact: req.fidelity === "exact" ? this.nextId("artifact") : null,
      byte_count: byteCount,
      notes,
      output_display: outputDesc,
      reference_display: referenceDesc,
      original_display: originalDesc,
      output_samples: samplesDesc,
      changes: validation.changes,
      elapsed_ms: BigInt(req.fidelity === "exact" ? 2140 : 185),
      sdr_rendering_of_hdr: info?.hdr_signaled ?? false,
    };
  }

  /**
   * Stand-in for the `histograms` command.
   *
   * The real command returns **source-referred** distributions that `do_pipeline` computed
   * in the worker from the samples as stored. The double has no samples as stored: the only
   * pixels it has are the synthetic RGBA blocks it drew for the last preview, so that is
   * what it counts, and every `interpretation` string says so. The counts themselves are
   * arithmetic over real bytes — they are not invented numbers — but they describe a
   * drawing, not an image anybody supplied.
   *
   * The two refusals of the real command are reproduced, because the dialog has to
   * distinguish "not ready" from "wrong": no preview at all is `preflight_rejected`, and a
   * `cacheKey` that is not the one the last preview reported is `incompatible_parameters`.
   */
  histograms(itemId: string, cacheKey: string): Promise<HistogramSet> {
    const memo = this.previewMemos.get(itemId);
    if (!memo) {
      const error: DoError = {
        code: "preflight_rejected",
        message: "There is no preview of this image to take histograms from",
        detail: `FakeIpc: no preview recorded for item ${itemId}`,
        suggestion: "Open the preview first.",
      };
      return Promise.reject(error);
    }
    if (memo.cacheKey !== cacheKey) {
      const error: DoError = {
        code: "incompatible_parameters",
        message: "The settings changed since that preview was made",
        detail: `FakeIpc: asked for cache key ${cacheKey}, the current preview is ${memo.cacheKey}`,
        suggestion: "Let the preview finish updating and ask again.",
      };
      return Promise.reject(error);
    }
    const set: HistogramSet = {
      source: fakeHistogram("source", memo.source),
      processed: fakeHistogram("processed", memo.processed),
      decoded_output:
        memo.decodedOutput === null ? null : fakeHistogram("decoded_output", memo.decodedOutput),
    };
    return new Promise((resolve) => {
      this.later(() => {
        resolve(set);
      }, this.latency);
    });
  }

  metricsRequest(req: MetricsRequest): Promise<void> {
    this.later(() => {
      this.emit(EVENTS.metrics, this.buildMetrics(req));
    }, this.latency * 4);
    return Promise.resolve();
  }

  metricsCancel(_requestId: number): Promise<void> {
    return Promise.resolve();
  }

  private buildMetrics(req: MetricsRequest): MetricsResult {
    const kind = this.kinds.get(req.item_id) ?? "photo";
    const w = 480;
    const h = 320;
    const a = renderSynthetic(kind, w, h);
    const b = renderSynthetic(kind, w, h, 0.5);
    const maps: DifferenceMap[] = req.difference_maps.map((mapKind: DifferenceMapKind) => {
      const diff = differenceMap(a, b, w, h);
      return {
        kind: mapKind,
        display: this.artifacts.put(diff.pixels, w, h, "srgb8-display"),
        legend_min: 0,
        legend_max: mapKind === "butteraugli" ? 3.5 : diff.max,
        units: mapKind === "butteraugli" ? "Butteraugli distance" : "absolute 8-bit sample difference",
        amplification: 1,
        colouring:
          mapKind === "butteraugli" ? "heat (blue→red), raw distance" : "grayscale, raw absolute difference",
      };
    });
    const scores: MetricScore[] = req.metrics.map((metric): MetricScore => {
      const base = metric === "ssimulacra2" ? 84.6 : metric === "butteraugli" ? 1.42 : 41.8;
      return {
        metric,
        value:
          req.basis === "total_processing_change" ? base * (metric === "butteraugli" ? 1.4 : 0.93) : base,
        secondary: metric === "butteraugli" ? 2.61 : null,
        engine:
          metric === "ssimulacra2"
            ? "ssimulacra2_tool"
            : metric === "butteraugli"
              ? "butteraugli_tool"
              : "builtin",
        engine_version: "libjxl 0.12.0 build",
        direction:
          metric === "ssimulacra2"
            ? "higher is better (0–100)"
            : metric === "butteraugli"
              ? "lower is better (0 = identical)"
              : "higher is better (dB)",
        extent: req.extent,
        convention:
          metric === "psnr"
            ? "computed on display-referred sRGB 8-bit, alpha composited as requested"
            : "composited on the selected background, sRGB 8-bit PNG input, intensity target 80 nits",
      };
    });
    return {
      request_id: req.request_id,
      item_id: req.item_id,
      basis: req.basis,
      scores,
      maps,
      notes: [
        "Demo data: these scores are fabricated by FakeIpc and no metric binary was executed.",
        req.background.kind === "custom"
          ? `Alpha composited on the custom background rgb(${req.background.rgb.join(", ")}).`
          : `Alpha composited on ${req.background.kind}.`,
      ],
      elapsed_ms: 1830n,
      scope: `full image (${w}x${h}) — demo data`,
    };
  }

  targetSearchStart(req: TargetSearchRequest): Promise<void> {
    this.later(() => {
      this.emit(EVENTS.targetSearch, this.buildTargetSearch(req));
    }, this.latency * 6);
    return Promise.resolve();
  }

  targetSearchCancel(_requestId: number): Promise<void> {
    return Promise.resolve();
  }

  private buildTargetSearch(req: TargetSearchRequest): TargetSearchResult {
    const info = this.queue.find((q) => q.id === req.item_id)?.info ?? undefined;
    const w = info?.width ?? 4000;
    const h = info?.height ?? 2667;
    const qualities = [40, 55, 65, 72, 80, 88];
    const candidates: TargetCandidate[] = qualities.map((quality, index): TargetCandidate => {
      const settings = withPrimaryQuality(req.base_settings, quality);
      const bytes = BigInt(fabricateBytes(settings, w, h));
      const score = 62 + quality * 0.34;
      const feasible =
        (req.constraints.max_bytes === null ||
          req.constraints.max_bytes === undefined ||
          bytes <= req.constraints.max_bytes) &&
        (req.constraints.min_quality === null ||
          req.constraints.min_quality === undefined ||
          score >= req.constraints.min_quality[1]);
      return {
        settings,
        bytes,
        scores: [
          {
            metric: req.constraints.min_quality?.[0] ?? "ssimulacra2",
            value: score,
            secondary: null,
            engine: "ssimulacra2_tool",
            engine_version: "libjxl 0.12.0 build",
            direction: "higher is better (0–100)",
            extent: { kind: "full_image" },
            convention: "composited on black, sRGB 8-bit PNG input, intensity target 80 nits",
          },
        ],
        elapsed_ms: BigInt(680 + index * 140),
        feasible,
        cache_key: `demo-target:${req.item_id}:${String(quality)}`,
      };
    });
    const feasible = candidates.filter((c) => c.feasible);
    const best = feasible.length > 0 ? feasible[feasible.length - 1] : undefined;
    return {
      request_id: req.request_id,
      ...(best ? { best } : { best: null }),
      candidates,
      infeasible: feasible.length === 0,
      notes: [
        "Demo data: FakeIpc fabricated these candidates; no encoder or metric ran.",
        "The search brackets the primary quality parameter and does not assume the size/quality relationship is monotonic — every retained candidate is listed with its own measurement.",
        feasible.length === 0
          ? "No candidate met the constraints within the work budget. Raise the byte budget, lower the quality threshold, or allow more candidates."
          : `${String(feasible.length)} of ${String(candidates.length)} candidates met the constraints.`,
      ],
    };
  }

  preflight(
    ids: string[],
    settings: ExportSettings,
    overrides: Record<string, ExportSettings>,
    output: OutputSettings,
  ): Promise<PreflightReport> {
    const issues: PreflightIssue[] = [];
    const overwrites: string[] = [];
    const planned: Array<[string, string]> = [];
    const seen = new Map<string, string>();
    ids.forEach((id, index) => {
      const item = this.queue.find((q) => q.id === id);
      if (!item) return;
      const effective = overrides[id] ?? settings;
      const ext = extensionFor(effective);
      const base = item.display_name.replace(/\.[^.]+$/, "");
      const name = output.naming.template
        .replace("{name}", base)
        .replace("{ext}", ext)
        .replace("{format}", effective.encode.format)
        .replace("{index}", String(index + 1));
      const dir =
        output.location.kind === "same_folder"
          ? item.root
          : (this.outputRoot?.display_path ?? "D:\\Exports\\detail-oriented");
      const path = `${dir}\\${name}`;
      planned.push([id, path]);

      const lower = path.toLowerCase();
      const prior = seen.get(lower);
      if (prior) {
        issues.push({
          item_id: id,
          severity: "error",
          code: "case_insensitive_collision",
          message: `This output path differs only by letter case from the output planned for ${prior}. Windows treats them as the same file.`,
          output_path: path,
        });
      }
      seen.set(lower, item.display_name);

      if (index % 4 === 1) {
        overwrites.push(path);
        issues.push({
          item_id: id,
          severity: output.collision === "overwrite" ? "warning" : "info",
          code: "existing_file",
          message:
            output.collision === "overwrite"
              ? "A file already exists at this path and will be replaced."
              : `A file already exists at this path; the ${output.collision} policy will be applied.`,
          output_path: path,
        });
      }
      if (index % 5 === 3) {
        issues.push({
          item_id: id,
          severity: "warning",
          code: "long_path",
          message:
            "The planned path is longer than 240 characters. Some tools cannot open it even though the write will succeed.",
          output_path: path,
        });
      }
      const validation = deriveValidation(effective, item.info ?? undefined);
      for (const error of validation.errors) {
        issues.push({
          item_id: id,
          severity: "error",
          code: error.code,
          message: error.message,
          output_path: path,
        });
      }
      if (
        output.location.kind === "same_folder" &&
        extensionFor(effective) === item.display_name.split(".").pop()
      ) {
        issues.push({
          item_id: id,
          severity: "warning",
          code: "same_extension_same_folder",
          message:
            "The output has the same extension in the same folder as the source. Check the naming template so the source is not the destination.",
          output_path: path,
        });
      }
    });
    return Promise.resolve({ issues, overwrites, planned_outputs: planned });
  }

  batchStart(
    ids: string[],
    settings: ExportSettings,
    overrides: Record<string, ExportSettings>,
    _masks: Record<string, ProtectionMasks>,
    output: OutputSettings,
    _confirmOverwrites: boolean,
  ): Promise<{ job_id: string }> {
    const jobId = this.nextId("job");
    const status: JobStatus = {
      job_id: jobId,
      total: ids.length,
      complete: 0,
      failed: 0,
      skipped: 0,
      canceled: 0,
      active: [],
      last_seq: 0n,
      paused: false,
      finished: false,
      results: [],
    };
    this.jobs.set(jobId, status);
    this.runJob(jobId, ids, settings, overrides, output);
    return Promise.resolve({ job_id: jobId });
  }

  private runJob(
    jobId: string,
    ids: string[],
    settings: ExportSettings,
    overrides: Record<string, ExportSettings>,
    output: OutputSettings,
  ): void {
    const stages: Stage[] = [
      "queued",
      "inspecting",
      "decoding",
      "processing",
      "encoding",
      "verifying",
      "writing",
    ];
    let seq = 0n;
    const step = Math.max(15, this.latency / 2);

    const emitProgress = (
      itemId: string | null,
      stage: Stage,
      fraction: number | null,
      message?: string,
      error?: DoError,
    ): void => {
      const status = this.jobs.get(jobId);
      if (!status) return;
      seq += 1n;
      status.last_seq = seq;
      const event: ProgressEvent = {
        job_id: jobId,
        item_id: itemId,
        seq,
        stage,
        progress: fraction === null ? { kind: "indeterminate" } : { kind: "fraction", value: fraction },
        message: message ?? null,
        error: error ?? null,
        timestamp_ms: BigInt(Date.now()),
      };
      this.emit(EVENTS.batchProgress, event);
    };

    const processItem = (index: number): void => {
      const status = this.jobs.get(jobId);
      if (!status || status.finished) return;
      if (status.canceled > 0) return;
      if (status.paused) {
        this.later(() => {
          processItem(index);
        }, 150);
        return;
      }
      const id = ids[index];
      if (id === undefined) {
        status.finished = true;
        status.active = [];
        emitProgress(null, "complete", 1, "Job finished");
        return;
      }
      const item = this.queue.find((q) => q.id === id);
      const effective = overrides[id] ?? settings;
      status.active = [id];
      let stageIndex = 0;

      const nextStage = (): void => {
        const current = this.jobs.get(jobId);
        if (!current || current.canceled > 0) return;
        if (current.paused) {
          this.later(nextStage, 150);
          return;
        }
        const stage = stages[stageIndex];
        if (stage === undefined) {
          // Every fourth item fails, every seventh is skipped, so the UI's error and
          // skip paths are visible in demo mode.
          const fails = index % 7 === 4;
          const skipped = effective.only_keep_smaller && index % 5 === 2;
          const sourceBytes = item?.size ?? 1_000_000n;
          const outBytes = BigInt(
            fabricateBytes(effective, item?.info?.width ?? 4000, item?.info?.height ?? 2667),
          );
          const result: ItemResult = {
            item_id: id,
            stage: fails ? "failed" : skipped ? "skipped" : "complete",
            source_path: item?.display_path ?? id,
            output_path:
              fails || skipped
                ? null
                : `${output.location.kind === "same_folder" ? (item?.root ?? "D:\\Demo") : (this.outputRoot?.display_path ?? "D:\\Exports")}\\${(item?.display_name ?? id).replace(/\.[^.]+$/, "")}-optimized.${extensionFor(effective)}`,
            source_bytes: sourceBytes,
            output_bytes: fails ? null : outBytes,
            savings: fails ? null : 1 - Number(outBytes) / Number(sourceBytes),
            output_format: effective.encode.format,
            engines: [
              ["libvips", "8.18.6"],
              [effective.encode.format === "jpeg" ? "mozjpeg" : "libwebp", "4.1.5"],
            ],
            contract: deriveValidation(effective, item?.info ?? undefined).changes.effective_contract,
            verification: fails
              ? { kind: "not_verified", reason: "The encode failed before an output existed to verify." }
              : effective.locks.samples
                ? {
                    kind: "sample_exact",
                    decoder: "libvips",
                    samples_compared: 32_000_000n,
                    mismatches: 0n,
                    max_abs_diff: 0,
                  }
                : { kind: "reopened", decoder: "libvips" },
            changes: deriveValidation(effective, item?.info ?? undefined).changes,
            error: fails
              ? {
                  code: "helper_failed",
                  message: "The encoder helper exited before writing an output.",
                  detail:
                    "FakeIpc fabricates this failure on every seventh item so the retry path is visible in demo mode.",
                  suggestion: "Retry the failed items. Successful items are not re-encoded.",
                }
              : null,
            elapsed_ms: BigInt(420 + index * 37),
            skipped_not_smaller: skipped,
          };
          status.results = [...status.results, result];
          if (fails) status.failed += 1;
          else if (skipped) status.skipped += 1;
          else status.complete += 1;
          emitProgress(id, result.stage, 1);
          this.emit(EVENTS.batchItemResult, result);
          this.later(() => {
            processItem(index + 1);
          }, step);
          return;
        }
        // Encoding has no meaningful percentage for several codecs: report indeterminate.
        const indeterminate = stage === "encoding" && effective.encode.format === "jxl";
        emitProgress(
          id,
          stage,
          indeterminate ? null : (stageIndex + 1) / stages.length,
          indeterminate ? "encoding (no progress reported by this codec)" : undefined,
        );
        stageIndex += 1;
        this.later(nextStage, step);
      };
      nextStage();
    };

    this.later(() => {
      processItem(0);
    }, step);
  }

  batchStatus(jobId: string): Promise<JobStatus> {
    const status = this.jobs.get(jobId);
    if (!status) {
      const error: DoError = {
        code: "unrecognized_input",
        message: `No job ${jobId}.`,
        detail: null,
        suggestion: null,
      };
      return Promise.reject(error);
    }
    return Promise.resolve({ ...status, results: [...status.results] });
  }

  batchCancel(jobId: string): Promise<void> {
    const status = this.jobs.get(jobId);
    if (status) {
      status.canceled = status.total - status.complete - status.failed - status.skipped;
      status.finished = true;
      status.active = [];
    }
    return Promise.resolve();
  }

  batchPause(jobId: string): Promise<void> {
    const status = this.jobs.get(jobId);
    if (status) status.paused = true;
    return Promise.resolve();
  }

  batchResume(jobId: string): Promise<void> {
    const status = this.jobs.get(jobId);
    if (status) status.paused = false;
    return Promise.resolve();
  }

  batchRetryFailed(jobId: string): Promise<{ job_id: string }> {
    const previous = this.jobs.get(jobId);
    const failedIds = (previous?.results ?? []).filter((r) => r.stage === "failed").map((r) => r.item_id);
    const newJob = this.nextId("job");
    const status: JobStatus = {
      job_id: newJob,
      total: failedIds.length,
      complete: 0,
      failed: 0,
      skipped: 0,
      canceled: 0,
      active: [],
      last_seq: 0n,
      paused: false,
      finished: false,
      results: [],
    };
    this.jobs.set(newJob, status);
    return Promise.resolve({ job_id: newJob });
  }

  batchReport(jobId: string, format: ReportFormat): Promise<string> {
    return Promise.resolve(`D:\\Exports\\detail-oriented\\${jobId}-report.${format}`);
  }

  journalList(): Promise<JobStatus[]> {
    return Promise.resolve([...this.jobs.values()].filter((j) => j.finished).map((j) => ({ ...j })));
  }

  journalResume(jobId: string): Promise<{ job_id: string; revalidation: ProjectReloadReport }> {
    return Promise.resolve({
      job_id: jobId,
      revalidation: {
        items: this.queue
          .slice(0, 3)
          .map((item, i): [string, "unchanged" | "changed" | "missing"] => [
            item.id,
            i === 1 ? "changed" : "unchanged",
          ]),
        warnings: ["Demo data: one source is reported as changed so the revalidation report is visible."],
      },
    });
  }

  presetsList(): Promise<{ presets: Preset[]; validations: PresetValidation[] }> {
    const validations: PresetValidation[] = this.presets.map((preset) => ({
      id: preset.id,
      errors:
        preset.id === "builtin-reversible-jpeg"
          ? []
          : preset.settings.encode.format === "heif"
            ? ["HEVC image coding is unavailable in this installation."]
            : [],
      warnings:
        preset.id === "builtin-print-300"
          ? ["Density is metadata only: pixel dimensions are unchanged."]
          : [],
      unknown_settings: [],
      migrated_from: null,
    }));
    return Promise.resolve({ presets: [...this.presets], validations });
  }

  presetSave(preset: Preset): Promise<Preset> {
    const saved: Preset = { ...preset, builtin: false, modified_at: new Date().toISOString() };
    const index = this.presets.findIndex((p) => p.id === saved.id);
    if (index >= 0) this.presets[index] = saved;
    else this.presets = [...this.presets, saved];
    return Promise.resolve(saved);
  }

  presetDelete(id: string): Promise<void> {
    const found = this.presets.find((p) => p.id === id);
    if (found?.builtin) {
      const error: DoError = {
        code: "incompatible_parameters",
        message: "Built-in presets cannot be deleted.",
        detail: null,
        suggestion: "Duplicate it, change the copy, and delete the copy instead.",
      };
      return Promise.reject(error);
    }
    this.presets = this.presets.filter((p) => p.id !== id);
    return Promise.resolve();
  }

  presetImport(): Promise<{ preset: Preset; validation: PresetValidation } | null> {
    const base = this.presets[0];
    if (!base) return Promise.resolve(null);
    const preset: Preset = {
      ...base,
      id: this.nextId("preset"),
      name: "Imported preset (demo)",
      description: "Imported by FakeIpc to exercise the validation display.",
      builtin: false,
      schema_version: 1,
      modified_at: new Date().toISOString(),
    };
    this.presets = [...this.presets, preset];
    return Promise.resolve({
      preset,
      validation: {
        id: preset.id,
        errors: [],
        warnings: ["Migrated from schema version 0: the `chroma_mode` field was renamed to `chroma`."],
        unknown_settings: [["encode.experimental_tiles", "true"]],
        migrated_from: 0,
      },
    });
  }

  presetExport(id: string): Promise<string | null> {
    return Promise.resolve(`D:\\Exports\\presets\\${id}.json`);
  }

  projectSave(project: Project, _saveAs: boolean): Promise<string | null> {
    return Promise.resolve(`D:\\Projects\\${project.name || "untitled"}.doproj`);
  }

  projectLoad(): Promise<{ project: Project; report: ProjectReloadReport } | null> {
    const items = this.queue.slice(0, 4);
    if (items.length === 0) return Promise.resolve(null);
    const project: Project = {
      schema_version: 1,
      name: "Demo project",
      items: items.map((item, i) => ({
        id: item.id,
        path: item.display_path,
        size: BigInt(item.size),
        mtime_ms: BigInt(item.mtime_ms),
        digest: item.info?.file_digest ?? "",
        settings: null,
        masks: { regions: [], invert: false },
        preview_frame: 0,
        ...(i === 0 ? {} : {}),
      })),
      default_settings: this.presets[0]?.settings ?? demoPresets()[0]!.settings,
      output: this.settings.last_output,
      comparison: {
        mode: "split",
        zoom: 1,
        pan_x: 0,
        pan_y: 0,
        split: 0.5,
        alpha_background: "checker",
        basis: "compression_only",
      },
      saved_at: "2026-09-06T18:22:00Z",
      app_version: "0.1.0",
    };
    return Promise.resolve({
      project,
      report: {
        items: items.map((item, i): [string, "unchanged" | "changed" | "missing"] => [
          item.id,
          i === 1 ? "changed" : i === 3 ? "missing" : "unchanged",
        ]),
        warnings: [
          "Demo data: one source is reported changed and one missing so the reload report is visible.",
          "Previews and resumed jobs are not reused for changed or missing sources.",
        ],
      },
    });
  }

  registerIccProfile(): Promise<{ handle: string; description: string } | null> {
    return Promise.resolve({ handle: this.nextId("icc"), description: "Demo Press CMYK v4 (user-supplied)" });
  }

  openPathInFileManager(_displayPath: string): Promise<void> {
    return Promise.resolve();
  }
}

/* ------------------------------------------------------------- helpers --- */

/** Extension the current destination writes. */
export function extensionFor(settings: ExportSettings): string {
  switch (settings.encode.format) {
    case "jpeg":
      return "jpg";
    case "jxl":
      return "jxl";
    case "heif":
      return "heic";
    case "tiff":
      return "tif";
    case "apng":
      return "png";
    default:
      return settings.encode.format;
  }
}

/**
 * Count one synthetic RGBA block into a `Histogram`, in the shape the real backend
 * returns: 256 bins per channel, `bigint` counts, storage-order channels.
 *
 * `display_referred` is **false** because these counts are of the double's own samples at
 * their own (8-bit) precision — nothing was mapped through a display pipeline first. That
 * is the same flag the real command sets, which is what makes the dialog's preferred code
 * path exercisable in tests. The `interpretation` string carries the demo labelling.
 */
function fakeHistogram(stage: HistogramStage, pixels: Uint8ClampedArray): Histogram {
  const bins = 256;
  const counts = [new Uint32Array(bins), new Uint32Array(bins), new Uint32Array(bins), new Uint32Array(bins)];
  let hasAlpha = false;
  const total = Math.floor(pixels.length / 4);
  for (let p = 0; p < total; p += 1) {
    const i = p * 4;
    for (let c = 0; c < 4; c += 1) {
      const v = pixels[i + c] ?? 0;
      const bin = counts[c];
      if (bin) bin[v] = (bin[v] ?? 0) + 1;
    }
    if ((pixels[i + 3] ?? 255) !== 255) hasAlpha = true;
  }
  const names = hasAlpha ? ["R", "G", "B", "A"] : ["R", "G", "B"];
  return {
    stage,
    bins,
    channels: names.map((name, c) => {
      const bin = counts[c] ?? new Uint32Array(bins);
      return {
        name,
        counts: Array.from(bin, (v) => BigInt(v)),
        clipped_low: BigInt(bin[0] ?? 0),
        clipped_high: BigInt(bin[bins - 1] ?? 0),
      };
    }),
    display_referred: false,
    interpretation:
      "Demo data: FakeIpc's own 8-bit synthetic samples, counted as stored. No image was " +
      "decoded and no encoder ran, so this describes a procedurally drawn block rather than " +
      "a file on disk.",
    pixels: BigInt(total),
  };
}

function withPrimaryQuality(settings: ExportSettings, quality: number): ExportSettings {
  const key = PRIMARY_QUALITY_KEY[settings.encode.format];
  if (!key) return settings;
  const value = settings.encode.format === "jxl" ? Math.max(0.1, (100 - quality) / 20) : quality;
  return { ...settings, encode: setAtPath(settings.encode, key, value) };
}

/** How much visible degradation the demo preview should show for these settings. */
function degradationFor(settings: ExportSettings, includeEncode: boolean): number {
  let amount = 0;
  if (settings.preprocess.denoise.method !== "off") amount += 0.15;
  if (!includeEncode) return amount;
  const e = settings.encode;
  switch (e.format) {
    case "jpeg":
      amount += e.lossless_transform
        ? 0
        : Math.max(
            0,
            (100 - (e.quality.kind === "quality" ? e.quality.value : 100 - e.quality.value * 4)) / 90,
          );
      break;
    case "webp":
      amount += e.lossless ? 0 : Math.max(0, (100 - e.quality) / 90);
      break;
    case "avif":
      amount += e.lossless ? 0 : Math.max(0, (100 - e.quality) / 80);
      break;
    case "jxl":
      amount += e.mode === "lossless" || e.mode === "jpeg_reconstruction" ? 0 : Math.min(1, e.distance / 6);
      break;
    case "heif":
      amount += e.lossless ? 0 : Math.max(0, (100 - e.quality) / 80);
      break;
    case "gif":
      amount += 0.45;
      break;
    case "tiff":
      amount +=
        e.compression === "jpeg" || e.compression === "webp" ? Math.max(0, (100 - e.quality) / 90) : 0;
      break;
    default:
      break;
  }
  return Math.min(1, amount);
}

/**
 * Fabricate a byte count that responds to the settings so the UI's size readouts,
 * savings colouring (including negative savings) and target search are exercised.
 * It is not a size model of any codec.
 */
function fabricateBytes(settings: ExportSettings, width: number, height: number): number {
  const pixels = Math.max(1, width * height);
  const e = settings.encode;
  let bitsPerPixel = 8;
  switch (e.format) {
    case "jpeg":
      bitsPerPixel = e.lossless_transform
        ? 1.6
        : 0.06 +
          (e.quality.kind === "quality" ? e.quality.value : Math.max(1, 100 - e.quality.value * 4)) / 42;
      break;
    case "png":
      bitsPerPixel = 7.4 - e.level * 0.12 - (e.palette ? 4.9 : 0);
      break;
    case "apng":
      bitsPerPixel = 7.6 - e.png.level * 0.1;
      break;
    case "webp":
      bitsPerPixel = e.lossless ? 5.4 - e.method * 0.14 : 0.05 + e.quality / 58;
      break;
    case "avif":
      bitsPerPixel = e.lossless ? 6.2 : 0.03 + e.quality / 78;
      break;
    case "jxl":
      bitsPerPixel =
        e.mode === "lossless"
          ? 5.1
          : e.mode === "jpeg_reconstruction"
            ? 1.35
            : 0.04 + 1.6 / Math.max(0.1, e.distance);
      break;
    case "tiff":
      bitsPerPixel =
        e.compression === "none" ? 24 : e.compression === "jpeg" ? e.quality / 40 : 11 - e.level * 0.2;
      break;
    case "heif":
      bitsPerPixel = e.lossless ? 7.1 : 0.04 + e.quality / 80;
      break;
    case "gif":
      bitsPerPixel = 2.6;
      break;
    case "bmp":
      bitsPerPixel = e.keep_alpha ? 32 : 24;
      break;
    case "ico":
      bitsPerPixel = 12;
      break;
    case "qoi":
      bitsPerPixel = 9.4;
      break;
    case "pnm":
      bitsPerPixel = e.ascii ? 96 : 24;
      break;
  }
  const target = resolveResize(settings, undefined);
  const scaled = target ? (target.width * target.height) / pixels : 1;
  return Math.max(512, Math.round((pixels * scaled * Math.max(0.02, bitsPerPixel)) / 8));
}

/**
 * Carry compatible parameters into a new destination format, reporting exactly what
 * moved and what could not. The real implementation is `do-pipeline::migrate_params`.
 */
export function migrateEncodeParams(
  settings: ExportSettings,
  format: EncodeFormat,
): { settings: ExportSettings; notes: string[] } {
  const from = settings.encode;
  const fresh = defaultEncodeParams(format);
  const notes: string[] = [];
  if (from.format === format) return { settings, notes: ["Destination unchanged."] };

  let next = fresh;
  const oldQualityKey = PRIMARY_QUALITY_KEY[from.format];
  const newQualityKey = PRIMARY_QUALITY_KEY[format];
  const oldQuality = oldQualityKey ? getAtPath(from, oldQualityKey) : undefined;

  if (typeof oldQuality === "number" && newQualityKey) {
    // Quality scales are not interchangeable; map only where a documented relation exists.
    const bothPercent = ["jpeg", "webp", "avif", "heif", "tiff"];
    if (bothPercent.includes(from.format) && bothPercent.includes(format)) {
      next = setAtPath(next, newQualityKey, Math.round(oldQuality));
      notes.push(
        `Quality ${String(Math.round(oldQuality))} carried over: both encoders use a 0–100 quality scale, though the scales are not perceptually identical.`,
      );
    } else if (from.format === "jxl" && bothPercent.includes(format)) {
      notes.push(
        `Butteraugli distance ${String(oldQuality)} was not carried over: distance and quality are different scales with no documented mapping. The destination default is used.`,
      );
    } else if (bothPercent.includes(from.format) && format === "jxl") {
      notes.push(
        `Quality ${String(Math.round(oldQuality))} was not carried over: JPEG XL uses Butteraugli distance, a different scale. The destination default (1.0) is used.`,
      );
    } else {
      notes.push("The quality parameter was not carried over: the two encoders use unrelated scales.");
    }
  }

  // Lossless intent carries where both destinations can express it.
  const oldLossless =
    (from.format === "webp" && from.lossless) ||
    (from.format === "avif" && from.lossless) ||
    (from.format === "heif" && from.lossless) ||
    (from.format === "jxl" && from.mode === "lossless") ||
    from.format === "png" ||
    from.format === "qoi";
  if (oldLossless) {
    if (format === "webp") {
      next = setAtPath(next, "lossless", true);
      next = setAtPath(next, "exact", true);
      notes.push(
        "Lossless intent carried over: VP8L with `exact` enabled so RGB under transparent pixels is preserved.",
      );
    } else if (format === "avif") {
      next = setAtPath(next, "lossless", true);
      notes.push(
        "Lossless intent carried over. AVIF lossless is exact only for 8-bit RGB(A) with identity matrix coefficients; export verifies the round trip.",
      );
    } else if (format === "jxl") {
      next = setAtPath(next, "mode", "lossless");
      notes.push("Lossless intent carried over: JPEG XL Modular lossless.");
    } else if (format === "png" || format === "apng" || format === "qoi") {
      notes.push("Lossless intent carried over: this destination is lossless by construction.");
    } else if (format === "tiff") {
      notes.push("Lossless intent carried over as Deflate compression.");
    } else {
      notes.push(
        `Lossless intent could NOT be carried over: ${format.toUpperCase()} has no sample-exact mode in this build. The loss contract has been left as you set it so the mismatch is reported rather than hidden.`,
      );
    }
  }

  // Alpha
  const sourceCarriesAlpha = !["jpeg", "pnm"].includes(from.format);
  if (sourceCarriesAlpha && ["jpeg", "pnm"].includes(format)) {
    notes.push(
      `${format.toUpperCase()} has no alpha channel. Choose an explicit flatten colour, or the export will be rejected rather than flattening silently.`,
    );
  }

  // Animation
  const animatedSource = ["gif", "apng", "webp"].includes(from.format);
  if (animatedSource && !["gif", "apng", "webp"].includes(format)) {
    notes.push(
      `${format.toUpperCase()} cannot carry animation in this build. Choose "select one frame" or "write separate files" in the frames section — frames are never dropped silently.`,
    );
  }

  const dropped = describeDroppedParameters(from.format, format);
  if (dropped.length > 0) {
    notes.push(
      `Parameters with no counterpart in ${format.toUpperCase()} were dropped rather than reinterpreted: ${dropped.join(", ")}.`,
    );
  }

  return { settings: { ...settings, encode: next }, notes };
}

function describeDroppedParameters(from: string, to: string): string[] {
  const byFormat: Record<string, string[]> = {
    jpeg: ["chroma subsampling", "scan script", "trellis quantisation", "quantisation table"],
    png: ["OxiPNG level", "row filters", "Deflate backend"],
    webp: ["method", "spatial noise shaping", "loop filter settings", "segments"],
    avif: ["speed", "tiling", "CICP override"],
    jxl: ["effort", "decoding speed tier", "photon noise"],
    tiff: ["predictor", "tiling", "pyramid"],
    heif: ["encoder preset", "tuning"],
    gif: ["palette quantisation", "inter-frame error tolerance"],
    apng: ["loop count", "separate default image"],
  };
  const fromList = byFormat[from] ?? [];
  const toList = byFormat[to] ?? [];
  return fromList.filter((p) => !toList.includes(p)).slice(0, 4);
}
