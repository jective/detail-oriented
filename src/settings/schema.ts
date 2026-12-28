/**
 * Field schema for the codec accordions.
 *
 * One entry per field of each `EncodeParams` variant (`src/bindings/params.ts`), giving
 * the control type, the Basic/Advanced tier, the accordion group, and the interaction
 * predicate that decides when a field is inert (for example WebP's sharp-YUV control in
 * lossless mode). The panel renders these; it does not hard-code any control.
 *
 * Numeric bounds here are the documented fallbacks from `docs.ts`. The panel prefers the
 * probed `CapabilityRegistry.parameters[format][key].range` when the registry has one and
 * labels which source it used.
 */
import type { EncodeParams } from "../bindings/params";
import type { EncodeFormat } from "./defaults";

export type SelectOption = { value: string; label: string };

export type ControlSpec =
  | { kind: "slider"; min: number; max: number; step: number }
  | { kind: "number"; min: number; max: number; step: number }
  | { kind: "optional-number"; min: number; max: number; step: number; unsetLabel: string }
  | { kind: "toggle" }
  | { kind: "select"; options: SelectOption[] }
  | { kind: "select-optional"; options: SelectOption[]; unsetLabel: string }
  | { kind: "optional-bit-depth"; options: number[]; unsetLabel: string }
  | { kind: "png-filters" }
  | { kind: "ico-sizes" }
  | { kind: "cicp" }
  | { kind: "optional-group" };

export type FieldSpec = {
  /** Dotted path within the format's params object. */
  key: string;
  control: ControlSpec;
  tier: "basic" | "advanced";
  group: string;
  /** When false the control is rendered disabled with `inertReason`. */
  activeWhen?: (params: EncodeParams) => boolean;
  inertReason?: string;
};

export type FormatSchema = { groups: string[]; fields: FieldSpec[] };

const bool = { kind: "toggle" } as const;
const opt = (options: SelectOption[]): ControlSpec => ({ kind: "select", options });

const isJpeg = (p: EncodeParams): p is Extract<EncodeParams, { format: "jpeg" }> => p.format === "jpeg";
const isPng = (p: EncodeParams): p is Extract<EncodeParams, { format: "png" }> => p.format === "png";
const isApng = (p: EncodeParams): p is Extract<EncodeParams, { format: "apng" }> => p.format === "apng";
const isWebp = (p: EncodeParams): p is Extract<EncodeParams, { format: "webp" }> => p.format === "webp";
const isAvif = (p: EncodeParams): p is Extract<EncodeParams, { format: "avif" }> => p.format === "avif";
const isJxl = (p: EncodeParams): p is Extract<EncodeParams, { format: "jxl" }> => p.format === "jxl";
const isTiff = (p: EncodeParams): p is Extract<EncodeParams, { format: "tiff" }> => p.format === "tiff";
const isHeif = (p: EncodeParams): p is Extract<EncodeParams, { format: "heif" }> => p.format === "heif";

const CHROMA_JPEG = opt([
  { value: "yuv444", label: "4:4:4 (no chroma loss)" },
  { value: "yuv422", label: "4:2:2" },
  { value: "yuv420", label: "4:2:0" },
  { value: "yuv440", label: "4:4:0" },
]);

const CHROMA_AVIF = opt([
  { value: "yuv444", label: "4:4:4 (no chroma loss)" },
  { value: "yuv422", label: "4:2:2" },
  { value: "yuv420", label: "4:2:0" },
  { value: "yuv400", label: "4:0:0 (monochrome)" },
]);

const paletteFields = (prefix: string, group: string, tier: "basic" | "advanced"): FieldSpec[] => [
  { key: `${prefix}max_colors`, control: { kind: "slider", min: 2, max: 256, step: 1 }, tier, group },
  {
    key: `${prefix}quality_min`,
    control: { kind: "slider", min: 0, max: 100, step: 1 },
    tier: "advanced",
    group,
  },
  {
    key: `${prefix}quality_max`,
    control: { kind: "slider", min: 0, max: 100, step: 1 },
    tier: "advanced",
    group,
  },
  { key: `${prefix}speed`, control: { kind: "slider", min: 1, max: 10, step: 1 }, tier: "advanced", group },
  { key: `${prefix}dithering`, control: { kind: "slider", min: 0, max: 1, step: 0.05 }, tier, group },
  {
    key: `${prefix}posterize_bits`,
    control: { kind: "slider", min: 0, max: 4, step: 1 },
    tier: "advanced",
    group,
  },
  { key: `${prefix}last_index_transparent`, control: bool, tier: "advanced", group },
];

