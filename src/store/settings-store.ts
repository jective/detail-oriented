/**
 * Export settings state: the batch default, per-item overrides, protection masks,
 * validation results, and parameter undo/redo.
 *
 * The tracked history slice is `{ base, overrides, masks }` — undo reverts parameter and
 * mask edits without touching selection, viewer or queue state.
 */
import { create } from "zustand";
import type { ExportSettings, MaskRegion, ProtectionMasks } from "../bindings/settings";
import type { Preset } from "../bindings/preset";
import type { ValidationResult } from "../ipc/commands";
import {
  defaultExportSettings,
  cloneSettings,
  isEncodeFormat,
  type EncodeFormat,
} from "../settings/defaults";
import { FORMAT_SCHEMA, getAtPath, setAtPath } from "../settings/schema";
import { withHistory, type HistoryState } from "./history";
import { getIpc } from "./ipc-binding";
import { toDoError, useAppStore } from "./app-store";
import { deepEqual } from "./history";

export type SettingsSlice = {
  base: ExportSettings;
  overrides: Record<string, ExportSettings>;
  masks: Record<string, ProtectionMasks>;
};

/** A value read across a selection: either the same everywhere, or mixed. */
export type MixedValue<T> = { mixed: false; value: T } | { mixed: true; values: T[] };

export type SettingsState = SettingsSlice & {
  /** When true, parameter edits write per-item overrides for the current selection. */
  overrideMode: boolean;
  /** Validation results keyed by item id. */
  validation: Record<string, ValidationResult>;
  validating: boolean;
  /** Notes returned by the last `migrate_settings` call. */
  migrationNotes: string[];
  /** The preset applied most recently, for the "modified since" indicator. */
  appliedPreset: { id: string; name: string; settings: ExportSettings } | null;

  setOverrideMode: (enabled: boolean) => void;
  /** Settings that apply to one item. */
  effective: (itemId: string | null) => ExportSettings;
  /** Read one parameter across a selection, reporting mixed values. */
  readAcross: (itemIds: readonly string[], path: string) => MixedValue<unknown>;
  /** Write one parameter to the current edit target(s). */
  setParam: (itemIds: readonly string[], path: string, value: unknown, label: string) => void;
  /** Write a whole settings sub-object (e.g. geometry) to the edit target(s). */
  setSection: <K extends keyof ExportSettings>(
    itemIds: readonly string[],
    section: K,
    value: ExportSettings[K],
    label: string,
  ) => void;
  /** Reset one accordion group of the encode parameters to its defaults. */
  resetGroup: (itemIds: readonly string[], group: string) => void;
  /** Reset a whole named section (geometry, colour, metadata, preprocessing, locks). */
  resetSection: (itemIds: readonly string[], section: keyof ExportSettings) => void;
  /** Drop overrides for the given items so they follow the batch default again. */
  clearOverrides: (itemIds: readonly string[]) => void;
  /** Switch the destination format through `migrate_settings`. */
  switchFormat: (itemIds: readonly string[], format: string) => Promise<void>;
  applyPreset: (preset: Preset) => void;
  setMasks: (itemId: string, masks: ProtectionMasks) => void;
  upsertMaskRegion: (itemId: string, region: MaskRegion) => void;
  removeMaskRegion: (itemId: string, regionId: string) => void;
  masksFor: (itemId: string | null) => ProtectionMasks;
  validate: (itemIds: readonly string[]) => Promise<void>;
  hydrateFromProject: (slice: SettingsSlice) => void;
};

export const EMPTY_MASKS: ProtectionMasks = { regions: [], invert: false };

