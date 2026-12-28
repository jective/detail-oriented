/**
 * Presets and projects.
 *
 * Presets are versioned JSON with validation, migration and unknown-setting reporting;
 * missing engines produce actionable validation rather than a silent substitution.
 * Projects store queue references and settings, and their reload report identifies
 * missing or changed files before any preview or job is reused.
 */
import { create } from "zustand";
import type { DoError } from "../bindings/error";
import type { Preset, PresetValidation } from "../bindings/preset";
import type { Project, ProjectReloadReport } from "../bindings/project";
import type { ExportSettings, ProtectionMasks } from "../bindings/settings";
import type { OutputSettings } from "../bindings/output";
import { cloneSettings } from "../settings/defaults";
import { getIpc } from "./ipc-binding";
import { toDoError, useAppStore } from "./app-store";

export type LibraryState = {
  presets: Preset[];
  validations: Record<string, PresetValidation>;
  loadingPresets: boolean;
  presetError: DoError | null;
  /** Validation of the most recent import, shown until dismissed. */
  lastImport: { preset: Preset; validation: PresetValidation } | null;

  project: Project | null;
  projectPath: string | null;
  reloadReport: ProjectReloadReport | null;
  projectError: DoError | null;

  loadPresets: () => Promise<void>;
  savePreset: (
    name: string,
    description: string,
    settings: ExportSettings,
    id?: string,
  ) => Promise<Preset | null>;
  renamePreset: (id: string, name: string, description: string) => Promise<void>;
  deletePreset: (id: string) => Promise<void>;
  importPreset: () => Promise<void>;
  exportPreset: (id: string) => Promise<void>;
  dismissImport: () => void;

  saveProject: (project: Project, saveAs: boolean) => Promise<void>;
  loadProject: () => Promise<{ project: Project; report: ProjectReloadReport } | null>;
  dismissReloadReport: () => void;
};

let presetSeq = 0;

/** Build a project record from the current session state (no pixels are embedded). */
export function buildProject(params: {
  name: string;
  items: Array<{
    id: string;
    path: string;
    size: number;
    mtimeMs: number;
    digest: string;
    previewFrame: number;
  }>;
  base: ExportSettings;
  overrides: Record<string, ExportSettings>;
  masks: Record<string, ProtectionMasks>;
  output: OutputSettings;
  comparison: Project["comparison"];
  appVersion: string;
}): Project {
  return {
    schema_version: 1,
    name: params.name,
    items: params.items.map((item) => ({
      id: item.id,
      path: item.path,
      size: BigInt(item.size),
      mtime_ms: BigInt(item.mtimeMs),
      digest: item.digest,
      settings: params.overrides[item.id] ?? null,
      masks: params.masks[item.id] ?? { regions: [], invert: false },
      preview_frame: item.previewFrame,
    })),
    default_settings: params.base,
    output: params.output,
    comparison: params.comparison,
    saved_at: new Date().toISOString(),
    app_version: params.appVersion,
  };
}

export const useLibraryStore = create<LibraryState>()((set, get) => ({
  presets: [],
  validations: {},
  loadingPresets: false,
  presetError: null,
  lastImport: null,
  project: null,
  projectPath: null,
  reloadReport: null,
  projectError: null,

  loadPresets: async () => {
    set({ loadingPresets: true, presetError: null });
    try {
      const { presets, validations } = await getIpc().presetsList();
      const map: Record<string, PresetValidation> = {};
      for (const v of validations) map[v.id] = v;
      set({ presets, validations: map, loadingPresets: false });
    } catch (cause) {
      set({ loadingPresets: false, presetError: toDoError(cause, "The presets could not be listed.") });
    }
  },

  savePreset: async (name, description, settings, id) => {
    presetSeq += 1;
    const preset: Preset = {
      schema_version: 1,
      id: id ?? `user-${String(Date.now())}-${String(presetSeq)}`,
      name,
      description,
      builtin: false,
      settings: cloneSettings(settings),
      modified_at: new Date().toISOString(),
    };
    try {
      const saved = await getIpc().presetSave(preset);
      await get().loadPresets();
      return saved;
    } catch (cause) {
      const error = toDoError(cause, "The preset could not be saved.");
      set({ presetError: error });
      return null;
    }
  },

  renamePreset: async (id, name, description) => {
    const existing = get().presets.find((p) => p.id === id);
    if (!existing) return;
    try {
      await getIpc().presetSave({ ...existing, name, description, modified_at: new Date().toISOString() });
      await get().loadPresets();
    } catch (cause) {
      set({ presetError: toDoError(cause, "The preset could not be renamed.") });
    }
  },

  deletePreset: async (id) => {
    try {
      await getIpc().presetDelete(id);
      await get().loadPresets();
    } catch (cause) {
      set({ presetError: toDoError(cause, "The preset could not be deleted.") });
    }
  },

  importPreset: async () => {
    try {
      const imported = await getIpc().presetImport();
      if (!imported) return;
      set({ lastImport: imported });
      await get().loadPresets();
    } catch (cause) {
      set({ presetError: toDoError(cause, "The preset file could not be imported.") });
    }
  },

  exportPreset: async (id) => {
    try {
      const path = await getIpc().presetExport(id);
      if (path) {
        useAppStore.getState().notify({ kind: "success", title: "Preset exported", body: path });
      }
    } catch (cause) {
      set({ presetError: toDoError(cause, "The preset could not be exported.") });
    }
  },

  dismissImport: () => {
    set({ lastImport: null });
  },

  saveProject: async (project, saveAs) => {
    try {
      const path = await getIpc().projectSave(project, saveAs);
      set({ project, projectPath: path, projectError: null });
      if (path) useAppStore.getState().notify({ kind: "success", title: "Project saved", body: path });
    } catch (cause) {
      set({ projectError: toDoError(cause, "The project could not be saved.") });
    }
  },

  loadProject: async () => {
    try {
      const loaded = await getIpc().projectLoad();
      if (!loaded) return null;
      set({ project: loaded.project, reloadReport: loaded.report, projectError: null });
      return loaded;
    } catch (cause) {
      set({ projectError: toDoError(cause, "The project could not be loaded.") });
      return null;
    }
  },

  dismissReloadReport: () => {
    set({ reloadReport: null });
  },
}));

export function resetLibraryStore(): void {
  useLibraryStore.setState({
    presets: [],
    validations: {},
    loadingPresets: false,
    presetError: null,
    lastImport: null,
    project: null,
    projectPath: null,
    reloadReport: null,
    projectError: null,
  });
}