const pngFields = (prefix: string, paletteActive: (p: EncodeParams) => boolean): FieldSpec[] => [
  {
    key: `${prefix}level`,
    control: { kind: "slider", min: 0, max: 6, step: 1 },
    tier: "basic",
    group: "Optimisation",
  },
  { key: `${prefix}filters`, control: { kind: "png-filters" }, tier: "advanced", group: "Optimisation" },
  {
    key: `${prefix}deflate.kind`,
    control: opt([
      { value: "libdeflate", label: "libdeflate (fast)" },
      { value: "zopfli", label: "Zopfli (slow, smaller)" },
    ]),
    tier: "basic",
    group: "Deflate",
  },
  {
    key: `${prefix}deflate.compression`,
    control: { kind: "slider", min: 1, max: 12, step: 1 },
    tier: "basic",
    group: "Deflate",
    activeWhen: (p) => {
      const png = isApng(p) ? p.png : isPng(p) ? p : null;
      return png?.deflate.kind === "libdeflate";
    },
    inertReason: "Applies to the libdeflate backend only.",
  },
  {
    key: `${prefix}deflate.iterations`,
    control: { kind: "slider", min: 1, max: 255, step: 1 },
    tier: "basic",
    group: "Deflate",
    activeWhen: (p) => {
      const png = isApng(p) ? p.png : isPng(p) ? p : null;
      return png?.deflate.kind === "zopfli";
    },
    inertReason: "Applies to the Zopfli backend only.",
  },
  { key: `${prefix}interlace`, control: bool, tier: "advanced", group: "Optimisation" },
  { key: `${prefix}reduce_representation`, control: bool, tier: "basic", group: "Representation" },
  {
    key: `${prefix}bit_depth`,
    control: { kind: "optional-bit-depth", options: [8, 16], unsetLabel: "Keep source precision" },
    tier: "advanced",
    group: "Representation",
  },
  {
    key: `${prefix}transparent_pixels`,
    control: opt([
      { value: "preserve", label: "Preserve RGB under transparency" },
      { value: "allow_alter", label: "Allow alteration of invisible RGB" },
    ]),
    tier: "advanced",
    group: "Representation",
  },
  { key: `${prefix}strip_safe_chunks`, control: bool, tier: "advanced", group: "Representation" },
  {
    key: `${prefix}palette`,
    control: { kind: "optional-group" },
    tier: "advanced",
    group: "Palette (lossy)",
  },
  ...paletteFields(`${prefix}palette.`, "Palette (lossy)", "advanced").map((f) => ({
    ...f,
    activeWhen: paletteActive,
    inertReason: "Enable lossy palette conversion first.",
  })),
];

const PNG_GROUPS = ["Optimisation", "Deflate", "Representation", "Palette (lossy)"];

