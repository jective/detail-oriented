/**
 * Viewer state: comparison mode, zoom, pan (shared by every compare view), split
 * position, frame/page selection and playback, alpha background, comparison basis,
 * pixel inspector position and the mask drawing tool.
 */
import { create } from "zustand";
import type { ComparisonBasis } from "../bindings/metrics";

export type CompareMode = "split" | "side_by_side" | "toggle" | "loupe" | "difference";

export type AlphaBackground =
  | { kind: "checker" }
  | { kind: "black" }
  | { kind: "white" }
  | { kind: "custom"; rgb: [number, number, number] };

export type MaskTool = "none" | "rectangle" | "polygon";

/** Zoom presets bound to the 1 / 2 / 3 keys. */
export const ZOOM_PRESETS = [
  { key: "1", label: "Fit", value: "fit" as const },
  { key: "2", label: "100%", value: 1 },
  { key: "3", label: "200%", value: 2 },
];

export const MIN_ZOOM = 0.02;
export const MAX_ZOOM = 32; // 3200%
/** At and above this zoom the pixel grid is drawn. */
export const PIXEL_GRID_ZOOM = 8;

const ZOOM_STEPS = [
  0.02, 0.05, 0.0833, 0.125, 0.1667, 0.25, 0.3333, 0.5, 0.6667, 1, 1.5, 2, 3, 4, 6, 8, 12, 16, 24, 32,
];

export type ViewerState = {
  mode: CompareMode;
  /** `"fit"` recomputes on resize; a number is an absolute scale (1 = 100%). */
  zoom: number | "fit";
  /** Effective scale last used for drawing, so readouts and hit-testing agree. */
  effectiveZoom: number;
  panX: number;
  panY: number;
  split: number;
  /** Which side the before/after toggle shows. */
  showingBefore: boolean;
  frameIndex: number;
  playing: boolean;
  alphaBackground: AlphaBackground;
  basis: ComparisonBasis;
  showPixelGrid: boolean;
  showInspector: boolean;
  /** Inspector position in source pixel coordinates, or null when the pointer is away. */
  inspectorAt: { x: number; y: number } | null;
  loupeAt: { x: number; y: number } | null;
  loupeZoom: number;
  maskTool: MaskTool;
  /** In-progress polygon vertices in source pixel coordinates. */
  maskDraft: Array<[number, number]>;
  softProofEnabled: boolean;

  setMode: (mode: CompareMode) => void;
  setZoom: (zoom: number | "fit") => void;
  zoomBy: (direction: 1 | -1) => void;
  setEffectiveZoom: (zoom: number) => void;
  pan: (dx: number, dy: number) => void;
  setPan: (x: number, y: number) => void;
  resetView: () => void;
  setSplit: (split: number) => void;
  nudgeSplit: (delta: number) => void;
  toggleBefore: () => void;
  setFrame: (index: number) => void;
  setPlaying: (playing: boolean) => void;
  setAlphaBackground: (background: AlphaBackground) => void;
  setBasis: (basis: ComparisonBasis) => void;
  setShowPixelGrid: (show: boolean) => void;
  setShowInspector: (show: boolean) => void;
  setInspectorAt: (at: { x: number; y: number } | null) => void;
  setLoupeAt: (at: { x: number; y: number } | null) => void;
  setLoupeZoom: (zoom: number) => void;
  setMaskTool: (tool: MaskTool) => void;
  pushMaskPoint: (point: [number, number]) => void;
  clearMaskDraft: () => void;
  setSoftProofEnabled: (enabled: boolean) => void;
};

