/**
 * Application shell state: theme, motion preference, panel layout, Basic/Advanced mode,
 * the Explain toggle, the capability registry, transient notices, and which dialog is open.
 *
 * Panel sizes and view preferences are persisted through `app_settings_get`/`_set`
 * (brief §9 "Persist panel sizes and view preferences").
 *
 * **Explain is the exception.** UI contract § 10 requires it to persist, but `AppSettings`
 * is generated from Rust into `src/bindings/queue.ts` and has no field for it, and this
 * workstream does not own the Rust side. It is therefore persisted in `localStorage`, which
 * is a purely presentational preference and needs no backend round trip. If a field is ever
 * added to `AppSettings`, `readExplainMode`/`writeExplainMode` are the only two places to
 * change.
 */
import { create } from "zustand";
import type { CapabilityRegistry } from "../bindings/capability";
import type { DoError } from "../bindings/error";
import type { AppSettings } from "../ipc/commands";
import { getIpc } from "./ipc-binding";

export type ThemePreference = "system" | "light" | "dark";
export type MotionPreference = "system" | "on" | "off";

export type DialogId =
  | "help"
  | "presets"
  | "batch"
  | "optimize"
  | "capabilities"
  | "metadata"
  | "histograms"
  | "metrics"
  | "projects"
  | null;

export type Notice = {
  id: string;
  kind: "info" | "success" | "warning" | "error";
  title: string;
  body?: string | undefined;
  detail?: string | undefined;
};

/** Panel layout as percentages of the window width, in [queue, viewer, settings] order. */
export type PanelLayout = [number, number, number];

export const DEFAULT_LAYOUT: PanelLayout = [22, 52, 26];

/** `localStorage` key for the Explain toggle. See the note at the top of this file. */
export const EXPLAIN_STORAGE_KEY = "do.explain-mode";

/**
 * Read the persisted Explain preference. Off by default (UI contract § 10) and off whenever
 * storage is unavailable or holds anything but the string `"on"`.
 */
export function readExplainMode(): boolean {
  try {
    return globalThis.localStorage?.getItem(EXPLAIN_STORAGE_KEY) === "on";
  } catch {
    return false;
  }
}

function writeExplainMode(explain: boolean): void {
  try {
    globalThis.localStorage?.setItem(EXPLAIN_STORAGE_KEY, explain ? "on" : "off");
  } catch {
    /* A private window with storage blocked loses the preference; it does not lose the app. */
  }
}

/** Below this width the three panels collapse into tabs with a persistent action bar. */
export const COMPACT_BREAKPOINT = 1100;

export type AppState = {
  loading: boolean;
  loadError: DoError | null;
  appVersion: string;
  theme: ThemePreference;
  motion: MotionPreference;
  advancedMode: boolean;
  /** UI contract § 10: shows a one-sentence effect under each control. Off by default. */
  explainMode: boolean;
  layout: PanelLayout;
  registry: CapabilityRegistry | null;
  registryError: DoError | null;
  /** True when the bound client is the labelled test double. */
  demoMode: boolean;
  compact: boolean;
  /** Which panel the compact layout shows. */
  compactPanel: "queue" | "viewer" | "settings";
  dialog: DialogId;
  notices: Notice[];

  hydrate: () => Promise<void>;
  setTheme: (theme: ThemePreference) => void;
  setMotion: (motion: MotionPreference) => void;
  setAdvancedMode: (advanced: boolean) => void;
  setExplainMode: (explain: boolean) => void;
  setLayout: (layout: PanelLayout) => void;
  setCompact: (compact: boolean) => void;
  setCompactPanel: (panel: "queue" | "viewer" | "settings") => void;
  openDialog: (dialog: DialogId) => void;
  notify: (notice: Omit<Notice, "id">) => void;
  dismissNotice: (id: string) => void;
  reloadCapabilities: () => Promise<void>;
};

function isDoError(value: unknown): value is DoError {
  return typeof value === "object" && value !== null && "code" in value && "message" in value;
}

/** Normalise a rejection into a DoError so the UI never shows a bare exception. */
export function toDoError(value: unknown, fallbackMessage: string): DoError {
  if (isDoError(value)) return value;
  return {
    code: "internal",
    message: fallbackMessage,
    detail: value instanceof Error ? `${value.name}: ${value.message}` : String(value),
    suggestion: null,
  };
}