export const FORMAT_SCHEMA: Record<EncodeFormat, FormatSchema> = {
  jpeg: {
    groups: ["Quality", "Chroma & colour", "Entropy coding", "MozJPEG", "Jpegli", "Lossless transform"],
    fields: [
      {
        key: "engine",
        control: opt([
          { value: "mozjpeg", label: "MozJPEG" },
          { value: "jpegli", label: "Jpegli" },
        ]),
        tier: "basic",
        group: "Quality",
      },
      {
        key: "quality.kind",
        control: opt([
          { value: "quality", label: "Quality value" },
          { value: "distance", label: "Butteraugli distance" },
        ]),
        tier: "advanced",
        group: "Quality",
      },
      {
        key: "quality.value",
        control: { kind: "slider", min: 1, max: 100, step: 1 },
        tier: "basic",
        group: "Quality",
      },
      { key: "chroma", control: CHROMA_JPEG, tier: "basic", group: "Chroma & colour" },
      { key: "grayscale", control: bool, tier: "basic", group: "Chroma & colour" },
      {
        key: "scan_script",
        control: opt([
          { value: "baseline", label: "Baseline (sequential)" },
          { value: "simple_progressive", label: "Simple progressive" },
          { value: "mozjpeg_optimized_scans", label: "MozJPEG optimised scans" },
        ]),
        tier: "basic",
        group: "Entropy coding",
      },
      { key: "optimize_coding", control: bool, tier: "advanced", group: "Entropy coding" },
      { key: "mozjpeg.trellis", control: bool, tier: "advanced", group: "MozJPEG" },
      {
        key: "mozjpeg.trellis_dc",
        control: bool,
        tier: "advanced",
        group: "MozJPEG",
        activeWhen: (p) => isJpeg(p) && p.mozjpeg.trellis,
        inertReason: "Requires AC trellis quantisation.",
      },
      {
        key: "mozjpeg.trellis_eob_opt",
        control: bool,
        tier: "advanced",
        group: "MozJPEG",
        activeWhen: (p) => isJpeg(p) && p.mozjpeg.trellis,
        inertReason: "Requires AC trellis quantisation.",
      },
      { key: "mozjpeg.overshoot_deringing", control: bool, tier: "advanced", group: "MozJPEG" },
      {
        key: "mozjpeg.quant_table",
        control: opt([
          { value: "annex_k", label: "Annex K (JPEG standard)" },
          { value: "flat", label: "Flat" },
          { value: "ms_ssim_tuned", label: "MS-SSIM tuned" },
          { value: "image_magick", label: "ImageMagick" },
          { value: "psnr_hvs_tuned", label: "PSNR-HVS tuned" },
          { value: "klein1992", label: "Klein 1992" },
          { value: "watson1997", label: "Watson 1997" },
          { value: "ahumada1993", label: "Ahumada 1993" },
          { value: "peterson1993", label: "Peterson 1993" },
        ]),
        tier: "advanced",
        group: "MozJPEG",
      },
      {
        key: "mozjpeg.luma_quality",
        control: { kind: "optional-number", min: 1, max: 100, step: 1, unsetLabel: "Follow main quality" },
        tier: "advanced",
        group: "MozJPEG",
        activeWhen: (p) => isJpeg(p) && !p.grayscale,
        inertReason: "Grayscale output has no separate chroma quality.",
      },
      {
        key: "mozjpeg.chroma_quality",
        control: { kind: "optional-number", min: 1, max: 100, step: 1, unsetLabel: "Follow main quality" },
        tier: "advanced",
        group: "MozJPEG",
        activeWhen: (p) => isJpeg(p) && !p.grayscale,
        inertReason: "Grayscale output has no chroma planes.",
      },
      {
        key: "mozjpeg.smoothing",
        control: { kind: "slider", min: 0, max: 100, step: 1 },
        tier: "advanced",
        group: "MozJPEG",
      },
      {
        key: "mozjpeg.restart_interval",
        control: { kind: "number", min: 0, max: 65535, step: 1 },
        tier: "advanced",
        group: "MozJPEG",
      },
      {
        key: "mozjpeg.dc_scan_opt_mode",
        control: { kind: "slider", min: 0, max: 2, step: 1 },
        tier: "advanced",
        group: "MozJPEG",
        activeWhen: (p) => isJpeg(p) && p.scan_script !== "baseline",
        inertReason: "Only meaningful with a progressive scan script.",
      },
      { key: "jpegli.adaptive_quantization", control: bool, tier: "advanced", group: "Jpegli" },
      { key: "jpegli.xyb", control: bool, tier: "advanced", group: "Jpegli" },
      { key: "jpegli.std_quant", control: bool, tier: "advanced", group: "Jpegli" },
      { key: "jpegli.fixed_code", control: bool, tier: "advanced", group: "Jpegli" },
      {
        key: "lossless_transform",
        control: { kind: "optional-group" },
        tier: "advanced",
        group: "Lossless transform",
      },
      ...(
        [
          { key: "lossless_transform.optimize_coding", control: bool },
          { key: "lossless_transform.progressive", control: bool },
          {
            key: "lossless_transform.rotate",
            control: opt([
              { value: "0", label: "0°" },
              { value: "90", label: "90°" },
              { value: "180", label: "180°" },
              { value: "270", label: "270°" },
            ]),
          },
          { key: "lossless_transform.flip_h", control: bool },
          { key: "lossless_transform.flip_v", control: bool },
          { key: "lossless_transform.trim", control: bool },
          { key: "lossless_transform.strip_markers", control: bool },
        ] as Array<{ key: string; control: ControlSpec }>
      ).map((f): FieldSpec => ({
        ...f,
        tier: "advanced",
        group: "Lossless transform",
        activeWhen: (p) => isJpeg(p) && p.lossless_transform !== null,
        inertReason: "Enable the lossless transform path first.",
      })),
    ],
  },

  png: {
    groups: PNG_GROUPS,
    fields: pngFields("", (p) => isPng(p) && p.palette !== null),
  },

  apng: {
    groups: [...PNG_GROUPS, "Animation"],
    fields: [
      ...pngFields("png.", (p) => isApng(p) && p.png.palette !== null),
      {
        key: "loop_count",
        control: { kind: "number", min: 0, max: 65535, step: 1 },
        tier: "basic",
        group: "Animation",
      },
      { key: "separate_default_image", control: bool, tier: "advanced", group: "Animation" },
    ],
  },

  webp: {
    groups: ["Mode & quality", "Lossy tuning", "Alpha", "Animation"],
    fields: [
      { key: "lossless", control: bool, tier: "basic", group: "Mode & quality" },
      {
        key: "quality",
        control: { kind: "slider", min: 0, max: 100, step: 1 },
        tier: "basic",
        group: "Mode & quality",
      },
      {
        key: "method",
        control: { kind: "slider", min: 0, max: 6, step: 1 },
        tier: "basic",
        group: "Mode & quality",
      },
      {
        key: "preset",
        control: opt([
          { value: "default", label: "Default" },
          { value: "picture", label: "Picture (indoor portrait)" },
          { value: "photo", label: "Photo (outdoor)" },
          { value: "drawing", label: "Drawing (line art)" },
          { value: "icon", label: "Icon (small, colourful)" },
          { value: "text", label: "Text" },
        ]),
        tier: "advanced",
        group: "Mode & quality",
      },
      {
        key: "lossless_preset",
        control: { kind: "optional-number", min: 0, max: 9, step: 1, unsetLabel: "Not used" },
        tier: "advanced",
        group: "Mode & quality",
        activeWhen: (p) => isWebp(p) && p.lossless,
        inertReason: "Lossless mode only.",
      },
      {
        key: "near_lossless",
        control: { kind: "slider", min: 0, max: 100, step: 1 },
        tier: "advanced",
        group: "Mode & quality",
        activeWhen: (p) => isWebp(p) && p.lossless,
        inertReason: "Lossless mode only.",
      },
      { key: "exact", control: bool, tier: "advanced", group: "Mode & quality" },
      {
        key: "sharp_yuv",
        control: bool,
        tier: "advanced",
        group: "Lossy tuning",
        activeWhen: (p) => isWebp(p) && !p.lossless,
        inertReason: "The lossless path has no chroma conversion.",
      },
      {
        key: "sns_strength",
        control: { kind: "slider", min: 0, max: 100, step: 1 },
        tier: "advanced",
        group: "Lossy tuning",
        activeWhen: (p) => isWebp(p) && !p.lossless,
        inertReason: "Lossy mode only.",
      },
      {
        key: "filter_strength",
        control: { kind: "slider", min: 0, max: 100, step: 1 },
        tier: "advanced",
        group: "Lossy tuning",
        activeWhen: (p) => isWebp(p) && !p.lossless && !p.autofilter,
        inertReason: "Auto-filter is choosing the strength.",
      },
      {
        key: "filter_sharpness",
        control: { kind: "slider", min: 0, max: 7, step: 1 },
        tier: "advanced",
        group: "Lossy tuning",
        activeWhen: (p) => isWebp(p) && !p.lossless,
        inertReason: "Lossy mode only.",
      },
      {
        key: "strong_filter",
        control: bool,
        tier: "advanced",
        group: "Lossy tuning",
        activeWhen: (p) => isWebp(p) && !p.lossless,
        inertReason: "Lossy mode only.",
      },
      {
        key: "autofilter",
        control: bool,
        tier: "advanced",
        group: "Lossy tuning",
        activeWhen: (p) => isWebp(p) && !p.lossless,
        inertReason: "Lossy mode only.",
      },
      {
        key: "segments",
        control: { kind: "slider", min: 1, max: 4, step: 1 },
        tier: "advanced",
        group: "Lossy tuning",
        activeWhen: (p) => isWebp(p) && !p.lossless,
        inertReason: "Lossy mode only.",
      },
      {
        key: "passes",
        control: { kind: "slider", min: 1, max: 10, step: 1 },
        tier: "advanced",
        group: "Lossy tuning",
      },
      {
        key: "target_size",
        control: { kind: "number", min: 0, max: 100_000_000, step: 1024 },
        tier: "advanced",
        group: "Lossy tuning",
      },
      { key: "alpha_compression", control: bool, tier: "advanced", group: "Alpha" },
      {
        key: "alpha_filtering",
        control: { kind: "slider", min: 0, max: 2, step: 1 },
        tier: "advanced",
        group: "Alpha",
      },
      {
        key: "alpha_quality",
        control: { kind: "slider", min: 0, max: 100, step: 1 },
        tier: "advanced",
        group: "Alpha",
      },
      {
        key: "anim_kmin",
        control: { kind: "number", min: 0, max: 300, step: 1 },
        tier: "advanced",
        group: "Animation",
      },
      {
        key: "anim_kmax",
        control: { kind: "number", min: 0, max: 300, step: 1 },
        tier: "advanced",
        group: "Animation",
      },
      { key: "anim_allow_mixed", control: bool, tier: "advanced", group: "Animation" },
      { key: "anim_minimize_size", control: bool, tier: "advanced", group: "Animation" },
    ],
  },

  avif: {
    groups: ["Quality", "Pixel format", "Speed & tiling", "Colour signalling"],
    fields: [
      { key: "lossless", control: bool, tier: "basic", group: "Quality" },
      {
        key: "quality",
        control: { kind: "slider", min: 0, max: 100, step: 1 },
        tier: "basic",
        group: "Quality",
        activeWhen: (p) => isAvif(p) && !p.lossless,
        inertReason: "Lossless mode fixes the quantiser at 0.",
      },
      {
        key: "alpha_quality",
        control: { kind: "slider", min: 0, max: 100, step: 1 },
        tier: "basic",
        group: "Quality",
        activeWhen: (p) => isAvif(p) && !p.lossless,
        inertReason: "Lossless mode fixes the alpha quantiser at 0.",
      },
      {
        key: "bit_depth",
        control: opt([
          { value: "8", label: "8-bit" },
          { value: "10", label: "10-bit" },
          { value: "12", label: "12-bit" },
        ]),
        tier: "basic",
        group: "Pixel format",
      },
      {
        key: "chroma",
        control: CHROMA_AVIF,
        tier: "basic",
        group: "Pixel format",
        activeWhen: (p) => isAvif(p) && !p.lossless,
        inertReason: "Lossless mode requires 4:4:4.",
      },
      {
        key: "range",
        control: opt([
          { value: "full", label: "Full range" },
          { value: "limited", label: "Limited (studio) range" },
        ]),
        tier: "advanced",
        group: "Pixel format",
        activeWhen: (p) => isAvif(p) && !p.lossless,
        inertReason: "Lossless mode requires full range.",
      },
      {
        key: "sharp_yuv",
        control: bool,
        tier: "advanced",
        group: "Pixel format",
        activeWhen: (p) => isAvif(p) && p.chroma !== "yuv444",
        inertReason: "No chroma downsampling at 4:4:4.",
      },
      {
        key: "speed",
        control: { kind: "slider", min: 0, max: 10, step: 1 },
        tier: "basic",
        group: "Speed & tiling",
      },
      { key: "autotiling", control: bool, tier: "advanced", group: "Speed & tiling" },
      {
        key: "tile_rows_log2",
        control: { kind: "slider", min: 0, max: 6, step: 1 },
        tier: "advanced",
        group: "Speed & tiling",
        activeWhen: (p) => isAvif(p) && !p.autotiling,
        inertReason: "Auto-tiling is choosing the grid.",
      },
      {
        key: "tile_cols_log2",
        control: { kind: "slider", min: 0, max: 6, step: 1 },
        tier: "advanced",
        group: "Speed & tiling",
        activeWhen: (p) => isAvif(p) && !p.autotiling,
        inertReason: "Auto-tiling is choosing the grid.",
      },
      {
        key: "jobs",
        control: { kind: "number", min: 0, max: 128, step: 1 },
        tier: "advanced",
        group: "Speed & tiling",
      },
      { key: "cicp", control: { kind: "cicp" }, tier: "advanced", group: "Colour signalling" },
      {
        key: "aom_tune",
        control: {
          kind: "select-optional",
          options: [
            { value: "ssim", label: "SSIM" },
            { value: "psnr", label: "PSNR" },
          ],
          unsetLabel: "aom default",
        },
        tier: "advanced",
        group: "Colour signalling",
      },
    ],
  },

  jxl: {
    groups: ["Mode & distance", "Effort", "Alpha & colour", "Container & reconstruction", "Noise"],
    fields: [
      {
        key: "mode",
        control: opt([
          { value: "var_dct", label: "VarDCT (lossy)" },
          { value: "lossless", label: "Lossless (Modular)" },
          { value: "modular_lossy", label: "Modular lossy" },
          { value: "jpeg_reconstruction", label: "JPEG reconstruction" },
        ]),
        tier: "basic",
        group: "Mode & distance",
      },
      {
        key: "distance",
        control: { kind: "slider", min: 0, max: 25, step: 0.1 },
        tier: "basic",
        group: "Mode & distance",
        activeWhen: (p) => isJxl(p) && p.mode !== "lossless" && p.mode !== "jpeg_reconstruction",
        inertReason: "Distance does not apply to lossless or JPEG reconstruction modes.",
      },
      {
        key: "effort",
        control: { kind: "slider", min: 1, max: 10, step: 1 },
        tier: "basic",
        group: "Effort",
      },
      {
        key: "decoding_speed",
        control: { kind: "slider", min: 0, max: 4, step: 1 },
        tier: "advanced",
        group: "Effort",
      },
      {
        key: "progressive",
        control: bool,
        tier: "advanced",
        group: "Effort",
        activeWhen: (p) => isJxl(p) && p.mode !== "jpeg_reconstruction",
        inertReason: "JPEG reconstruction preserves the original scan order.",
      },
      {
        key: "alpha_distance",
        control: {
          kind: "optional-number",
          min: 0,
          max: 25,
          step: 0.1,
          unsetLabel: "Same as colour distance",
        },
        tier: "advanced",
        group: "Alpha & colour",
      },
      { key: "alpha_premultiplied", control: bool, tier: "advanced", group: "Alpha & colour" },
      {
        key: "keep_original_colorspace",
        control: bool,
        tier: "advanced",
        group: "Alpha & colour",
        activeWhen: (p) => isJxl(p) && p.mode !== "lossless",
        inertReason: "Lossless mode always keeps the original colour space.",
      },
      {
        key: "bit_depth",
        control: { kind: "optional-bit-depth", options: [8, 16, 32], unsetLabel: "Keep source precision" },
        tier: "advanced",
        group: "Alpha & colour",
      },
      { key: "container", control: bool, tier: "advanced", group: "Container & reconstruction" },
      {
        key: "store_jpeg_metadata",
        control: bool,
        tier: "advanced",
        group: "Container & reconstruction",
        activeWhen: (p) => isJxl(p) && p.mode === "jpeg_reconstruction",
        inertReason: "Only applies in JPEG reconstruction mode.",
      },
      {
        key: "photon_noise_iso",
        control: { kind: "number", min: 0, max: 6400, step: 50 },
        tier: "advanced",
        group: "Noise",
        activeWhen: (p) => isJxl(p) && p.mode !== "lossless",
        inertReason: "Synthetic noise is incompatible with lossless coding.",
      },
    ],
  },

  tiff: {
    groups: ["Compression", "Layout", "Precision & alpha", "Pages"],
    fields: [
      {
        key: "compression",
        control: opt([
          { value: "none", label: "None (uncompressed)" },
          { value: "lzw", label: "LZW (lossless)" },
          { value: "deflate", label: "Deflate (lossless)" },
          { value: "pack_bits", label: "PackBits (lossless)" },
          { value: "zstd", label: "ZSTD (lossless)" },
          { value: "jpeg", label: "JPEG (lossy)" },
          { value: "webp", label: "WebP (lossy)" },
          { value: "ccitt_fax4", label: "CCITT Group 4 (bilevel only)" },
        ]),
        tier: "basic",
        group: "Compression",
      },
      {
        key: "predictor",
        control: opt([
          { value: "none", label: "None" },
          { value: "horizontal", label: "Horizontal differencing" },
          { value: "float", label: "Floating-point differencing" },
        ]),
        tier: "advanced",
        group: "Compression",
        activeWhen: (p) => isTiff(p) && ["lzw", "deflate", "zstd"].includes(p.compression),
        inertReason: "Predictors apply to LZW, Deflate and ZSTD only.",
      },
      {
        key: "quality",
        control: { kind: "slider", min: 1, max: 100, step: 1 },
        tier: "basic",
        group: "Compression",
        activeWhen: (p) => isTiff(p) && (p.compression === "jpeg" || p.compression === "webp"),
        inertReason: "Only the lossy compression schemes use a quality value.",
      },
      {
        key: "level",
        control: { kind: "number", min: 0, max: 22, step: 1 },
        tier: "advanced",
        group: "Compression",
        activeWhen: (p) => isTiff(p) && (p.compression === "deflate" || p.compression === "zstd"),
        inertReason: "Only Deflate and ZSTD take a level.",
      },
      { key: "tiled", control: bool, tier: "advanced", group: "Layout" },
      {
        key: "tile_size",
        control: { kind: "number", min: 16, max: 1024, step: 16 },
        tier: "advanced",
        group: "Layout",
        activeWhen: (p) => isTiff(p) && p.tiled,
        inertReason: "Tiled layout only.",
      },
      {
        key: "pyramid",
        control: bool,
        tier: "advanced",
        group: "Layout",
        activeWhen: (p) => isTiff(p) && p.tiled,
        inertReason: "Pyramids require the tiled layout.",
      },
      { key: "bigtiff", control: bool, tier: "advanced", group: "Layout" },
      {
        key: "bit_depth",
        control: {
          kind: "optional-bit-depth",
          options: [1, 2, 4, 8, 16],
          unsetLabel: "Keep source precision",
        },
        tier: "advanced",
        group: "Precision & alpha",
      },
      { key: "premultiplied_alpha", control: bool, tier: "advanced", group: "Precision & alpha" },
      {
        key: "pages",
        control: opt([
          { value: "preserve_all", label: "Preserve all pages" },
          { value: "select_index", label: "Select one page" },
          { value: "separate_files", label: "Write separate files" },
        ]),
        tier: "basic",
        group: "Pages",
      },
    ],
  },

  heif: {
    groups: ["Coding", "Quality", "Pixel format", "Encoder tuning"],
    fields: [
      {
        key: "codec",
        control: opt([
          { value: "av1", label: "AV1 image coding" },
          { value: "hevc", label: "HEVC image coding" },
        ]),
        tier: "basic",
        group: "Coding",
      },
      { key: "lossless", control: bool, tier: "basic", group: "Quality" },
      {
        key: "quality",
        control: { kind: "slider", min: 0, max: 100, step: 1 },
        tier: "basic",
        group: "Quality",
        activeWhen: (p) => isHeif(p) && !p.lossless,
        inertReason: "Lossless mode ignores the quality value.",
      },
      {
        key: "chroma",
        control: CHROMA_AVIF,
        tier: "basic",
        group: "Pixel format",
        activeWhen: (p) => isHeif(p) && !p.lossless,
        inertReason: "Lossless requires 4:4:4.",
      },
      {
        key: "bit_depth",
        control: opt([
          { value: "8", label: "8-bit" },
          { value: "10", label: "10-bit" },
          { value: "12", label: "12-bit" },
        ]),
        tier: "advanced",
        group: "Pixel format",
      },
      {
        key: "preset",
        control: opt([
          { value: "ultrafast", label: "ultrafast" },
          { value: "superfast", label: "superfast" },
          { value: "veryfast", label: "veryfast" },
          { value: "faster", label: "faster" },
          { value: "fast", label: "fast" },
          { value: "medium", label: "medium" },
          { value: "slow", label: "slow" },
          { value: "slower", label: "slower" },
          { value: "veryslow", label: "veryslow" },
          { value: "placebo", label: "placebo" },
        ]),
        tier: "advanced",
        group: "Encoder tuning",
      },
      {
        key: "tune",
        control: {
          kind: "select-optional",
          options: [
            { value: "psnr", label: "psnr" },
            { value: "ssim", label: "ssim" },
            { value: "grain", label: "grain" },
            { value: "fastdecode", label: "fastdecode" },
          ],
          unsetLabel: "Encoder default",
        },
        tier: "advanced",
        group: "Encoder tuning",
      },
    ],
  },

  gif: {
    groups: ["Palette", "Frames", "Transparency"],
    fields: [
      ...paletteFields("palette.", "Palette", "basic"),
      {
        key: "bit_depth",
        control: { kind: "slider", min: 1, max: 8, step: 1 },
        tier: "basic",
        group: "Palette",
      },
      { key: "reuse_palette", control: bool, tier: "advanced", group: "Palette" },
      { key: "interlace", control: bool, tier: "advanced", group: "Frames" },
      {
        key: "interframe_max_error",
        control: { kind: "slider", min: 0, max: 32, step: 1 },
        tier: "advanced",
        group: "Frames",
      },
      {
        key: "interpalette_max_error",
        control: { kind: "slider", min: 0, max: 256, step: 1 },
        tier: "advanced",
        group: "Frames",
      },
      { key: "keep_duplicate_frames", control: bool, tier: "advanced", group: "Frames" },
      {
        key: "alpha_threshold",
        control: { kind: "slider", min: 0, max: 255, step: 1 },
        tier: "basic",
        group: "Transparency",
      },
    ],
  },

  bmp: {
    groups: ["Pixel format"],
    fields: [{ key: "keep_alpha", control: bool, tier: "basic", group: "Pixel format" }],
  },

  ico: {
    groups: ["Entries"],
    fields: [
      { key: "sizes", control: { kind: "ico-sizes" }, tier: "basic", group: "Entries" },
      { key: "png_entries", control: bool, tier: "basic", group: "Entries" },
      {
        key: "kernel",
        control: opt([
          { value: "nearest", label: "Nearest neighbour" },
          { value: "box", label: "Box / area average" },
          { value: "bilinear", label: "Bilinear" },
          { value: "catmull_rom", label: "Catmull-Rom" },
          { value: "mitchell_netravali", label: "Mitchell-Netravali" },
          { value: "lanczos2", label: "Lanczos 2" },
          { value: "lanczos3", label: "Lanczos 3" },
        ]),
        tier: "basic",
        group: "Entries",
      },
    ],
  },

  qoi: {
    groups: ["Header"],
    fields: [{ key: "linear_flag", control: bool, tier: "advanced", group: "Header" }],
  },

  pnm: { groups: ["Variant"], fields: [{ key: "ascii", control: bool, tier: "basic", group: "Variant" }] },
};