export const useSettingsStore = create<SettingsState & HistoryState<SettingsSlice>>()(
  withHistory<SettingsState, SettingsSlice>(
    {
      partialize: (state) => ({ base: state.base, overrides: state.overrides, masks: state.masks }),
      apply: (slice) => ({ base: slice.base, overrides: slice.overrides, masks: slice.masks }),
      limit: 200,
      coalesceMs: 450,
    },
    (set, get) => ({
      base: defaultExportSettings("webp"),
      overrides: {},
      masks: {},
      overrideMode: false,
      validation: {},
      validating: false,
      migrationNotes: [],
      appliedPreset: null,

      setOverrideMode: (enabled) => {
        set({ overrideMode: enabled });
      },

      effective: (itemId) => {
        if (itemId === null) return get().base;
        return get().overrides[itemId] ?? get().base;
      },

      readAcross: (itemIds, path) => {
        const state = get();
        const targets = state.overrideMode && itemIds.length > 0 ? itemIds : [null];
        const values = targets.map((id) => getAtPath(state.effective(id), path));
        const first = values[0];
        const allSame = values.every((v) => deepEqual(v, first));
        return allSame ? { mixed: false, value: first } : { mixed: true, values };
      },

      setParam: (itemIds, path, value, label) => {
        const state = get();
        const setter = labelled(label);
        if (state.overrideMode && itemIds.length > 0) {
          const overrides = { ...state.overrides };
          for (const id of itemIds) {
            const current = overrides[id] ?? cloneSettings(state.base);
            overrides[id] = setAtPath(current, path, value);
          }
          setter({ overrides });
          return;
        }
        setter({ base: setAtPath(state.base, path, value) });
      },

      setSection: (itemIds, section, value, label) => {
        const state = get();
        const setter = labelled(label);
        if (state.overrideMode && itemIds.length > 0) {
          const overrides = { ...state.overrides };
          for (const id of itemIds) {
            const current = overrides[id] ?? cloneSettings(state.base);
            overrides[id] = { ...current, [section]: value };
          }
          setter({ overrides });
          return;
        }
        setter({ base: { ...state.base, [section]: value } });
      },

      resetGroup: (itemIds, group) => {
        const state = get();
        const format = state.effective(itemIds[0] ?? null).encode.format;
        if (!isEncodeFormat(format)) return;
        const defaults = defaultExportSettings(format).encode;
        const keys = FORMAT_SCHEMA[format].fields.filter((f) => f.group === group).map((f) => f.key);
        get().transact(`Reset “${group}”`, () => {
          for (const key of keys) {
            get().setParam(itemIds, `encode.${key}`, getAtPath(defaults, key), `Reset “${group}”`);
          }
        });
      },

      resetSection: (itemIds, section) => {
        const state = get();
        const format = state.effective(itemIds[0] ?? null).encode.format;
        const defaults = defaultExportSettings(isEncodeFormat(format) ? format : "webp");
        get().transact(`Reset ${String(section)}`, () => {
          get().setSection(itemIds, section, defaults[section], `Reset ${String(section)}`);
        });
      },

      clearOverrides: (itemIds) => {
        const overrides = { ...get().overrides };
        let changed = false;
        for (const id of itemIds) {
          if (id in overrides) {
            delete overrides[id];
            changed = true;
          }
        }
        if (changed) labelled("Reset overrides")({ overrides });
      },

      switchFormat: async (itemIds, format) => {
        if (!isEncodeFormat(format)) return;
        const state = get();
        const source = state.effective(itemIds[0] ?? null);
        if (source.encode.format === format) return;
        try {
          const { settings, notes } = await getIpc().migrateSettings(source, format);
          set({ migrationNotes: notes });
          get().transact(`Switch destination to ${format.toUpperCase()}`, () => {
            get().setSection(
              itemIds,
              "encode",
              settings.encode,
              `Switch destination to ${format.toUpperCase()}`,
            );
          });
        } catch (cause) {
          const error = toDoError(cause, "The settings could not be migrated to that format.");
          useAppStore.getState().notify({
            kind: "error",
            title: error.message,
            ...(error.suggestion ? { body: error.suggestion } : {}),
            ...(error.detail ? { detail: error.detail } : {}),
          });
        }
      },

      applyPreset: (preset) => {
        get().transact(`Apply preset “${preset.name}”`, () => {
          labelled(`Apply preset “${preset.name}”`)({
            base: cloneSettings(preset.settings),
            overrides: {},
          });
        });
        set({
          appliedPreset: { id: preset.id, name: preset.name, settings: cloneSettings(preset.settings) },
        });
      },

      setMasks: (itemId, masks) => {
        labelled("Edit protection masks")({ masks: { ...get().masks, [itemId]: masks } });
      },

      upsertMaskRegion: (itemId, region) => {
        const current = get().masks[itemId] ?? EMPTY_MASKS;
        const index = current.regions.findIndex((r) => r.id === region.id);
        const regions =
          index >= 0
            ? current.regions.map((r) => (r.id === region.id ? region : r))
            : [...current.regions, region];
        labelled(index >= 0 ? "Edit protection mask" : "Add protection mask")({
          masks: { ...get().masks, [itemId]: { ...current, regions } },
        });
      },

      removeMaskRegion: (itemId, regionId) => {
        const current = get().masks[itemId] ?? EMPTY_MASKS;
        labelled("Remove protection mask")({
          masks: {
            ...get().masks,
            [itemId]: { ...current, regions: current.regions.filter((r) => r.id !== regionId) },
          },
        });
      },

      masksFor: (itemId) => (itemId === null ? EMPTY_MASKS : (get().masks[itemId] ?? EMPTY_MASKS)),

      validate: async (itemIds) => {
        if (itemIds.length === 0) return;
        set({ validating: true });
        const ipc = getIpc();
        const results: Record<string, ValidationResult> = { ...get().validation };
        await Promise.all(
          itemIds.map(async (id) => {
            try {
              results[id] = await ipc.validateSettings(id, get().effective(id));
            } catch (cause) {
              const error = toDoError(cause, "These settings could not be validated.");
              results[id] = {
                changes: {
                  entries: [],
                  effective_contract: get().effective(id).contract,
                  contract_notes: [],
                },
                errors: [error],
                warnings: [],
              };
            }
          }),
        );
        set({ validation: results, validating: false });
      },

      hydrateFromProject: (slice) => {
        get().withoutHistory(() => {
          set({ base: slice.base, overrides: slice.overrides, masks: slice.masks });
        });
        get().clearHistory();
      },
    }),
  ),
);

/** Labelled setter from the history middleware, resolved lazily. */
function labelled(label: string): (partial: Partial<SettingsState & HistoryState<SettingsSlice>>) => void {
  const api = useSettingsStore as unknown as {
    labelledSet?: (label: string, partial: Partial<SettingsState & HistoryState<SettingsSlice>>) => void;
  };
  const fn = api.labelledSet;
  if (!fn) {
    return (partial) => {
      useSettingsStore.setState(partial);
    };
  }
  return (partial) => {
    fn(label, partial);
  };
}

/** Which format the settings panel should render controls for. */
export function editedFormat(state: SettingsState, selection: readonly string[]): EncodeFormat {
  const format = state.effective(state.overrideMode ? (selection[0] ?? null) : null).encode.format;
  return isEncodeFormat(format) ? format : "webp";
}

/** Item ids the settings panel is editing right now. */
export function editTargets(state: SettingsState, selection: readonly string[]): string[] {
  return state.overrideMode ? [...selection] : [];
}

export function resetSettingsStore(): void {
  useSettingsStore.setState({
    base: defaultExportSettings("webp"),
    overrides: {},
    masks: {},
    overrideMode: false,
    validation: {},
    validating: false,
    migrationNotes: [],
    appliedPreset: null,
    history: { past: [], future: [], undoLabel: null, redoLabel: null },
  });
}
