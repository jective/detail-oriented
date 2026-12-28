/**
 * Batch state: output settings, preflight, job progress, pause/cancel/retry, reports.
 *
 * Pausing is labelled "pauses between files" throughout, because a codec that cannot stop
 * mid-encode will finish the current file (brief §10).
 */
import { create } from "zustand";
import type { DoError } from "../bindings/error";
import type { ItemResult, JobStatus, ProgressEvent, Stage } from "../bindings/job";
import type { CollisionPolicy, OutputLocation, OutputSettings, PreflightReport } from "../bindings/output";
import type { ExportSettings, ProtectionMasks } from "../bindings/settings";
import type { ReportFormat } from "../ipc/commands";
import { DEFAULT_OUTPUT } from "../settings/defaults";
import { getIpc } from "./ipc-binding";
import { toDoError, useAppStore } from "./app-store";

/** Tokens the naming template accepts, with what each expands to. */
export const NAMING_TOKENS: Array<{ token: string; meaning: string }> = [
  { token: "{name}", meaning: "Source file name without its extension" },
  { token: "{ext}", meaning: "Extension the destination format writes" },
  { token: "{format}", meaning: "Destination format identifier (jpeg, webp, avif…)" },
  { token: "{index}", meaning: "1-based position in this batch" },
  { token: "{width}", meaning: "Output pixel width" },
  { token: "{height}", meaning: "Output pixel height" },
  { token: "{date:FORMAT}", meaning: "Export date, e.g. {date:YYYY-MM-DD}" },
  { token: "{counter:N}", meaning: "Zero-padded counter, e.g. {counter:4} → 0001" },
  { token: "{quality}", meaning: "Primary quality parameter actually used" },
  { token: "{parent}", meaning: "Name of the source's parent folder" },
];

export type OutputFolder = { handle: string; display_path: string } | null;

export type JobProgress = {
  jobId: string;
  status: JobStatus | null;
  /** Latest event per item, for the row badges. */
  perItem: Record<string, { stage: Stage; fraction: number | null; message: string | null }>;
  /** Last sequence number applied, so a status snapshot can reconcile after reconnect. */
  lastSeq: bigint;
};

export type BatchState = {
  output: OutputSettings;
  outputFolder: OutputFolder;
  preflight: PreflightReport | null;
  preflightRunning: boolean;
  /** True once the user has explicitly confirmed the listed overwrites. */
  overwritesConfirmed: boolean;
  job: JobProgress | null;
  starting: boolean;
  error: DoError | null;
  reportPath: string | null;

  setOutputLocation: (location: OutputLocation) => void;
  setNamingTemplate: (template: string) => void;
  setCollision: (policy: CollisionPolicy) => void;
  setPreserveMtime: (preserve: boolean) => void;
  pickOutputFolder: () => Promise<void>;
  runPreflight: (
    ids: string[],
    settings: ExportSettings,
    overrides: Record<string, ExportSettings>,
  ) => Promise<void>;
  confirmOverwrites: (confirmed: boolean) => void;
  start: (
    ids: string[],
    settings: ExportSettings,
    overrides: Record<string, ExportSettings>,
    masks: Record<string, ProtectionMasks>,
  ) => Promise<string | null>;
  applyProgress: (event: ProgressEvent) => void;
  applyItemResult: (result: ItemResult) => void;
  reconcile: () => Promise<void>;
  pause: () => Promise<void>;
  resume: () => Promise<void>;
  cancel: () => Promise<void>;
  retryFailed: () => Promise<void>;
  exportReport: (format: ReportFormat) => Promise<void>;
  clearJob: () => void;
};

/** Validate a naming template locally so the user gets immediate feedback. */
export function validateNamingTemplate(template: string): { errors: string[]; warnings: string[] } {
  const errors: string[] = [];
  const warnings: string[] = [];
  if (template.trim().length === 0) errors.push("The naming template cannot be empty.");
  const known = new Set(NAMING_TOKENS.map((t) => t.token.replace(/:.*\}/, ":")));
  const used = template.match(/\{[^}]*\}/g) ?? [];
  for (const token of used) {
    const normalised = /^\{(date|counter):/.test(token) ? `${token.slice(0, token.indexOf(":") + 1)}` : token;
    if (!known.has(normalised)) errors.push(`${token} is not a recognised token.`);
  }
  if (!template.includes("{ext}")) {
    warnings.push(
      "Without {ext} the output has no extension unless you type one; a wrong extension misrepresents the file.",
    );
  }
  if (/[<>:"|?*]/.test(template.replace(/\{[^}]*\}/g, ""))) {
    errors.push('The characters < > : " | ? * cannot appear in a Windows file name.');
  }
  const reserved = /^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\.|$)/i;
  if (reserved.test(template.replace(/\{[^}]*\}/g, "x"))) {
    errors.push(
      "The template can produce a reserved Windows device name (CON, PRN, AUX, NUL, COM1–9, LPT1–9).",
    );
  }
  return { errors, warnings };
}

