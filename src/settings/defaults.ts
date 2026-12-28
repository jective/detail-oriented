/**
 * Default settings.
 *
 * Numeric defaults mirror the engine defaults documented in the `do-types` doc comments
 * (see `src/bindings/params.ts`). Where the capability registry reports a probed
 * `NumericRange.default` for a parameter, the settings panel prefers that value — these
 * constants are the fallback used before the registry has been read, and they are the
 * value `reset section` restores when the registry has no opinion.
 */
import type { EncodeParams, PaletteQuantization } from "../bindings/params";
import type { Format } from "../bindings/format";
import type { ExportSettings } from "../bindings/settings";
import type { OutputSettings } from "../bindings/output";

/** Destination formats the settings panel can build parameters for. */
export const ENCODE_FORMATS = [
  "jpeg",
  "png",
  "apng",
  "webp",
  "avif",
  "jxl",
  "tiff",
  "heif",
  "gif",
  "bmp",
  "ico",
  "qoi",
  "pnm",
] as const satisfies readonly Format[];

export type EncodeFormat = (typeof ENCODE_FORMATS)[number];

export function isEncodeFormat(value: string): value is EncodeFormat {
  return (ENCODE_FORMATS as readonly string[]).includes(value);
}

export const DEFAULT_PALETTE: PaletteQuantization = {
  max_colors: 256,
  quality_min: 0,
  quality_max: 100,
  speed: 4,
  dithering: 1,
  posterize_bits: 0,
  last_index_transparent: false,
};

/** Default parameters for one destination format. */
export function defaultEncodeParams(format: EncodeFormat): EncodeParams {
  switch (format) {
    case "jpeg":
      return {
        format: "jpeg",
        engine: "mozjpeg",
        quality: { kind: "quality", value: 82 },
        chroma: "yuv420",
        grayscale: false,
        scan_script: "mozjpeg_optimized_scans",
        optimize_coding: true,
        mozjpeg: {
          trellis: true,
          trellis_dc: true,
          trellis_eob_opt: false,
          overshoot_deringing: true,
          quant_table: "ms_ssim_tuned",
          luma_quality: null,
          chroma_quality: null,
          smoothing: 0,
          restart_interval: 0,
          dc_scan_opt_mode: 1,
        },
        jpegli: { adaptive_quantization: true, xyb: false, std_quant: false, fixed_code: false },
        lossless_transform: null,
      };
    case "png":
      return {
        format: "png",
        level: 3,
        filters: [],
        deflate: { kind: "libdeflate", compression: 11 },
        interlace: false,
        reduce_representation: true,
        palette: null,
        transparent_pixels: "preserve",
        strip_safe_chunks: false,
        bit_depth: null,
      };
    case "apng":
      return {
        format: "apng",
        png: {
          level: 3,
          filters: [],
          deflate: { kind: "libdeflate", compression: 11 },
          interlace: false,
          reduce_representation: true,
          palette: null,
          transparent_pixels: "preserve",
          strip_safe_chunks: false,
          bit_depth: null,
        },
        loop_count: 0,
        separate_default_image: false,
      };
    case "webp":
      return {
        format: "webp",
        lossless: false,
        quality: 78,
        method: 4,
        preset: "default",
        lossless_preset: null,
        near_lossless: 100,
        exact: false,
        sharp_yuv: false,
        sns_strength: 50,
        filter_strength: 60,
        filter_sharpness: 0,
        strong_filter: true,
        autofilter: false,
        alpha_compression: true,
        alpha_filtering: 1,
        alpha_quality: 100,
        passes: 1,
        segments: 4,
        target_size: 0,
        anim_kmin: 3,
        anim_kmax: 5,
        anim_allow_mixed: false,
        anim_minimize_size: false,
      };
    case "avif":
      return {
        format: "avif",
        lossless: false,
        quality: 60,
        alpha_quality: 80,
        speed: 6,
        bit_depth: 8,
        chroma: "yuv420",
        range: "full",
        sharp_yuv: false,
        tile_rows_log2: 0,
        tile_cols_log2: 0,
        autotiling: true,
        jobs: 0,
        cicp: null,
        aom_tune: null,
      };
    case "jxl":
      return {
        format: "jxl",
        mode: "var_dct",
        distance: 1,
        effort: 7,
        decoding_speed: 0,
        progressive: false,
        alpha_distance: null,
        alpha_premultiplied: false,
        keep_original_colorspace: false,
        container: false,
        store_jpeg_metadata: false,
        photon_noise_iso: 0,
        bit_depth: null,
      };
    case "tiff":
      return {
        format: "tiff",
        compression: "deflate",
        predictor: "horizontal",
        quality: 90,
        level: 0,
        tiled: false,
        tile_size: 256,
        pyramid: false,
        bigtiff: false,
        bit_depth: null,
        premultiplied_alpha: false,
        pages: "preserve_all",
      };
    case "heif":
      return {
        format: "heif",
        codec: "av1",
        quality: 60,
        lossless: false,
        chroma: "yuv420",
        bit_depth: 8,
        preset: "medium",
        tune: null,
      };
    case "gif":
      return {
        format: "gif",
        palette: DEFAULT_PALETTE,
        bit_depth: 8,
        interlace: false,
        interframe_max_error: 0,
        interpalette_max_error: 0,
        reuse_palette: false,
        keep_duplicate_frames: false,
        alpha_threshold: 128,
      };
    case "bmp":
      return { format: "bmp", keep_alpha: true };
    case "ico":
      return { format: "ico", sizes: [16, 32, 48, 256], png_entries: true, kernel: "lanczos3" };
    case "qoi":
      return { format: "qoi", linear_flag: false };
    case "pnm":
      return { format: "pnm", ascii: false };
  }
}

export const DEFAULT_OUTPUT: OutputSettings = {
  location: { kind: "same_folder" },
  naming: { template: "{name}-optimized.{ext}" },
  collision: "rename",
  preserve_mtime: false,
};

/** Fresh `ExportSettings` for a destination format. */
export function defaultExportSettings(format: EncodeFormat = "jpeg"): ExportSettings {
  return {
    schema_version: 1,
    contract: "visually_similar_lossy",
    locks: { samples: false, alpha: true, metadata: false, geometry: true },
    encode: defaultEncodeParams(format),
    geometry: {
      orientation: "apply",
      crop: null,
      resize: { mode: "none" },
      kernel: "lanczos3",
      rounding: "nearest",
      density: { mode: "preserve" },
      allow_upscale: false,
      premultiply_for_filtering: true,
    },
    color: {
      icc: { action: "preserve" },
      untagged_rgb: "assume_srgb",
      untagged_cmyk: "require_user_profile",
      assumed_rgb_profile: null,
      assumed_cmyk_profile: null,
      signaling_conflict: "prefer_icc",
      malformed_profile: "treat_as_untagged",
      hdr: { mode: "preserve_or_fail" },
      linear_light_resampling: false,
    },
    metadata: { policy: { policy: "preserve_compatible" }, write_sidecar: false, preserve_mtime: false },
    preprocess: { denoise: { method: "off" }, sharpen: null },
    multi_image: { policy: "preserve_all", index: 0 },
    only_keep_smaller: false,
    flatten_rgb: null,
  };
}

/** Deep clone used by overrides, undo/redo snapshots and preset application. */
export function cloneSettings<T>(value: T): T {
  return structuredClone(value);
}
