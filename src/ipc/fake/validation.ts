/**
 * Change-summary and lock-conflict derivation for the FakeIpc test double.
 *
 * The real `validate_settings` lives in Rust (Workstream C/B) and is authoritative. This
 * is a test double that derives a plausible summary from the settings so the UI's change
 * summary, contract downgrade notes and lock conflict messages can be developed and
 * tested. It is only reachable through FakeIpc.
 */
import type { ImageInfo } from "../../bindings/inspect";
import type { ChangeEntry, ChangeSummary, ExportSettings, LossContract } from "../../bindings/settings";
import type { DoError } from "../../bindings/error";
import { KERNEL_LABELS } from "../../settings/section-docs";
import { formatLabel } from "../../lib/format";

type Draft = { entries: ChangeEntry[]; errors: DoError[]; warnings: string[] };

function err(code: DoError["code"], message: string, suggestion?: string): DoError {
  return { code, message, detail: null, suggestion: suggestion ?? null };
}

function chromaLabel(value: string): string {
  switch (value) {
    case "yuv444":
      return "4:4:4";
    case "yuv422":
      return "4:2:2";
    case "yuv420":
      return "4:2:0";
    case "yuv440":
      return "4:4:0";
    case "yuv400":
      return "4:0:0 (monochrome)";
    default:
      return value;
  }
}

/** Target pixel dimensions for a resize mode, or null when nothing changes. */
export function resolveResize(
  settings: ExportSettings,
  info: ImageInfo | undefined,
): { width: number; height: number } | null {
  if (!info) return null;
  const w = info.width;
  const h = info.height;
  const r = settings.geometry.resize;
  const round = (v: number): number =>
    settings.geometry.rounding === "floor"
      ? Math.floor(v)
      : settings.geometry.rounding === "ceil"
        ? Math.ceil(v)
        : Math.round(v);
  const clamp = (tw: number, th: number): { width: number; height: number } => {
    if (!settings.geometry.allow_upscale && (tw > w || th > h)) {
      const scale = Math.min(w / tw, h / th, 1);
      return { width: Math.max(1, round(tw * scale)), height: Math.max(1, round(th * scale)) };
    }
    return { width: Math.max(1, tw), height: Math.max(1, th) };
  };
  switch (r.mode) {
    case "none":
      return null;
    case "percent":
      return clamp(round((w * r.percent) / 100), round((h * r.percent) / 100));
    case "long_edge": {
      const scale = r.pixels / Math.max(w, h);
      return clamp(round(w * scale), round(h * scale));
    }
    case "short_edge": {
      const scale = r.pixels / Math.min(w, h);
      return clamp(round(w * scale), round(h * scale));
    }
    case "fit_within": {
      const scale = Math.min(r.width / w, r.height / h);
      return clamp(round(w * scale), round(h * scale));
    }
    case "fill_and_crop":
      return clamp(r.width, r.height);
    case "absolute": {
      const tw = r.width ?? (r.aspect_lock && r.height ? round((w / h) * r.height) : w);
      const th = r.height ?? (r.aspect_lock && r.width ? round((h / w) * r.width) : h);
      return clamp(tw, th);
    }
    case "physical": {
      const inches =
        r.unit === "inch"
          ? { w: r.width, h: r.height }
          : r.unit === "cm"
            ? { w: r.width / 2.54, h: r.height / 2.54 }
            : { w: r.width / 25.4, h: r.height / 25.4 };
      return clamp(round(inches.w * r.ppi), round(inches.h * r.ppi));
    }
  }
}