export const useBatchStore = create<BatchState>()((set, get) => ({
  output: DEFAULT_OUTPUT,
  outputFolder: null,
  preflight: null,
  preflightRunning: false,
  overwritesConfirmed: false,
  job: null,
  starting: false,
  error: null,
  reportPath: null,

  setOutputLocation: (location) => {
    set({ output: { ...get().output, location }, preflight: null, overwritesConfirmed: false });
  },
  setNamingTemplate: (template) => {
    set({ output: { ...get().output, naming: { template } }, preflight: null, overwritesConfirmed: false });
  },
  setCollision: (collision) => {
    set({ output: { ...get().output, collision }, preflight: null, overwritesConfirmed: false });
  },
  setPreserveMtime: (preserve_mtime) => {
    set({ output: { ...get().output, preserve_mtime } });
  },

  pickOutputFolder: async () => {
    try {
      const folder = await getIpc().pickOutputFolder();
      if (!folder) return;
      set({
        outputFolder: folder,
        output: {
          ...get().output,
          location: { kind: "folder", root: folder.handle, preserve_hierarchy: true },
        },
        preflight: null,
        overwritesConfirmed: false,
      });
    } catch (cause) {
      set({ error: toDoError(cause, "The output folder could not be chosen.") });
    }
  },

  runPreflight: async (ids, settings, overrides) => {
    set({ preflightRunning: true, error: null, overwritesConfirmed: false });
    try {
      const report = await getIpc().preflight(ids, settings, overrides, get().output);
      set({ preflight: report, preflightRunning: false });
    } catch (cause) {
      set({ preflightRunning: false, error: toDoError(cause, "Preflight could not be completed.") });
    }
  },

  confirmOverwrites: (overwritesConfirmed) => {
    set({ overwritesConfirmed });
  },

  start: async (ids, settings, overrides, masks) => {
    const { output, preflight, overwritesConfirmed } = get();
    if (output.collision === "overwrite" && (preflight?.overwrites.length ?? 0) > 0 && !overwritesConfirmed) {
      set({
        error: {
          code: "preflight_rejected",
          message: "Overwrite mode needs an explicit confirmation of the files that will be replaced.",
          detail: null,
          suggestion: "Review the overwrite list in the preflight report and tick the confirmation.",
        },
      });
      return null;
    }
    set({ starting: true, error: null, reportPath: null });
    try {
      const { job_id } = await getIpc().batchStart(
        ids,
        settings,
        overrides,
        masks,
        output,
        overwritesConfirmed,
      );
      set({
        starting: false,
        job: { jobId: job_id, status: null, perItem: {}, lastSeq: 0n },
      });
      return job_id;
    } catch (cause) {
      set({ starting: false, error: toDoError(cause, "The batch could not be started.") });
      return null;
    }
  },

  applyProgress: (event) => {
    const job = get().job;
    if (!job || job.jobId !== event.job_id) return;
    // Events are ordered by seq per job; anything at or below what we have is a replay.
    if (event.seq <= job.lastSeq) return;
    const perItem = { ...job.perItem };
    if (event.item_id) {
      perItem[event.item_id] = {
        stage: event.stage,
        fraction: event.progress.kind === "fraction" ? event.progress.value : null,
        message: event.message ?? null,
      };
    }
    set({ job: { ...job, perItem, lastSeq: event.seq } });
  },

  applyItemResult: (result) => {
    const job = get().job;
    if (!job) return;
    const status = job.status;
    set({
      job: {
        ...job,
        status: status
          ? { ...status, results: [...status.results.filter((r) => r.item_id !== result.item_id), result] }
          : status,
      },
    });
  },

  reconcile: async () => {
    const job = get().job;
    if (!job) return;
    try {
      const status = await getIpc().batchStatus(job.jobId);
      set({
        job: { ...job, status, lastSeq: status.last_seq > job.lastSeq ? status.last_seq : job.lastSeq },
      });
    } catch (cause) {
      set({ error: toDoError(cause, "The job status could not be read.") });
    }
  },

  pause: async () => {
    const job = get().job;
    if (!job) return;
    try {
      await getIpc().batchPause(job.jobId);
      await get().reconcile();
      useAppStore.getState().notify({
        kind: "info",
        title: "Pausing between files",
        body: "The file currently being encoded will finish; nothing new will start until you resume. Codecs cannot pause mid-encode.",
      });
    } catch (cause) {
      set({ error: toDoError(cause, "The job could not be paused.") });
    }
  },

  resume: async () => {
    const job = get().job;
    if (!job) return;
    try {
      await getIpc().batchResume(job.jobId);
      await get().reconcile();
    } catch (cause) {
      set({ error: toDoError(cause, "The job could not be resumed.") });
    }
  },

  cancel: async () => {
    const job = get().job;
    if (!job) return;
    try {
      await getIpc().batchCancel(job.jobId);
      await get().reconcile();
    } catch (cause) {
      set({ error: toDoError(cause, "The job could not be canceled.") });
    }
  },

  retryFailed: async () => {
    const job = get().job;
    if (!job) return;
    try {
      const { job_id } = await getIpc().batchRetryFailed(job.jobId);
      set({ job: { jobId: job_id, status: null, perItem: {}, lastSeq: 0n } });
    } catch (cause) {
      set({ error: toDoError(cause, "The failed items could not be retried.") });
    }
  },

  exportReport: async (format) => {
    const job = get().job;
    if (!job) return;
    try {
      const path = await getIpc().batchReport(job.jobId, format);
      set({ reportPath: path });
      useAppStore.getState().notify({ kind: "success", title: "Report written", body: path });
    } catch (cause) {
      set({ error: toDoError(cause, "The report could not be written.") });
    }
  },

  clearJob: () => {
    set({ job: null, error: null, reportPath: null });
  },
}));

export function resetBatchStore(): void {
  useBatchStore.setState({
    output: DEFAULT_OUTPUT,
    outputFolder: null,
    preflight: null,
    preflightRunning: false,
    overwritesConfirmed: false,
    job: null,
    starting: false,
    error: null,
    reportPath: null,
  });
}