export const useViewerStore = create<ViewerState>()((set, get) => ({
  mode: "split",
  zoom: "fit",
  effectiveZoom: 1,
  panX: 0,
  panY: 0,
  split: 0.5,
  showingBefore: false,
  frameIndex: 0,
  playing: false,
  alphaBackground: { kind: "checker" },
  basis: "compression_only",
  showPixelGrid: true,
  showInspector: true,
  inspectorAt: null,
  loupeAt: null,
  loupeZoom: 8,
  maskTool: "none",
  maskDraft: [],
  softProofEnabled: false,

  setMode: (mode) => {
    set({ mode, showingBefore: false });
  },
  setZoom: (zoom) => {
    set({ zoom });
    if (zoom === "fit") set({ panX: 0, panY: 0 });
  },
  zoomBy: (direction) => {
    const current = get().effectiveZoom;
    const steps = direction > 0 ? ZOOM_STEPS : [...ZOOM_STEPS].reverse();
    const next = steps.find((s) => (direction > 0 ? s > current * 1.001 : s < current * 0.999));
    set({ zoom: Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, next ?? current)) });
  },
  setEffectiveZoom: (effectiveZoom) => {
    if (Math.abs(get().effectiveZoom - effectiveZoom) < 1e-6) return;
    set({ effectiveZoom });
  },
  pan: (dx, dy) => {
    set({ panX: get().panX + dx, panY: get().panY + dy });
  },
  setPan: (panX, panY) => {
    set({ panX, panY });
  },
  resetView: () => {
    set({ zoom: "fit", panX: 0, panY: 0 });
  },
  setSplit: (split) => {
    set({ split: Math.min(1, Math.max(0, split)) });
  },
  nudgeSplit: (delta) => {
    set({ split: Math.min(1, Math.max(0, get().split + delta)) });
  },
  toggleBefore: () => {
    set({ showingBefore: !get().showingBefore });
  },
  setFrame: (frameIndex) => {
    set({ frameIndex: Math.max(0, frameIndex) });
  },
  setPlaying: (playing) => {
    set({ playing });
  },
  setAlphaBackground: (alphaBackground) => {
    set({ alphaBackground });
  },
  setBasis: (basis) => {
    set({ basis });
  },
  setShowPixelGrid: (showPixelGrid) => {
    set({ showPixelGrid });
  },
  setShowInspector: (showInspector) => {
    set({ showInspector });
  },
  setInspectorAt: (inspectorAt) => {
    set({ inspectorAt });
  },
  setLoupeAt: (loupeAt) => {
    set({ loupeAt });
  },
  setLoupeZoom: (loupeZoom) => {
    set({ loupeZoom: Math.min(32, Math.max(2, loupeZoom)) });
  },
  setMaskTool: (maskTool) => {
    set({ maskTool, maskDraft: [] });
  },
  pushMaskPoint: (point) => {
    set({ maskDraft: [...get().maskDraft, point] });
  },
  clearMaskDraft: () => {
    set({ maskDraft: [] });
  },
  setSoftProofEnabled: (softProofEnabled) => {
    set({ softProofEnabled });
  },
}));

/** CSS background for an alpha-background choice; the checker uses the `.do-checker` class. */
export function alphaBackgroundCss(background: AlphaBackground): {
  className: string;
  style: { background?: string };
} {
  switch (background.kind) {
    case "checker":
      return { className: "do-checker", style: {} };
    case "black":
      return { className: "", style: { background: "#000000" } };
    case "white":
      return { className: "", style: { background: "#ffffff" } };
    case "custom":
      return { className: "", style: { background: `rgb(${background.rgb.join(" ")})` } };
  }
}

export function alphaBackgroundLabel(background: AlphaBackground): string {
  switch (background.kind) {
    case "checker":
      return "Checkerboard";
    case "black":
      return "Black";
    case "white":
      return "White";
    case "custom":
      return `Custom rgb(${background.rgb.join(", ")})`;
  }
}

export function resetViewerStore(): void {
  useViewerStore.setState({
    mode: "split",
    zoom: "fit",
    effectiveZoom: 1,
    panX: 0,
    panY: 0,
    split: 0.5,
    showingBefore: false,
    frameIndex: 0,
    playing: false,
    alphaBackground: { kind: "checker" },
    basis: "compression_only",
    showPixelGrid: true,
    showInspector: true,
    inspectorAt: null,
    loupeAt: null,
    loupeZoom: 8,
    maskTool: "none",
    maskDraft: [],
    softProofEnabled: false,
  });
}
