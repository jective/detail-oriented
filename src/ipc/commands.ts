/**
 * Typed IPC surface. Rust (`src-tauri/src/commands/*.rs`) is the source of truth for
 * payload types (generated into `src/bindings`); this file is the single list of command
 * names and signatures the frontend may call. A vitest (`commands.test.ts`) asserts that
 * `COMMAND_NAMES` equals the Rust `COMMAND_NAMES` constant (read from the Rust source).
 *
 * Every command is `Result<T, DoError>` on the Rust side; failures reject with a `DoError`.
 */
import { invoke } from "@tauri-apps/api/core";
import type { CapabilityRegistry } from "../bindings/capability";
import type { DoError } from "../bindings/error";
import type { ImageInfo } from "../bindings/inspect";
import type { ItemResult, JobStatus, ProgressEvent } from "../bindings/job";
import type {
  HistogramSet,
  MetricsRequest,
  MetricsResult,
  TargetSearchRequest,
  TargetSearchResult,
} from "../bindings/metrics";
import type { OutputSettings, PreflightReport } from "../bindings/output";
import type { Preset, PresetValidation } from "../bindings/preset";
import type { PreviewRequest, PreviewResult } from "../bindings/preview";
import type { Project, ProjectReloadReport } from "../bindings/project";
import type { AppSettings, QueueItem, ReportFormat, ScanEvent, ValidationResult } from "../bindings/queue";
import type { ExportSettings, ProtectionMasks } from "../bindings/settings";

export type { AppSettings, QueueItem, ReportFormat, ScanEvent, ValidationResult };

export const COMMAND_NAMES = [
  "app_version",
  "capabilities",
  "app_settings_get",
  "app_settings_set",
  "pick_sources",
  "pick_source_folders",
  "pick_output_folder",
  "add_dropped_paths",
  "scan_start",
  "scan_cancel",
  "queue_list",
  "queue_remove",
  "queue_clear",
  "inspect_item",
  "thumbnail",
  "validate_settings",
  "migrate_settings",
  "preview_request",
  "preview_cancel",
  "metrics_request",
  "metrics_cancel",
  "histograms",
  "target_search_start",
  "target_search_cancel",
  "preflight",
  "batch_start",
  "batch_status",
  "batch_cancel",
  "batch_pause",
  "batch_resume",
  "batch_retry_failed",
  "batch_report",
  "journal_list",
  "journal_resume",
  "presets_list",
  "preset_save",
  "preset_delete",
  "preset_import",
  "preset_export",
  "project_save",
  "project_load",
  "register_icc_profile",
  "open_path_in_file_manager",
] as const;

export type CommandName = (typeof COMMAND_NAMES)[number];

/**
 * Convert every `bigint` in an argument payload to a `number`, in place of a copy.
 *
 * Tauri's `invoke` serialises arguments with `JSON.stringify`, and `JSON.stringify` throws
 * `TypeError: Do not know how to serialize a BigInt` — so a single `bigint` anywhere in the
 * payload fails the whole call with an error that names no field. The generated bindings
 * type Rust's `u64` as `bigint` (ts-rs has no other faithful option), which is why request
 * ids and byte counts arrive here as bigints while the wire format is a JSON number.
 *
 * Rust's `serde` reads a JSON number straight into `u64`, so `number` is the correct wire
 * type; the only thing that must not happen silently is a value too large for a double.
 * Those throw with the path to the offending field rather than being rounded, because a
 * rounded byte count or request id would be a wrong number presented as a real one.
 */
function toWireValue(value: unknown, path: string): unknown {
  if (typeof value === "bigint") {
    if (value > 9007199254740991n || value < -9007199254740991n) {
      throw new Error(`${path} is ${value.toString()}, which cannot be sent without losing precision.`);
    }
    return Number(value);
  }
  if (Array.isArray(value)) {
    return value.map((v, i) => toWireValue(v, `${path}[${i}]`));
  }
  if (value !== null && typeof value === "object") {
    // Only plain objects are walked: anything with a prototype (a Date, a Map, a class
    // instance) is not part of this IPC surface and is passed through untouched.
    const proto: unknown = Object.getPrototypeOf(value);
    if (proto === Object.prototype || proto === null) {
      const out: Record<string, unknown> = {};
      for (const [k, v] of Object.entries(value as Record<string, unknown>)) {
        out[k] = toWireValue(v, `${path}.${k}`);
      }
      return out;
    }
  }
  return value;
}