/**
 * The dotted path, inside `EncodeParams`, of each format's single primary quality
 * parameter — the one Optimize-to-Target varies, and the one a format switch carries
 * across. `null` means the format has no such parameter, in which case a one-dimensional
 * search has nothing to vary and the UI says so rather than picking an arbitrary field.
 */
export const PRIMARY_QUALITY_KEY: Record<EncodeFormat, string | null> = {
  jpeg: "quality.value",
  png: "level",
  apng: "png.level",
  webp: "quality",
  avif: "quality",
  jxl: "distance",
  tiff: "quality",
  heif: "quality",
  gif: "palette.max_colors",
  bmp: null,
  ico: null,
  qoi: null,
  pnm: null,
};

/** Read a dotted path out of a params object. */
export function getAtPath(root: unknown, path: string): unknown {
  let cur: unknown = root;
  for (const segment of path.split(".")) {
    if (cur === null || cur === undefined || typeof cur !== "object") return undefined;
    cur = (cur as Record<string, unknown>)[segment];
  }
  return cur;
}

/** Structurally clone `root` with `path` set to `value`. Intermediate objects are cloned. */
export function setAtPath<T>(root: T, path: string, value: unknown): T {
  const segments = path.split(".");
  const clone = (node: unknown, depth: number): unknown => {
    const key = segments[depth];
    if (key === undefined) return value;
    if (node === null || node === undefined || typeof node !== "object") {
      return { [key]: clone(undefined, depth + 1) };
    }
    const copy: Record<string, unknown> = { ...(node as Record<string, unknown>) };
    copy[key] = clone(copy[key], depth + 1);
    return copy;
  };
  return clone(root, 0) as T;
}

/** Whether every field a schema declares also has a documentation entry (checked by test). */
export function schemaFor(format: EncodeFormat): FormatSchema {
  return FORMAT_SCHEMA[format];
}