/** Derive the change summary, errors and warnings for one item. */
export function deriveValidation(
  settings: ExportSettings,
  info: ImageInfo | undefined,
): { changes: ChangeSummary; errors: DoError[]; warnings: string[] } {
  const draft: Draft = { entries: [], errors: [], warnings: [] };
  const add = (category: ChangeEntry["category"], summary: string, lossy: boolean): void => {
    draft.entries.push({ category, summary, lossy });
  };

  const target = resolveResize(settings, info);
  if (target && info) {
    add(
      "geometry",
      `${info.width} × ${info.height} → ${target.width} × ${target.height} (${KERNEL_LABELS[settings.geometry.kernel]})`,
      true,
    );
  }
  if (settings.geometry.crop) {
    const c = settings.geometry.crop;
    add(
      "geometry",
      `Crop to ${c.width} × ${c.height} at (${c.x}, ${c.y}) — content outside is discarded`,
      true,
    );
  }
  if (settings.geometry.density.mode === "set") {
    const d = settings.geometry.density;
    add(
      "geometry",
      `Density set to ${d.x} × ${d.y} ${d.unit === "per_inch" ? "per inch" : d.unit} (metadata only; pixel dimensions unchanged)`,
      false,
    );
  } else if (settings.geometry.density.mode === "remove") {
    add("geometry", "Density metadata removed", false);
  }
  if (info && settings.geometry.orientation === "apply" && (info.orientation ?? 1) !== 1) {
    add(
      "geometry",
      `EXIF orientation ${String(info.orientation)} baked into the pixels and the tag reset to 1`,
      false,
    );
  }

  const encode = settings.encode;
  switch (encode.format) {
    case "jpeg": {
      if (encode.grayscale) add("chroma", "Colour removed: grayscale JPEG output", true);
      else if (encode.chroma !== "yuv444")
        add("chroma", `${chromaLabel(encode.chroma)} chroma subsampling`, true);
      if (encode.lossless_transform) {
        add(
          "quantization",
          "Lossless coefficient transform: retained DCT coefficients re-emitted without re-quantisation",
          false,
        );
        if (encode.lossless_transform.crop) {
          add(
            "geometry",
            "MCU-aligned crop: retained coefficients are exact but content outside the rectangle is discarded",
            true,
          );
        }
        if (encode.lossless_transform.trim) {
          add("geometry", "Partial MCU edges trimmed — edge pixels are discarded", true);
        }
      } else {
        const q = encode.quality;
        add(
          "quantization",
          q.kind === "quality"
            ? `${encode.engine === "jpegli" ? "Jpegli" : "MozJPEG"} quality ${String(q.value)} (lossy DCT quantisation; not lossless at any value)`
            : `Jpegli distance target ${q.value.toFixed(2)} (a target handed to the encoder, not a measured result)`,
          true,
        );
      }
      if (encode.mozjpeg.smoothing > 0 && encode.engine === "mozjpeg") {
        add("denoise", `Encoder input smoothing ${String(encode.mozjpeg.smoothing)}%`, true);
      }
      if (encode.mozjpeg.overshoot_deringing && encode.engine === "mozjpeg") {
        add("sharpening", "Overshoot deringing alters edge samples before the transform", true);
      }
      if (info && info.alpha !== "none") {
        add(
          "alpha",
          settings.flatten_rgb
            ? "Alpha flattened onto the selected background (JPEG has no alpha)"
            : "Alpha cannot be carried by JPEG",
          true,
        );
      }
      if (info && (info.precision === "int16" || info.precision === "float32")) {
        add("bit_depth", `${info.precision} source encoded as 8-bit JPEG`, true);
      }
      break;
    }
    case "png":
    case "apng": {
      const png = encode.format === "png" ? encode : encode.png;
      if (png.palette) {
        add(
          "palette",
          `Palette conversion to at most ${String(png.palette.max_colors)} colours (dithering ${png.palette.dithering.toFixed(2)})`,
          true,
        );
      } else {
        add(
          "quantization",
          `Lossless PNG: OxiPNG level ${String(png.level)}, ${png.deflate.kind === "zopfli" ? `Zopfli ${String(png.deflate.iterations)} iterations` : `libdeflate level ${String(png.deflate.compression)}`}`,
          false,
        );
      }
      if (png.transparent_pixels === "allow_alter") {
        add("alpha", "RGB under fully transparent pixels may be rewritten", true);
      }
      if (
        png.bit_depth !== null &&
        png.bit_depth !== undefined &&
        info &&
        info.precision === "int16" &&
        png.bit_depth === 8
      ) {
        add("bit_depth", "16-bit source written as 8-bit PNG", true);
      }
      break;
    }
    case "webp": {
      if (encode.lossless) {
        add("quantization", `Lossless WebP (VP8L), quality/effort ${String(encode.quality)}`, false);
        if (encode.near_lossless < 100)
          add(
            "quantization",
            `Near-lossless preprocessing level ${String(encode.near_lossless)} alters samples`,
            true,
          );
        if (!encode.exact)
          add("alpha", "RGB under fully transparent pixels may be rewritten (`exact` is off)", true);
      } else {
        add(
          "quantization",
          `Lossy WebP quality ${String(encode.quality)}, method ${String(encode.method)}`,
          true,
        );
        add("chroma", "4:2:0 chroma (lossy WebP has no other option)", true);
      }
      if (encode.alpha_quality < 100)
        add("alpha", `Alpha compressed lossily at quality ${String(encode.alpha_quality)}`, true);
      break;
    }
    case "avif": {
      if (encode.lossless) {
        add(
          "quantization",
          "AVIF lossless: quantiser 0, 4:4:4, identity matrix, full range — verified end to end",
          false,
        );
      } else {
        add("quantization", `AVIF quality ${String(encode.quality)} at speed ${String(encode.speed)}`, true);
        if (encode.chroma !== "yuv444") add("chroma", `${chromaLabel(encode.chroma)} chroma`, true);
      }
      if (encode.alpha_quality < 100 && !encode.lossless)
        add("alpha", `Alpha quality ${String(encode.alpha_quality)}`, true);
      if (info && info.precision === "int16" && encode.bit_depth < 12) {
        add("bit_depth", `16-bit source written at ${String(encode.bit_depth)}-bit`, true);
      }
      if (info?.hdr_signaled && encode.bit_depth < 10) {
        add("gamut", "HDR source encoded at 8-bit: HDR signalling cannot be preserved", true);
      }
      break;
    }
    case "jxl": {
      switch (encode.mode) {
        case "lossless":
          add("quantization", "JPEG XL Modular lossless — samples preserved exactly", false);
          break;
        case "jpeg_reconstruction":
          add(
            "quantization",
            "JPEG XL reversible JPEG storage — the original JPEG byte stream is reconstructed and its digest verified",
            false,
          );
          break;
        default:
          add(
            "quantization",
            `JPEG XL ${encode.mode === "var_dct" ? "VarDCT" : "Modular lossy"} at distance ${encode.distance.toFixed(2)}, effort ${String(encode.effort)}`,
            true,
          );
      }
      if (encode.photon_noise_iso > 0)
        add(
          "denoise",
          `Synthetic photon noise at ISO ${String(encode.photon_noise_iso)} replaces real noise`,
          true,
        );
      if (!encode.keep_original_colorspace && encode.mode !== "lossless")
        add("gamut", "Encoded in XYB rather than the source colour space", true);
      if (encode.alpha_premultiplied) add("alpha", "Alpha association changed to premultiplied", true);
      break;
    }
    case "tiff": {
      const lossy = encode.compression === "jpeg" || encode.compression === "webp";
      add(
        "quantization",
        lossy
          ? `TIFF with ${encode.compression.toUpperCase()} compression at quality ${String(encode.quality)}`
          : `TIFF ${encode.compression} (lossless)`,
        lossy,
      );
      if (encode.premultiplied_alpha) add("alpha", "Alpha stored premultiplied (association changed)", true);
      if (encode.pyramid) add("geometry", "Pyramid levels added as resampled additional IFDs", false);
      if (encode.bit_depth !== null && encode.bit_depth !== undefined && info && encode.bit_depth < 8) {
        add("bit_depth", `Output reduced to ${String(encode.bit_depth)}-bit`, true);
      }
      break;
    }
    case "heif": {
      add(
        "quantization",
        encode.lossless
          ? "HEIF lossless (as reported by the encoder plugin)"
          : `HEIF ${encode.codec === "av1" ? "AV1" : "HEVC"} coding at quality ${String(encode.quality)}`,
        !encode.lossless,
      );
      if (encode.chroma !== "yuv444" && !encode.lossless)
        add("chroma", `${chromaLabel(encode.chroma)} chroma`, true);
      if (encode.codec === "hevc") {
        draft.errors.push(
          err(
            "unsupported_by_engine",
            "HEVC image coding is not available in this installation.",
            "Choose AV1 image coding, or see About › Codec Capabilities for why the HEVC plugin is missing.",
          ),
        );
      }
      break;
    }
    case "gif": {
      add(
        "palette",
        `Palette reduced to ${String(Math.min(encode.palette.max_colors, 2 ** encode.bit_depth))} colours`,
        true,
      );
      add(
        "alpha",
        `Alpha thresholded at ${String(encode.alpha_threshold)}: GIF transparency is one bit`,
        true,
      );
      if (encode.interframe_max_error > 0)
        add(
          "frames",
          `Inter-frame optimisation with error tolerance ${String(encode.interframe_max_error)} alters pixels between frames`,
          true,
        );
      break;
    }
    case "bmp":
      add("quantization", "Uncompressed BMP", false);
      if (!encode.keep_alpha && info && info.alpha !== "none")
        add("alpha", "Alpha flattened for 24-bit BMP output", true);
      break;
    case "ico":
      add(
        "geometry",
        encode.sizes.length > 0
          ? `Entries generated at ${encode.sizes.join(", ")} px`
          : "Source size kept as the only entry",
        encode.sizes.length > 0,
      );
      break;
    case "qoi":
      add("quantization", "QOI lossless", false);
      if (info && info.precision !== "int8")
        add("bit_depth", `${info.precision} source written as 8-bit (QOI is 8-bit only)`, true);
      break;
    case "pnm":
      add("quantization", encode.ascii ? "PNM ASCII variant" : "PNM binary variant", false);
      if (info && info.alpha !== "none") add("alpha", "PNM has no alpha channel", true);
      break;
  }

  // Colour
  switch (settings.color.icc.action) {
    case "convert":
      add(
        "gamut",
        `Converted to the destination profile with the ${settings.color.icc.intent.replace(/_/g, " ")} intent${settings.color.icc.black_point_compensation ? " and black point compensation" : ""} — samples change`,
        true,
      );
      break;
    case "assign":
      add("gamut", "Profile assigned to untagged data — interpretation changes, samples do not", false);
      break;
    case "strip":
      add("metadata", "ICC profile stripped — consumers will assume sRGB", true);
      break;
    case "embed":
      add("metadata", "Profile embedded without transforming samples", false);
      break;
    case "preserve":
      break;
  }
  if (settings.color.linear_light_resampling && target) {
    add("gamut", "Resampling performed in linear light", false);
  }
  if (settings.color.hdr.mode === "tone_map" && info?.hdr_signaled) {
    add(
      "gamut",
      `Tone mapped with the ${settings.color.hdr.operator === "clip" ? "clip" : "Reinhard luminance"} operator to ${String(settings.color.hdr.target_nits)} nits`,
      true,
    );
  }

  // Metadata
  const policy = settings.metadata.policy;
  switch (policy.policy) {
    case "preserve_compatible":
      add("metadata", "Compatible metadata preserved; stale dimension/orientation fields rewritten", false);
      break;
    case "privacy_safe":
      add(
        "metadata",
        `GPS, serials, maker notes and thumbnails dropped${policy.drop_timestamps ? "; capture timestamps dropped" : ""}`,
        true,
      );
      break;
    case "attribution_only":
      add("metadata", "Only copyright and attribution fields retained", true);
      break;
    case "custom":
      add(
        "metadata",
        `Custom selection: ${policy.keep.length} field group${policy.keep.length === 1 ? "" : "s"} kept`,
        true,
      );
      break;
    case "strip_optional":
      add("metadata", "All optional metadata stripped", true);
      break;
  }

  // Preprocessing
  if (settings.preprocess.denoise.method === "bilateral") {
    const d = settings.preprocess.denoise;
    add(
      "denoise",
      `Bilateral denoise (spatial σ ${d.sigma_spatial.toFixed(1)} px, range σ ${d.sigma_range.toFixed(2)})`,
      true,
    );
  } else if (settings.preprocess.denoise.method === "nl_means") {
    const d = settings.preprocess.denoise;
    add(
      "denoise",
      `Non-local means (h ${d.strength.toFixed(2)}, patch ${String(d.patch_size)}, window ${String(d.search_window)})`,
      true,
    );
  }
  if (settings.preprocess.sharpen) {
    const s = settings.preprocess.sharpen;
    add(
      "sharpening",
      `Unsharp mask (amount ${s.amount.toFixed(2)}, radius ${s.radius.toFixed(1)} px, threshold ${s.threshold.toFixed(3)})`,
      true,
    );
  }

  // Frames / pages
  if (info && info.frames.length > 1) {
    switch (settings.multi_image.policy) {
      case "preserve_all":
        add(
          "frames",
          `All ${String(info.frames.length)} ${info.is_animation ? "frames" : "pages"} preserved`,
          false,
        );
        break;
      case "select_index":
        add(
          "frames",
          `Only ${info.is_animation ? "frame" : "page"} ${String(settings.multi_image.index)} of ${String(info.frames.length)} exported — the rest are discarded`,
          true,
        );
        break;
      case "separate_files":
        add(
          "frames",
          `Each of the ${String(info.frames.length)} ${info.is_animation ? "frames" : "pages"} written as its own file`,
          false,
        );
        break;
    }
  }

  // Locks
  const lossyEntries = draft.entries.filter((e) => e.lossy);
  if (settings.locks.samples) {
    for (const entry of lossyEntries) {
      if (entry.category === "metadata") continue;
      draft.errors.push(
        err(
          "lossless_contract_violation",
          `Sample preservation is locked, but this would change samples: ${entry.summary}`,
          "Unlock sample preservation, or choose settings that keep samples exactly (PNG, JPEG XL lossless, or an AVIF verified lossless configuration).",
        ),
      );
    }
  }
  if (settings.locks.alpha) {
    for (const entry of lossyEntries.filter((e) => e.category === "alpha")) {
      draft.errors.push(
        err(
          "lossless_contract_violation",
          `Alpha is locked, but this would change alpha: ${entry.summary}`,
          "Unlock alpha, or choose a destination that carries alpha losslessly.",
        ),
      );
    }
  }
  if (settings.locks.geometry) {
    for (const entry of lossyEntries.filter((e) => e.category === "geometry")) {
      draft.errors.push(
        err(
          "incompatible_parameters",
          `Geometry is locked, but this would change geometry: ${entry.summary}`,
          "Unlock geometry to resize or crop. Density changes are metadata and stay allowed.",
        ),
      );
    }
  }
  if (settings.locks.metadata && policy.policy !== "preserve_compatible") {
    draft.errors.push(
      err(
        "incompatible_parameters",
        "The metadata policy is locked to preserve-compatible, but a reducing policy is selected.",
        "Unlock the metadata policy or select preserve-compatible.",
      ),
    );
  }

  // Contract resolution
  let effective: LossContract = settings.contract;
  const notes: string[] = [];
  const changesSamples = lossyEntries.some((e) => e.category !== "metadata");
  if (settings.contract === "decoded_sample_lossless" && changesSamples) {
    effective = "visually_similar_lossy";
    notes.push(
      "Decoded-sample losslessness was requested but the current settings change samples. The contract has not been silently downgraded: this export is rejected until the settings are compatible or the contract is changed deliberately.",
    );
  }
  if (settings.contract === "original_preservation") {
    notes.push(
      "Original file preservation copies the source bytes; every encoder parameter below is inert and byte identity is verified with a BLAKE3 digest.",
    );
    if (draft.entries.length > 0) {
      notes.push("Settings that would alter the file are ignored under this contract rather than applied.");
    }
  }
  if (settings.contract === "reversible_jpeg_storage") {
    if (encode.format !== "jxl" || encode.mode !== "jpeg_reconstruction") {
      draft.errors.push(
        err(
          "incompatible_parameters",
          "Reversible JPEG storage requires JPEG XL in JPEG reconstruction mode.",
          "Switch the destination to JPEG XL and select JPEG reconstruction.",
        ),
      );
    } else if (info && !info.jxl_reconstruction_eligible) {
      draft.errors.push(
        err(
          "unsupported_variant",
          `${info.variant} is not eligible for reversible JPEG reconstruction.`,
          "Use a lossless destination instead, or keep the original file.",
        ),
      );
    }
    notes.push(
      "No fixed percentage saving is promised for JPEG transcoding; the measured result is reported after export.",
    );
  }
  if (settings.contract === "visually_similar_lossy" && !changesSamples && draft.entries.length > 0) {
    notes.push(
      "The selected settings do not actually change samples, so this export will be sample-exact even though a lossy contract is declared.",
    );
  }
  if (info?.hdr_signaled) {
    draft.warnings.push(
      "HDR source: the on-screen preview is an SDR rendering and is not reference HDR mastering.",
    );
  }
  if (info?.layers) {
    draft.warnings.push(
      `${String(info.layers)} layers detected. Only the composite image is read; layer re-export is unavailable.`,
    );
  }
  if (settings.only_keep_smaller) {
    draft.warnings.push(
      `Only Keep Smaller compares the complete ${formatLabel(encode.format)} output against the source. If the output is larger the item is skipped — the original bytes are never rewritten with a new extension.`,
    );
  }

  return {
    changes: { entries: draft.entries, effective_contract: effective, contract_notes: notes },
    errors: draft.errors,
    warnings: draft.warnings,
  };
}