async function call<T>(cmd: CommandName, args?: Record<string, unknown>): Promise<T> {
  return invoke<T>(cmd, args === undefined ? undefined : (toWireValue(args, cmd) as Record<string, unknown>));
}

const commands = {
  appVersion: () => call<string>("app_version"),
  capabilities: () => call<CapabilityRegistry>("capabilities"),
  appSettingsGet: () => call<AppSettings>("app_settings_get"),
  appSettingsSet: (settings: AppSettings) => call<void>("app_settings_set", { settings }),
  /** Opens the native file picker (multi-select). Returns the new queue items. */
  pickSources: () => call<QueueItem[]>("pick_sources"),
  /**
   * Opens the native multi-select folder picker and registers each folder as a scan root.
   *
   * Returns the **handles**, which go straight to `scanStart` exactly as dropped paths do.
   * The signature matches the client-level `pickSourceFolders` this replaces, so switching
   * `RealIpc` to it is a one-line change; the difference is that no path reaches the page
   * at all. Empty when the user cancels.
   */
  pickSourceFolders: () => call<string[]>("pick_source_folders"),
  /** Opens the native folder picker and registers it as an output root; returns its handle. */
  pickOutputFolder: () => call<{ handle: string; display_path: string } | null>("pick_output_folder"),
  /** Paths come from the Tauri drag-drop event payload; the backend authorises and registers them. */
  addDroppedPaths: (paths: string[]) => call<{ scan_id: string }>("add_dropped_paths", { paths }),
  scanStart: (roots: string[], recursive: boolean, followSymlinks: boolean) =>
    call<{ scan_id: string }>("scan_start", { roots, recursive, followSymlinks }),
  scanCancel: (scanId: string) => call<void>("scan_cancel", { scanId }),
  queueList: () => call<QueueItem[]>("queue_list"),
  queueRemove: (ids: string[]) => call<void>("queue_remove", { ids }),
  queueClear: () => call<void>("queue_clear"),
  inspectItem: (id: string) => call<ImageInfo>("inspect_item", { id }),
  /** Returns an artifact URL (`do-artifact://…`) for an RGBA thumbnail PNG. */
  thumbnail: (id: string, longEdge: number) =>
    call<{ url: string; width: number; height: number }>("thumbnail", { id, longEdge }),
  validateSettings: (id: string, settings: ExportSettings) =>
    call<ValidationResult>("validate_settings", { id, settings }),
  /** Convert settings to another destination format, reporting dropped/changed parameters. */
  migrateSettings: (settings: ExportSettings, format: string) =>
    call<{ settings: ExportSettings; notes: string[] }>("migrate_settings", { settings, format }),
  previewRequest: (req: PreviewRequest) => call<void>("preview_request", { req }),
  /**
   * Source-referred histograms of an item's most recent preview: the samples **as stored**,
   * at their own precision and in their own colour space, computed by `do_pipeline` in the
   * worker — not the display-referred distributions the page can derive for itself.
   *
   * `cacheKey` must be the key that preview reported. A mismatch is rejected
   * (`incompatible_parameters`) rather than answered, because distributions computed from
   * different settings and presented as this preview's would be a fabricated measurement;
   * an item with no preview at all is rejected with `preflight_rejected`. `decoded_output`
   * is present only when the preview was **exact** — an approximate preview has no
   * complete artifact to decode.
   */
  histograms: (itemId: string, cacheKey: string) => call<HistogramSet>("histograms", { itemId, cacheKey }),
  previewCancel: (requestId: number) => call<void>("preview_cancel", { requestId }),
  metricsRequest: (req: MetricsRequest) => call<void>("metrics_request", { req }),
  metricsCancel: (requestId: number) => call<void>("metrics_cancel", { requestId }),
  targetSearchStart: (req: TargetSearchRequest) => call<void>("target_search_start", { req }),
  targetSearchCancel: (requestId: number) => call<void>("target_search_cancel", { requestId }),
  preflight: (
    ids: string[],
    settings: ExportSettings,
    overrides: Record<string, ExportSettings>,
    output: OutputSettings,
  ) => call<PreflightReport>("preflight", { ids, settings, overrides, output }),
  /** Returns promptly with a job id; progress arrives via the `batch://progress` event. */
  batchStart: (
    ids: string[],
    settings: ExportSettings,
    overrides: Record<string, ExportSettings>,
    masks: Record<string, ProtectionMasks>,
    output: OutputSettings,
    confirmOverwrites: boolean,
  ) =>
    call<{ job_id: string }>("batch_start", { ids, settings, overrides, masks, output, confirmOverwrites }),
  batchStatus: (jobId: string) => call<JobStatus>("batch_status", { jobId }),
  batchCancel: (jobId: string) => call<void>("batch_cancel", { jobId }),
  batchPause: (jobId: string) => call<void>("batch_pause", { jobId }),
  batchResume: (jobId: string) => call<void>("batch_resume", { jobId }),
  batchRetryFailed: (jobId: string) => call<{ job_id: string }>("batch_retry_failed", { jobId }),
  /** Writes a report next to the outputs (or to a picked path) and returns its display path. */
  batchReport: (jobId: string, format: ReportFormat) => call<string>("batch_report", { jobId, format }),
  journalList: () => call<JobStatus[]>("journal_list"),
  journalResume: (jobId: string) =>
    call<{ job_id: string; revalidation: ProjectReloadReport }>("journal_resume", { jobId }),
  presetsList: () => call<{ presets: Preset[]; validations: PresetValidation[] }>("presets_list"),
  presetSave: (preset: Preset) => call<Preset>("preset_save", { preset }),
  presetDelete: (id: string) => call<void>("preset_delete", { id }),
  presetImport: () => call<{ preset: Preset; validation: PresetValidation } | null>("preset_import"),
  presetExport: (id: string) => call<string | null>("preset_export", { id }),
  projectSave: (project: Project, saveAs: boolean) =>
    call<string | null>("project_save", { project, saveAs }),
  projectLoad: () => call<{ project: Project; report: ProjectReloadReport } | null>("project_load"),
  registerIccProfile: () => call<{ handle: string; description: string } | null>("register_icc_profile"),
  openPathInFileManager: (displayPath: string) => call<void>("open_path_in_file_manager", { displayPath }),
};

