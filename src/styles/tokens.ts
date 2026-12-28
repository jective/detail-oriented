/**
 * Mirror of the colour tokens declared in `index.css`, plus the contrast contract.
 *
 * `tokens.test.ts` parses `index.css` and asserts this mirror is accurate, then asserts
 * every pair in `CONTRAST_PAIRS` meets `minRatio`. The generated table is pasted into
 * docs/dev/frontend.md.
 *
 * Palette: "Atelier Paper" (docs/design/IDENTITY.md). Warm paper chrome, ink accent, three
 * semantic tones. The viewer surround (`canvas-void`, not listed here because nothing is
 * read against it) is neutral grey in both themes.
 */

export type ThemeName = "light" | "dark";

export type TokenName =
  | "bg"
  | "panel"
  | "elev"
  | "fg"
  | "fg-muted"
  | "fg-subtle"
  | "border"
  | "border-strong"
  | "accent"
  | "accent-fg"
  | "accent-text"
  | "focus"
  | "ok"
  | "warn"
  | "err"
  | "track"
  | "selection";

export const TOKENS: Record<ThemeName, Record<TokenName, string>> = {
  light: {
    bg: "#f7f5f0",
    panel: "#fffefb",
    elev: "#f3f0ea",
    fg: "#1f1c19",
    "fg-muted": "#5c554c",
    "fg-subtle": "#6b645a",
    border: "#e3ddd2",
    "border-strong": "#847d72",
    accent: "#2a2622",
    "accent-fg": "#f7f5f0",
    "accent-text": "#2a2622",
    focus: "#1f1c19",
    ok: "#2d5a4c",
    warn: "#7a4f12",
    err: "#96261f",
    track: "#ddd7cb",
    selection: "#efeade",
  },
  dark: {
    bg: "#1c1a18",
    panel: "#232120",
    elev: "#2a2726",
    fg: "#ece7dd",
    "fg-muted": "#aaa298",
    "fg-subtle": "#9a9288",
    border: "#38342f",
    "border-strong": "#807870",
    accent: "#ece7dd",
    "accent-fg": "#1c1a18",
    "accent-text": "#ece7dd",
    focus: "#ece7dd",
    ok: "#6fbba0",
    warn: "#d6a04a",
    err: "#e8877f",
    track: "#3d3934",
    selection: "#332f2a",
  },
};

/** What a pair is used for, which decides the WCAG threshold. */
export type ContrastRole = "text" | "boundary";

export type ContrastPair = {
  fg: TokenName;
  bg: TokenName;
  role: ContrastRole;
  /** Where in the UI this pair actually occurs. */
  usage: string;
};

/** 4.5:1 for text (WCAG 2.2 SC 1.4.3), 3:1 for UI component boundaries (SC 1.4.11). */
export const MIN_RATIO: Record<ContrastRole, number> = { text: 4.5, boundary: 3 };

export const CONTRAST_PAIRS: ContrastPair[] = [
  { fg: "fg", bg: "bg", role: "text", usage: "app background text (viewer bars)" },
  { fg: "fg", bg: "panel", role: "text", usage: "panel body text, queue rows, tables" },
  { fg: "fg", bg: "elev", role: "text", usage: "inputs, hovered rows, scan banner" },
  { fg: "fg", bg: "selection", role: "text", usage: "selected queue rows, selected segments" },
  { fg: "fg-muted", bg: "panel", role: "text", usage: "units, paths, secondary labels" },
  { fg: "fg-muted", bg: "bg", role: "text", usage: "status bar text" },
  { fg: "fg-muted", bg: "elev", role: "text", usage: "hints inside raised rows" },
  { fg: "fg-muted", bg: "selection", role: "text", usage: "path under a selected file name" },
  { fg: "fg-subtle", bg: "panel", role: "text", usage: "mono readouts, timestamps" },
  { fg: "fg-subtle", bg: "bg", role: "text", usage: "status bar mono readouts" },
  { fg: "accent-fg", bg: "accent", role: "text", usage: "Export button label, exact-preview badge" },
  { fg: "accent-text", bg: "panel", role: "text", usage: "links, pressed icon buttons" },
  { fg: "accent-text", bg: "bg", role: "text", usage: "accent text on the app background" },
  { fg: "ok", bg: "panel", role: "text", usage: "negative savings, Complete status, Exact chip" },
  { fg: "warn", bg: "panel", role: "text", usage: "Approximate preview badge, Discards glyph" },
  { fg: "err", bg: "panel", role: "text", usage: "Failed status, blocking errors" },
  { fg: "ok", bg: "bg", role: "text", usage: "savings in the viewer readout bar" },
  { fg: "warn", bg: "bg", role: "text", usage: "approximation badge over the stage bars" },
  { fg: "err", bg: "bg", role: "text", usage: "errors in the viewer" },
  { fg: "ok", bg: "selection", role: "text", usage: "savings on a selected queue row" },
  { fg: "warn", bg: "selection", role: "text", usage: "Skipped status on a selected row" },
  { fg: "err", bg: "selection", role: "text", usage: "Failed status on a selected row" },
  { fg: "border-strong", bg: "panel", role: "boundary", usage: "input/button borders, control edges" },
  { fg: "border-strong", bg: "elev", role: "boundary", usage: "borders on raised surfaces" },
  { fg: "border-strong", bg: "bg", role: "boundary", usage: "control edges on the app background" },
  { fg: "border-strong", bg: "selection", role: "boundary", usage: "selected segment ring" },
  { fg: "focus", bg: "panel", role: "boundary", usage: "focus ring on panels" },
  { fg: "focus", bg: "bg", role: "boundary", usage: "focus ring on the app background" },
  { fg: "focus", bg: "elev", role: "boundary", usage: "focus ring on inputs" },
  { fg: "accent", bg: "panel", role: "boundary", usage: "slider fill and thumb, checked switch" },
  { fg: "accent", bg: "selection", role: "boundary", usage: "selection rule on a selected row" },
];

/** WCAG relative luminance of an #rrggbb colour. */
export function relativeLuminance(hex: string): number {
  const h = hex.replace("#", "");
  const channel = (i: number): number => {
    const v = Number.parseInt(h.slice(i, i + 2), 16) / 255;
    return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4);
  };
  return 0.2126 * channel(0) + 0.7152 * channel(2) + 0.0722 * channel(4);
}

/** WCAG contrast ratio between two #rrggbb colours (always ≥ 1). */
export function contrastRatio(a: string, b: string): number {
  const la = relativeLuminance(a);
  const lb = relativeLuminance(b);
  const hi = Math.max(la, lb);
  const lo = Math.min(la, lb);
  return (hi + 0.05) / (lo + 0.05);
}