function normaliseLayout(sizes: number[]): PanelLayout {
  const [a, b, c] = sizes;
  if (typeof a !== "number" || typeof b !== "number" || typeof c !== "number") return DEFAULT_LAYOUT;
  const total = a + b + c;
  if (!Number.isFinite(total) || total <= 0) return DEFAULT_LAYOUT;
  return [(a / total) * 100, (b / total) * 100, (c / total) * 100];
}

let noticeSeq = 0;

export const useAppStore = create<AppState>()((set, get) => ({
  loading: true,
  loadError: null,
  appVersion: "",
  theme: "system",
  motion: "system",
  advancedMode: false,
  explainMode: readExplainMode(),
  layout: DEFAULT_LAYOUT,
  registry: null,
  registryError: null,
  demoMode: false,
  compact: false,
  compactPanel: "viewer",
  dialog: null,
  notices: [],

  hydrate: async () => {
    set({ loading: true, loadError: null });
    const ipc = getIpc();
    set({ demoMode: !ipc.isReal });
    try {
      const [version, settings] = await Promise.all([ipc.appVersion(), ipc.appSettingsGet()]);
      set({
        appVersion: version,
        theme: settings.theme,
        motion: settings.reduced_motion,
        advancedMode: settings.advanced_mode,
        layout: normaliseLayout(settings.panel_sizes),
        loading: false,
      });
    } catch (cause) {
      set({
        loading: false,
        loadError: toDoError(cause, "Saved preferences could not be read; defaults are in use."),
      });
    }
    await get().reloadCapabilities();
  },

  reloadCapabilities: async () => {
    try {
      const registry = await getIpc().capabilities();
      set({ registry, registryError: null });
    } catch (cause) {
      set({
        registry: null,
        registryError: toDoError(cause, "The codec capability registry could not be read."),
      });
    }
  },

  setTheme: (theme) => {
    set({ theme });
    void persist(get());
  },
  setMotion: (motion) => {
    set({ motion });
    void persist(get());
  },
  setAdvancedMode: (advancedMode) => {
    set({ advancedMode });
    void persist(get());
  },
  setExplainMode: (explainMode) => {
    set({ explainMode });
    writeExplainMode(explainMode);
  },
  setLayout: (layout) => {
    set({ layout });
    void persist(get());
  },
  setCompact: (compact) => {
    set({ compact });
  },
  setCompactPanel: (compactPanel) => {
    set({ compactPanel });
  },
  openDialog: (dialog) => {
    set({ dialog });
  },
  notify: (notice) => {
    noticeSeq += 1;
    const id = `notice-${String(noticeSeq)}`;
    set({ notices: [...get().notices, { ...notice, id }] });
  },
  dismissNotice: (id) => {
    set({ notices: get().notices.filter((n) => n.id !== id) });
  },
}));

/** Write the persisted slice back through IPC. Failures surface as a notice, not silence. */
async function persist(state: AppState): Promise<void> {
  const ipc = getIpc();
  try {
    const current = await ipc.appSettingsGet();
    const next: AppSettings = {
      ...current,
      theme: state.theme,
      reduced_motion: state.motion,
      advanced_mode: state.advancedMode,
      panel_sizes: [...state.layout],
    };
    await ipc.appSettingsSet(next);
  } catch (cause) {
    const detail = toDoError(cause, "app_settings_set failed").detail ?? null;
    useAppStore.getState().notify({
      kind: "warning",
      title: "Preferences could not be saved",
      body: "Your layout and theme changes apply now but will not survive a restart.",
      ...(detail === null ? {} : { detail }),
    });
  }
}

/** Reset for tests. */
export function resetAppStore(): void {
  useAppStore.setState({
    loading: true,
    loadError: null,
    appVersion: "",
    theme: "system",
    motion: "system",
    advancedMode: false,
    explainMode: false,
    layout: DEFAULT_LAYOUT,
    registry: null,
    registryError: null,
    demoMode: false,
    compact: false,
    compactPanel: "viewer",
    dialog: null,
    notices: [],
  });
}