/**
 * The command surface. `IpcClient` is `typeof ipc` plus a few client-level extras, and
 * `FakeIpc` implements `IpcClient` — so adding a member here fails `pnpm typecheck` until
 * the double grows a matching method. That is deliberate: it is what stops the test double
 * from drifting away from the production signatures.
 *
 * There used to be a second, `optionalCommands` object for a command whose double did not
 * exist yet (`histograms`). `FakeIpc.histograms` now exists, so the entry moved up here as
 * `docs/dev/handoffs.md` § "C → D" asked, and the object is gone.
 */
export const ipc = commands;

/** Event channel names emitted by the backend (payload types in bindings). */
export const EVENTS = {
  scan: "scan://event",
  batchProgress: "batch://progress",
  batchItemResult: "batch://item-result",
  preview: "preview://result",
  previewError: "preview://error",
  metrics: "metrics://result",
  metricsError: "metrics://error",
  targetSearch: "target://result",
  targetSearchError: "target://error",
  capabilitiesChanged: "capabilities://changed",
} as const;

export type ItemResultEvent = ItemResult;

/** Error payload shape shared by the `*://error` channels. */
export type RequestErrorEvent = { request_id: bigint; item_id?: string | null; error: DoError };

/**
 * Payload type for each event channel. The frontend's `IpcClient.listen` is keyed on this
 * map so a channel can only be subscribed with the right handler type.
 */
export type EventPayloads = {
  [EVENTS.scan]: ScanEvent;
  [EVENTS.batchProgress]: ProgressEvent;
  [EVENTS.batchItemResult]: ItemResult;
  [EVENTS.preview]: PreviewResult;
  [EVENTS.previewError]: RequestErrorEvent;
  [EVENTS.metrics]: MetricsResult;
  [EVENTS.metricsError]: RequestErrorEvent;
  [EVENTS.targetSearch]: TargetSearchResult;
  [EVENTS.targetSearchError]: RequestErrorEvent;
  [EVENTS.capabilitiesChanged]: CapabilityRegistry;
};

export type EventName = keyof EventPayloads;
