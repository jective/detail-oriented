/**
 * Display formatting. Everything here is honest about what it does not know:
 * unknown values render as an em dash, never as 0 or an invented default.
 */
import type { ByteCount } from "../bindings/preview";
import type { Format } from "../bindings/format";
import type { Stage } from "../bindings/job";
import type { LossContract } from "../bindings/settings";

export const UNKNOWN = "—";

/** IEC binary units. Sizes come from the backend as exact byte counts. */
export function formatBytes(bytes: number | bigint | null | undefined): string {
  if (bytes === null || bytes === undefined) return UNKNOWN;
  const n = typeof bytes === "bigint" ? Number(bytes) : bytes;
  if (!Number.isFinite(n)) return UNKNOWN;
  if (n < 1024) return `${n} B`;
  const units = ["KiB", "MiB", "GiB", "TiB"];
  let value = n / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const digits = value >= 100 ? 0 : value >= 10 ? 1 : 2;
  return `${value.toFixed(digits)} ${units[unit] ?? "B"}`;
}

/** Exact byte count with grouping, for the places where the precise number matters. */
export function formatExactBytes(bytes: number | bigint | null | undefined): string {
  if (bytes === null || bytes === undefined) return UNKNOWN;
  const n = typeof bytes === "bigint" ? Number(bytes) : bytes;
  return `${n.toLocaleString()} bytes`;
}

/**
 * Savings as a signed percentage. Negative savings (output larger than source) are
 * shown as such — the brief forbids hiding them.
 */
export function formatSavings(
  sourceBytes: bigint | number,
  outputBytes: bigint | number | null | undefined,
): string {
  if (outputBytes === null || outputBytes === undefined) return UNKNOWN;
  const src = Number(sourceBytes);
  const out = Number(outputBytes);
  if (!Number.isFinite(src) || src <= 0) return UNKNOWN;
  const ratio = 1 - out / src;
  const pct = ratio * 100;
  const sign = pct > 0 ? "−" : pct < 0 ? "+" : "";
  return `${sign}${Math.abs(pct).toFixed(1)}%`;
}

/** Sign of the savings, so callers can colour it without re-deriving the maths. */
export function savingsDirection(
  sourceBytes: bigint | number,
  outputBytes: bigint | number | null | undefined,
): "smaller" | "larger" | "equal" | "unknown" {
  if (outputBytes === null || outputBytes === undefined) return "unknown";
  const src = Number(sourceBytes);
  const out = Number(outputBytes);
  if (!Number.isFinite(src) || src <= 0) return "unknown";
  if (out < src) return "smaller";
  if (out > src) return "larger";
  return "equal";
}

/** Renders a `ByteCount` with its qualification. `notes` supplies the estimate basis. */
export function formatByteCount(
  count: ByteCount,
  notes: readonly string[],
): { text: string; qualifier: string } {
  switch (count.kind) {
    case "exact":
      return { text: formatBytes(count.bytes), qualifier: "exact" };
    case "estimate":
      return {
        text: formatBytes(count.bytes),
        qualifier: `estimate — ${notes[count.basis_note_index] ?? "basis not reported"}`,
      };
    case "pending":
      return { text: UNKNOWN, qualifier: "pending" };
  }
}

export function formatDimensions(
  width: number | null | undefined,
  height: number | null | undefined,
): string {
  if (width === null || width === undefined || height === null || height === undefined) return UNKNOWN;
  return `${width} × ${height} px`;
}

export function formatMs(ms: number | bigint | null | undefined): string {
  if (ms === null || ms === undefined) return UNKNOWN;
  const n = Number(ms);
  if (n < 1000) return `${Math.round(n)} ms`;
  if (n < 60000) return `${(n / 1000).toFixed(2)} s`;
  return `${Math.floor(n / 60000)} min ${Math.round((n % 60000) / 1000)} s`;
}

export function formatTimestamp(ms: number | bigint | null | undefined): string {
  if (ms === null || ms === undefined) return UNKNOWN;
  const d = new Date(Number(ms));
  if (Number.isNaN(d.getTime())) return UNKNOWN;
  return d.toLocaleString();
}

export const FORMAT_LABELS: Record<Format, string> = {
  jpeg: "JPEG",
  png: "PNG",
  apng: "APNG",
  webp: "WebP",
  avif: "AVIF",
  jxl: "JPEG XL",
  tiff: "TIFF",
  heif: "HEIF/HEIC",
  gif: "GIF",
  bmp: "BMP",
  ico: "ICO",
  qoi: "QOI",
  svg: "SVG",
  psd: "PSD",
  exr: "OpenEXR",
  jp2: "JPEG 2000",
  pnm: "PNM",
  tga: "TGA",
  camera_raw: "Camera RAW",
};

export function formatLabel(format: Format): string {
  return FORMAT_LABELS[format] ?? format;
}

export const STAGE_LABELS: Record<Stage, string> = {
  queued: "Queued",
  inspecting: "Inspecting",
  decoding: "Decoding",
  processing: "Processing",
  encoding: "Encoding",
  verifying: "Verifying",
  writing: "Writing",
  complete: "Complete",
  canceled: "Canceled",
  failed: "Failed",
  skipped: "Skipped",
};

/**
 * The five loss/preservation contracts with their definitions from brief §5. These
 * strings are shown wherever a contract is selected or reported.
 */
export const CONTRACT_INFO: Record<LossContract, { label: string; definition: string }> = {
  original_preservation: {
    label: "Original file preservation",
    definition:
      "The source bytes are copied unchanged and byte identity is established with a BLAKE3 digest. No re-encode of any kind; every encoder parameter is inert.",
  },
  reversible_jpeg_storage: {
    label: "Reversible JPEG → JPEG XL storage",
    definition:
      "The JPEG is stored inside JPEG XL with reconstruction data, then the original JPEG byte stream is reconstructed and its digest verified. Only eligible JPEGs qualify; no fixed saving is promised.",
  },
  decoded_sample_lossless: {
    label: "Decoded-sample losslessness",
    definition:
      "Retained samples, channels, precision, alpha and interpretation survive exactly, verified numerically at source precision — not by converting to 8-bit sRGB. Quality 100 is not this contract.",
  },
  appearance_optimization: {
    label: "Appearance-oriented optimization",
    definition:
      "Hidden RGB, representation or metadata may change while the visible appearance is preserved. This is not archival byte preservation.",
  },
  visually_similar_lossy: {
    label: "Visually similar lossy compression",
    definition:
      "Controlled by codec parameters and measured comparisons. Perceptual scores are guidance for these settings and this image, not a universal guarantee.",
  },
};

/** Human-readable percentage for zoom values held as a fraction (1 = 100%). */
export function formatZoom(zoom: number): string {
  const pct = zoom * 100;
  return pct >= 100 ? `${Math.round(pct)}%` : `${pct.toFixed(pct < 10 ? 1 : 0)}%`;
}

/** Physical print size for a pixel size at a density, used by the geometry readout. */
export function printSize(
  pixels: number,
  perInch: number,
  unit: "inch" | "mm" | "cm",
): { value: number; label: string } {
  const inches = perInch > 0 ? pixels / perInch : 0;
  switch (unit) {
    case "inch":
      return { value: inches, label: `${inches.toFixed(2)} in` };
    case "mm":
      return { value: inches * 25.4, label: `${(inches * 25.4).toFixed(1)} mm` };
    case "cm":
      return { value: inches * 2.54, label: `${(inches * 2.54).toFixed(2)} cm` };
  }
}
