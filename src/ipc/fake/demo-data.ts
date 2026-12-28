/**
 * Demo data for the FakeIpc test double.
 *
 * Everything here is fabricated for UI development and tests. It is deliberately shaped
 * like a plausible probe result so the layout, labels and validation paths are exercised,
 * but it describes no real installation: the app shows a "Demo data" banner whenever this
 * is in use, and nothing about native behaviour can be concluded from it.
 */
import type {
  CapabilityRegistry,
  EngineInfo,
  FormatCapability,
  NumericRange,
  ParameterSpec,
  ResourceLimits,
  SideContract,
  SupportNote,
} from "../../bindings/capability";
import type { EngineId, Format } from "../../bindings/format";
import type { ImageInfo } from "../../bindings/inspect";
import type { Preset } from "../../bindings/preset";
import type { QueueItem } from "../commands";
import { ENCODE_FORMATS, defaultExportSettings, type EncodeFormat } from "../../settings/defaults";
import { parameterDocs } from "../../settings/docs";
import { FORMAT_SCHEMA } from "../../settings/schema";

const ok = (note?: string): SupportNote => ({ support: "supported", ...(note ? { note } : {}) });
const notInFormat = (note: string): SupportNote => ({ support: "not_in_format", note });
const notInEngine = (note: string): SupportNote => ({ support: "not_in_engine", note });
const gated = (note: string): SupportNote => ({ support: "gated", note });

export const DEMO_ENGINES: EngineInfo[] = [
  {
    id: "libvips",
    name: "libvips",
    version: "8.18.6",
    kind: "in_process",
    license: "LGPL-2.1-or-later",
    available: true,
    unavailable_reason: null,
    path: "native/win-x64/bin/libvips-42.dll",
  },
  {
    id: "mozjpeg",
    name: "MozJPEG",
    version: "4.1.5",
    kind: "in_process",
    license: "IJG AND BSD-3-Clause AND Zlib",
    available: true,
    unavailable_reason: null,
    path: "native/win-x64/bin/libjpeg-62.dll",
  },
  {
    id: "jpegli",
    name: "Jpegli",
    version: "0.12.0",
    kind: "helper_process",
    license: "BSD-3-Clause",
    available: true,
    unavailable_reason: null,
    path: "native/win-x64/bin/cjpegli.exe",
  },
  {
    id: "oxipng",
    name: "OxiPNG",
    version: "9.1.5",
    kind: "in_process",
    license: "MIT",
    available: true,
    unavailable_reason: null,
    path: null,
  },
  {
    id: "imagequant",
    name: "libimagequant",
    version: "4.3.4",
    kind: "in_process",
    license: "GPL-3.0-or-later",
    available: true,
    unavailable_reason: null,
    path: null,
  },
  {
    id: "libwebp",
    name: "libwebp",
    version: "1.6.0",
    kind: "in_process",
    license: "BSD-3-Clause",
    available: true,
    unavailable_reason: null,
    path: "native/win-x64/bin/libwebp-7.dll",
  },
  {
    id: "libavif_tools",
    name: "libavif (avifenc/avifdec) with aom",
    version: "1.4.0 / aom 3.14.1",
    kind: "helper_process",
    license: "BSD-2-Clause AND BSD-2-Clause-Patent",
    available: true,
    unavailable_reason: null,
    path: "native/win-x64/bin/avifenc.exe",
  },
  {
    id: "libjxl",
    name: "libjxl",
    version: "0.12.0",
    kind: "in_process",
    license: "BSD-3-Clause",
    available: true,
    unavailable_reason: null,
    path: "native/win-x64/lib/jxl.lib",
  },
  {
    id: "jxl_oxide",
    name: "jxl-oxide (decode fallback)",
    version: "0.12.3",
    kind: "in_process",
    license: "MIT OR Apache-2.0",
    available: true,
    unavailable_reason: null,
    path: null,
  },
  {
    id: "libheif_helper",
    name: "libheif helper",
    version: "1.20.2",
    kind: "helper_process",
    license: "LGPL-3.0-or-later",
    available: true,
    unavailable_reason:
      "HEVC image coding is unavailable in this build: no x265 or libde265 encoder plugin is present. AV1 image coding in the HEIF container is available through the bundled aom.",
    path: "native/win-x64/bin/heif-helper.exe",
  },
  {
    id: "lcms2",
    name: "Little CMS",
    version: "2.19.1",
    kind: "in_process",
    license: "MIT",
    available: true,
    unavailable_reason: null,
    path: null,
  },
  {
    id: "resvg",
    name: "resvg",
    version: "0.45.1",
    kind: "in_process",
    license: "MPL-2.0",
    available: true,
    unavailable_reason: null,
    path: null,
  },
  {
    id: "psd_crate",
    name: "psd (composite reader)",
    version: "0.3.5",
    kind: "in_process",
    license: "MIT OR Apache-2.0",
    available: true,
    unavailable_reason: null,
    path: null,
  },
  {
    id: "ssimulacra2_tool",
    name: "ssimulacra2 (reference implementation)",
    version: "libjxl 0.12.0 build",
    kind: "helper_process",
    license: "BSD-3-Clause",
    available: true,
    unavailable_reason: null,
    path: "native/win-x64/bin/ssimulacra2.exe",
  },
  {
    id: "butteraugli_tool",
    name: "butteraugli_main",
    version: "libjxl 0.12.0 build",
    kind: "helper_process",
    license: "BSD-3-Clause",
    available: true,
    unavailable_reason: null,
    path: "native/win-x64/bin/butteraugli_main.exe",
  },
  {
    id: "image_crate",
    name: "image crate",
    version: "0.25.9",
    kind: "in_process",
    license: "MIT OR Apache-2.0",
    available: true,
    unavailable_reason: null,
    path: null,
  },
  {
    id: "png_crate",
    name: "png crate (APNG)",
    version: "0.18.0",
    kind: "in_process",
    license: "MIT OR Apache-2.0",
    available: true,
    unavailable_reason: null,
    path: null,
  },
  {
    id: "gif_crate",
    name: "gif crate",
    version: "0.13.3",
    kind: "in_process",
    license: "MIT OR Apache-2.0",
    available: true,
    unavailable_reason: null,
    path: null,
  },
  {
    id: "builtin",
    name: "DetailOriented built-ins",
    version: "0.1.0",
    kind: "in_process",
    license: "GPL-3.0-or-later",
    available: true,
    unavailable_reason: null,
    path: null,
  },
];

function side(partial: Partial<SideContract> & { engines: EngineId[] }): SideContract {
  return {
    pixel_models: ["rgb", "rgba"],
    precisions: ["int8"],
    alpha: ok(),
    premultiplied_alpha: notInFormat("Alpha association is always straight in this format."),
    animation: notInFormat("Single image only."),
    pages: notInFormat("Single image only."),
    layers: notInFormat("No layer model."),
    metadata: ["exif", "xmp", "icc"],
    icc: ok(),
    hdr: notInFormat("No HDR signalling."),
    lossless: notInFormat("No lossless mode."),
    max_dimension: 65535,
    limitations: [],
    ...partial,
  };
}

export const DEMO_FORMATS: FormatCapability[] = [
  {
    format: "jpeg",
    decode: side({
      engines: ["mozjpeg", "libvips"],
      pixel_models: ["gray", "rgb", "ycbcr", "cmyk"],
      precisions: ["int8", "int12"],
      alpha: notInFormat("JPEG has no alpha channel."),
      metadata: ["exif", "xmp", "iptc", "icc", "thumbnail"],
      limitations: ["Arithmetic-coded JPEG is decoded but is not eligible for JPEG XL reconstruction."],
    }),
    encode: side({
      engines: ["mozjpeg", "jpegli"],
      pixel_models: ["gray", "ycbcr"],
      precisions: ["int8"],
      alpha: notInFormat("JPEG has no alpha channel; alpha must be flattened explicitly."),
      metadata: ["exif", "xmp", "iptc", "icc"],
      lossless: notInFormat(
        "No sample-exact mode. Lossless coefficient transforms of an existing JPEG are a separate path and preserve coefficients, not arbitrary samples.",
      ),
      limitations: [
        "High-precision input does not produce high-bit-depth JPEG output: the encode is 8-bit.",
        "Distance settings are targets handed to Jpegli, not measured guarantees.",
      ],
    }),
    unsupported_variants: ["12-bit arithmetic-coded JPEG encode", "JPEG 2000 (a different format entirely)"],
    encode_gate: null,
  },
  {
    format: "png",
    decode: side({
      engines: ["libvips", "png_crate"],
      pixel_models: ["gray", "gray_alpha", "rgb", "rgba", "indexed"],
      precisions: ["int1", "int2", "int4", "int8", "int16"],
      metadata: ["exif", "xmp", "icc", "cicp", "native_text"],
      lossless: ok("PNG is always lossless."),
    }),
    encode: side({
      engines: ["oxipng", "png_crate", "imagequant"],
      pixel_models: ["gray", "gray_alpha", "rgb", "rgba", "indexed"],
      precisions: ["int8", "int16"],
      metadata: ["exif", "xmp", "icc", "cicp", "native_text"],
      lossless: ok("Sample-exact with representation reduction and the preserve-transparent-RGB policy."),
      limitations: ["Zopfli is a Deflate engine, not an output format; it produces ordinary PNG files."],
    }),
    unsupported_variants: [],
    encode_gate: null,
  },
  {
    format: "webp",
    decode: side({
      engines: ["libwebp", "libvips"],
      pixel_models: ["rgb", "rgba"],
      animation: ok("Frame timing, loop count and disposal are read."),
      metadata: ["exif", "xmp", "icc"],
    }),
    encode: side({
      engines: ["libwebp"],
      pixel_models: ["rgb", "rgba"],
      animation: ok("Frame timing and loop count are preserved; mixed lossy/lossless frames are optional."),
      metadata: ["exif", "xmp", "icc"],
      lossless: ok("VP8L with the `exact` flag preserves RGB under fully transparent pixels."),
      limitations: [
        "Lossy WebP is always 4:2:0. No 4:4:4 or 4:2:2 selector is offered because the encoder has none.",
        "Maximum dimension is 16383 px in either direction.",
      ],
      max_dimension: 16383,
    }),
    unsupported_variants: ["WebP with more than 4 channels"],
    encode_gate: null,
  },
  {
    format: "avif",
    decode: side({
      engines: ["libavif_tools", "libvips"],
      pixel_models: ["gray", "rgb", "rgba"],
      precisions: ["int8", "int10", "int12"],
      metadata: ["exif", "xmp", "icc", "cicp", "gain_map"],
      hdr: ok("PQ and HLG transfer characteristics are read from CICP."),
    }),
    encode: side({
      engines: ["libavif_tools"],
      pixel_models: ["gray", "rgb", "rgba"],
      precisions: ["int8", "int10", "int12"],
      metadata: ["exif", "xmp", "icc", "cicp"],
      hdr: gated("10-bit or more plus explicit CICP signalling; verified against the decoder before export."),
      lossless: gated(
        "Exact only for 8-bit RGB(A) with identity matrix coefficients, full range and 4:4:4. Verified end to end rather than inferred from the quantiser.",
      ),
      limitations: ["Alpha is coded as a separate monochrome plane; its quality is set independently."],
    }),
    unsupported_variants: ["AVIF image sequences (animation) encode", "Layered AVIF (multi-layer) encode"],
    encode_gate: null,
  },
  {
    format: "jxl",
    decode: side({
      engines: ["libjxl", "jxl_oxide"],
      pixel_models: ["gray", "gray_alpha", "rgb", "rgba"],
      precisions: ["int8", "int16", "float16", "float32"],
      metadata: ["exif", "xmp", "icc", "cicp"],
      hdr: ok("Float and PQ/HLG signalling are read."),
      lossless: ok(),
    }),
    encode: side({
      engines: ["libjxl"],
      pixel_models: ["gray", "gray_alpha", "rgb", "rgba"],
      precisions: ["int8", "int16", "float32"],
      metadata: ["exif", "xmp", "icc", "cicp"],
      hdr: ok("Float input and explicit colour encoding are carried."),
      lossless: ok("Modular mode is sample-exact; JPEG reconstruction is byte-exact for eligible JPEGs."),
      limitations: [
        "Effort 10 requires expert options and is very slow.",
        "No fixed percentage saving is promised for JPEG transcoding.",
      ],
    }),
    unsupported_variants: [],
    encode_gate: null,
  },
  {
    format: "tiff",
    decode: side({
      engines: ["libvips"],
      pixel_models: ["gray", "gray_alpha", "rgb", "rgba", "cmyk", "indexed"],
      precisions: ["int1", "int8", "int16", "int32", "float32"],
      pages: ok("Every IFD is read as a page."),
      premultiplied_alpha: ok("Associated alpha is read and reported."),
      metadata: ["exif", "xmp", "iptc", "icc"],
      lossless: ok(),
    }),
    encode: side({
      engines: ["libvips"],
      pixel_models: ["gray", "gray_alpha", "rgb", "rgba", "cmyk"],
      precisions: ["int1", "int2", "int4", "int8", "int16"],
      pages: ok("Pages are written as IFDs; nothing is dropped silently."),
      premultiplied_alpha: ok(),
      metadata: ["exif", "xmp", "iptc", "icc"],
      lossless: ok("With none/LZW/Deflate/PackBits/ZSTD compression."),
      limitations: [
        "JPEG-in-TIFF and WebP-in-TIFF are lossy.",
        "CCITT Group 4 requires 1-bit data.",
        "Float sample output is decode-only in this build.",
      ],
    }),
    unsupported_variants: ["JPEG 2000-in-TIFF", "Old-style JPEG (compression 6)", "32-bit float encode"],
    encode_gate: null,
  },
  {
    format: "heif",
    decode: side({
      engines: ["libvips", "libheif_helper"],
      pixel_models: ["gray", "rgb", "rgba"],
      precisions: ["int8", "int10", "int12"],
      metadata: ["exif", "xmp", "icc", "cicp"],
      limitations: ["HEVC-coded HEIF decodes only where a decoder plugin is present; this build has none."],
    }),
    encode: side({
      engines: ["libheif_helper"],
      pixel_models: ["rgb", "rgba"],
      precisions: ["int8", "int10"],
      metadata: ["exif", "xmp", "icc", "cicp"],
      lossless: gated("Requires an encoder plugin reporting lossless support at 4:4:4."),
      limitations: [
        "HEIF is a container; the image coding is chosen separately. This build offers AV1 image coding only.",
      ],
    }),
    unsupported_variants: ["HEVC image coding (no encoder plugin in this build)", "HEIF image sequences"],
    encode_gate:
      "HEVC image coding is gated: no x265 or other HEVC encoder plugin is present in this installation, so requesting it reports the encoder's own error rather than substituting AV1.",
  },
  {
    format: "gif",
    decode: side({
      engines: ["libvips", "gif_crate"],
      pixel_models: ["indexed", "rgba"],
      animation: ok("Frame delays, loop count and disposal are read."),
      metadata: ["native_text"],
      icc: notInFormat("GIF carries no ICC profile."),
      alpha: ok("One bit of transparency via a palette index."),
    }),
    encode: side({
      engines: ["libvips", "imagequant"],
      pixel_models: ["indexed"],
      animation: ok(),
      metadata: ["native_text"],
      icc: notInFormat("GIF carries no ICC profile; colour is assumed sRGB by consumers."),
      alpha: gated("One bit only: partial alpha becomes fully opaque or fully transparent at the threshold."),
      lossless: gated("Only when the source already has 256 or fewer colours and no partial alpha."),
      limitations: ["Always palettised to at most 256 colours."],
    }),
    unsupported_variants: [],
    encode_gate: null,
  },
  {
    format: "apng",
    decode: side({
      engines: ["png_crate", "libvips"],
      animation: ok(),
      metadata: ["icc", "native_text"],
      lossless: ok(),
    }),
    encode: side({
      engines: ["png_crate"],
      pixel_models: ["gray", "gray_alpha", "rgb", "rgba"],
      precisions: ["int8", "int16"],
      animation: ok("Frame delays, loop count, disposal and blend operations are written."),
      metadata: ["icc", "native_text"],
      lossless: ok(),
      limitations: ["OxiPNG is not applied to APNG streams; each frame uses the png crate's own compressor."],
    }),
    unsupported_variants: [],
    encode_gate: null,
  },
  {
    format: "bmp",
    decode: side({
      engines: ["image_crate"],
      pixel_models: ["rgb", "rgba", "indexed"],
      icc: notInFormat("No ICC."),
    }),
    encode: side({
      engines: ["image_crate"],
      icc: notInFormat("BMP carries no ICC profile."),
      metadata: [],
      lossless: ok("Uncompressed 24-bit BGR or 32-bit BGRA."),
      limitations: ["Uncompressed only: no RLE output."],
    }),
    unsupported_variants: ["RLE4/RLE8 encode", "OS/2 BMP variants"],
    encode_gate: null,
  },
  {
    format: "ico",
    decode: side({
      engines: ["image_crate"],
      pixel_models: ["rgba"],
      pages: ok("Sub-images are listed, not merged."),
    }),
    encode: side({
      engines: ["image_crate"],
      pixel_models: ["rgba"],
      pages: ok("Each requested size is a real sub-image."),
      metadata: [],
      icc: notInFormat("ICO carries no ICC profile."),
      lossless: ok("With PNG entries."),
      limitations: ["Entries are limited to 256 × 256."],
      max_dimension: 256,
    }),
    unsupported_variants: [],
    encode_gate: null,
  },
  {
    format: "qoi",
    decode: side({ engines: ["image_crate"], icc: notInFormat("No ICC."), lossless: ok() }),
    encode: side({
      engines: ["image_crate"],
      metadata: [],
      icc: notInFormat("QOI has a one-byte colour-space flag and no profile."),
      lossless: ok(),
      limitations: ["8-bit RGB/RGBA only."],
    }),
    unsupported_variants: [],
    encode_gate: null,
  },
  {
    format: "svg",
    decode: side({
      engines: ["resvg"],
      pixel_models: ["rgba"],
      metadata: [],
      icc: notInEngine("resvg rasterises to sRGB."),
      limitations: [
        "Rasterisation only, with explicit size, DPI, background and font behaviour.",
        "Network access and external file reads are blocked; missing fonts and resources are reported.",
        "Raster-to-vector tracing is outside the conversion contract.",
      ],
    }),
    encode: null,
    unsupported_variants: ["SVG output (vector tracing is not offered)"],
    encode_gate:
      "There is no SVG encoder: converting a raster image to SVG would embed a bitmap, not restore vectors.",
  },
  {
    format: "psd",
    decode: side({
      engines: ["psd_crate", "libvips"],
      pixel_models: ["rgb", "rgba", "gray", "cmyk"],
      precisions: ["int8", "int16"],
      layers: gated("Composite image only. Layers are listed but not individually decodable."),
      metadata: ["exif", "xmp", "iptc", "icc"],
      limitations: ["The stored composite is used; layer re-composition is not implemented."],
    }),
    encode: null,
    unsupported_variants: ["PSD output", "Layer export"],
    encode_gate:
      "PSD is import-only: layer re-export is unavailable, so writing a PSD would misrepresent the source.",
  },
  {
    format: "pnm",
    decode: side({ engines: ["image_crate"], metadata: [], icc: notInFormat("No ICC."), lossless: ok() }),
    encode: side({
      engines: ["image_crate"],
      metadata: [],
      alpha: notInFormat("PNM has no alpha channel."),
      icc: notInFormat("No ICC."),
      lossless: ok(),
      limitations: ["Optional coverage; binary and ASCII variants only."],
    }),
    unsupported_variants: ["PAM with alpha"],
    encode_gate: null,
  },
  {
    format: "exr",
    decode: side({
      engines: ["libvips"],
      pixel_models: ["rgb", "rgba"],
      precisions: ["float16", "float32"],
      hdr: ok("Scene-linear float data is read."),
      metadata: [],
      limitations: ["Optional coverage: decode only, and only the variants libvips' OpenEXR loader handles."],
    }),
    encode: null,
    unsupported_variants: ["OpenEXR output", "Deep and multi-part EXR"],
    encode_gate: "OpenEXR encode is not implemented in this build.",
  },
  {
    format: "jp2",
    decode: side({
      engines: ["libvips"],
      precisions: ["int8", "int16"],
      metadata: ["icc"],
      limitations: ["Optional coverage via OpenJPEG; only tested variants are accepted."],
    }),
    encode: null,
    unsupported_variants: ["JPEG 2000 output"],
    encode_gate: "JPEG 2000 encode is not implemented in this build.",
  },
  {
    format: "tga",
    decode: side({ engines: ["image_crate"], metadata: [], icc: notInFormat("No ICC.") }),
    encode: null,
    unsupported_variants: ["TGA output"],
    encode_gate: "TGA encode is not implemented in this build.",
  },
  {
    format: "camera_raw",
    decode: side({
      engines: ["libvips"],
      pixel_models: ["rgb"],
      precisions: ["int16"],
      metadata: ["exif", "xmp", "icc", "thumbnail"],
      limitations: [
        "Not implemented as a conversion path. RAW development needs demosaicing, camera colour handling and its own settings; it is not a decode-to-RGBA shortcut.",
        "The embedded JPEG preview can be inspected, and that is stated wherever it is used.",
      ],
    }),
    encode: null,
    unsupported_variants: ["RAW output", "RAW development pipeline"],
    encode_gate: "Camera RAW development is not part of this build's conversion contract.",
  },
];

/**
 * Parameter specs. Derived from the documentation table so the demo registry cannot claim
 * a parameter the UI does not document, with a few ranges deliberately narrower than the
 * documented fallback (JPEG XL effort, WebP method) to represent what a pinned build
 * would report — the settings panel must use these, and a test asserts it does.
 */
const REGISTRY_RANGE_OVERRIDES: Record<string, NumericRange> = {
  "jxl:effort": { min: 1, max: 9, step: 1, default: 7 },
  "jxl:distance": { min: 0, max: 25, step: 0.1, default: 1 },
  "webp:method": { min: 0, max: 6, step: 1, default: 4 },
  "avif:speed": { min: 0, max: 10, step: 1, default: 6 },
  "jpeg:quality.value": { min: 1, max: 100, step: 1, default: 82 },
  "png:level": { min: 0, max: 6, step: 1, default: 3 },
};

function specsFor(format: EncodeFormat): ParameterSpec[] {
  const schema = FORMAT_SCHEMA[format];
  return parameterDocs(format).map((doc): ParameterSpec => {
    const field = schema.fields.find((f) => f.key === doc.key);
    const override = REGISTRY_RANGE_OVERRIDES[`${format}:${doc.key}`];
    let range: NumericRange | null = override ?? null;
    if (!range && field) {
      const c = field.control;
      if (c.kind === "slider" || c.kind === "number" || c.kind === "optional-number") {
        range = { min: c.min, max: c.max, step: c.step, default: c.min };
      }
    }
    const choices =
      field && (field.control.kind === "select" || field.control.kind === "select-optional")
        ? field.control.options.map((o) => o.value)
        : undefined;
    return {
      key: doc.key,
      label: doc.label,
      units: doc.units,
      range,
      ...(choices ? { choices } : {}),
      engines: engineIdsFor(format),
      ...(doc.interactions.length > 0 ? { interactions: [...doc.interactions] } : {}),
      effect: doc.effect,
      maps_to: doc.mapsTo,
    };
  });
}

function engineIdsFor(format: EncodeFormat): EngineId[] {
  const cap = DEMO_FORMATS.find((f) => f.format === format);
  return cap?.encode?.engines ?? ["builtin"];
}

export const DEMO_LIMITS: ResourceLimits = {
  max_dimension: 65535,
  max_samples: 4_294_967_296n,
  max_metadata_bytes: 33_554_432n,
  max_frames: 2048,
  max_svg_recursion: 16,
  max_decompressed_bytes: 8_589_934_592n,
  max_temp_bytes: 21_474_836_480n,
  max_worker_seconds: 900,
  worker_memory_budget: 3_221_225_472n,
};

export function demoRegistry(): CapabilityRegistry {
  const parameters: Record<string, ParameterSpec[]> = {};
  for (const format of ENCODE_FORMATS) parameters[format] = specsFor(format);
  return {
    app_version: "0.1.0",
    target: "x86_64-pc-windows-msvc",
    engines: DEMO_ENGINES,
    formats: DEMO_FORMATS,
    parameters,
    limits: DEMO_LIMITS,
    probed_at: "2026-09-07T11:04:00Z",
  };
}

/* ---------------------------------------------------------------- queue --- */

type DemoSource = {
  name: string;
  dir: string;
  kind: "photo" | "graphic" | "transparency" | "gradient16";
  format: Format;
  width: number;
  height: number;
  bytes: number;
  info: Partial<ImageInfo>;
};

const DEMO_SOURCES: DemoSource[] = [
  {
    name: "coast-headland.jpg",
    dir: "D:\\Photos\\2026\\coast",
    kind: "photo",
    format: "jpeg",
    width: 6000,
    height: 4000,
    bytes: 8_412_663,
    info: {
      variant: "baseline JPEG, 4:2:0, 3 scans",
      pixel_model: "ycbcr",
      channels: 3,
      precision: "int8",
      alpha: "none",
      chroma: "yuv420",
      orientation: 1,
      density: { x: 300, y: 300, unit: "per_inch" },
      jxl_reconstruction_eligible: true,
    },
  },
  {
    name: "dashboard-export.png",
    dir: "D:\\Work\\ui-audit",
    kind: "graphic",
    format: "png",
    width: 2560,
    height: 1440,
    bytes: 1_204_882,
    info: {
      variant: "PNG 8-bit RGB, non-interlaced",
      pixel_model: "rgb",
      channels: 3,
      precision: "int8",
      alpha: "none",
      density: { x: 144, y: 144, unit: "per_inch" },
    },
  },
  {
    name: "logo-mark.png",
    dir: "D:\\Work\\brand",
    kind: "transparency",
    format: "png",
    width: 1024,
    height: 1024,
    bytes: 214_551,
    info: {
      variant: "PNG 8-bit RGBA, non-interlaced",
      pixel_model: "rgba",
      channels: 4,
      precision: "int8",
      alpha: "straight",
      warnings: [
        "Fully transparent pixels carry non-neutral RGB; optimisers that alter them would change the file.",
      ],
    },
  },
  {
    name: "studio-scan-16bit.tif",
    dir: "D:\\Archive\\scans",
    kind: "gradient16",
    format: "tiff",
    width: 4096,
    height: 2731,
    bytes: 67_133_440,
    info: {
      variant: "TIFF LZW 16-bit RGB, 1 page",
      pixel_model: "rgb",
      channels: 3,
      precision: "int16",
      alpha: "none",
      density: { x: 1200, y: 1200, unit: "per_inch" },
      icc: {
        bytes: 3144,
        description: "ClayRGB1998",
        color_space: "RGB ",
        class: "mntr",
        version: "2.1",
        parseable: true,
        digest: "5f2b9c1d7e4a03b8c6d5e4f3a2b1c0d9e8f7a6b5c4d3e2f1a0b9c8d7e6f5a4b3",
      },
    },
  },
  {
    name: "loop-animation.gif",
    dir: "D:\\Work\\social",
    kind: "graphic",
    format: "gif",
    width: 640,
    height: 480,
    bytes: 3_887_204,
    info: {
      variant: "GIF89a, 24 frames, 256-colour global palette",
      pixel_model: "indexed",
      channels: 4,
      precision: "int8",
      alpha: "straight",
      is_animation: true,
      loop_count: 0,
      frames: Array.from({ length: 24 }, (_, i) => ({
        index: i,
        width: 640,
        height: 480,
        x: 0,
        y: 0,
        duration_ms: i % 6 === 0 ? 160 : 80,
        disposal: "background",
        blend: "over",
      })),
    },
  },
  {
    name: "hdr-sunset.avif",
    dir: "D:\\Photos\\2026\\hdr",
    kind: "photo",
    format: "avif",
    width: 3840,
    height: 2160,
    bytes: 2_664_112,
    info: {
      variant: "AVIF 10-bit 4:2:0, PQ transfer, BT.2020 primaries",
      pixel_model: "rgb",
      channels: 3,
      precision: "int10",
      alpha: "none",
      hdr_signaled: true,
      cicp: { primaries: 9, transfer: 16, matrix: 9, full_range: true },
      warnings: ["HDR source: the preview below is an SDR rendering, not reference HDR mastering."],
    },
  },
  {
    name: "poster-layered.psd",
    dir: "D:\\Work\\print",
    kind: "graphic",
    format: "psd",
    width: 3508,
    height: 4961,
    bytes: 148_922_368,
    info: {
      variant: "PSD 8-bit RGB, 14 layers (composite read)",
      pixel_model: "rgb",
      channels: 3,
      precision: "int8",
      alpha: "none",
      layers: 14,
      density: { x: 300, y: 300, unit: "per_inch" },
      warnings: [
        "Composite image only. Layer editing and re-export are unavailable; the original is preserved.",
      ],
    },
  },
  {
    name: "icon-sheet.webp",
    dir: "D:\\Work\\brand",
    kind: "graphic",
    format: "webp",
    width: 512,
    height: 512,
    bytes: 41_920,
    info: {
      variant: "WebP lossy VP8, 4:2:0, alpha",
      pixel_model: "rgba",
      channels: 4,
      precision: "int8",
      alpha: "straight",
    },
  },
];

function fullInfo(source: DemoSource): ImageInfo {
  return {
    format: source.format,
    variant: source.info.variant ?? "unknown variant",
    inspected_by: "libvips",
    width: source.width,
    height: source.height,
    orientation: source.info.orientation ?? null,
    density: source.info.density ?? null,
    pixel_model: source.info.pixel_model ?? "rgb",
    channels: source.info.channels ?? 3,
    precision: source.info.precision ?? "int8",
    alpha: source.info.alpha ?? "none",
    icc: source.info.icc ?? null,
    cicp: source.info.cicp ?? null,
    chroma: source.info.chroma ?? null,
    progressive: source.format === "jpeg",
    frames: source.info.frames ?? [{ index: 0, width: source.width, height: source.height, x: 0, y: 0 }],
    is_animation: source.info.is_animation ?? false,
    loop_count: source.info.loop_count ?? null,
    layers: source.info.layers ?? null,
    hdr_signaled: source.info.hdr_signaled ?? false,
    file_size: BigInt(source.bytes),
    file_digest: `demo${source.name.length.toString(16)}${"0123456789abcdef".repeat(3)}`.slice(0, 64),
    metadata: [
      {
        kind: "exif",
        bytes: 4820,
        preview: [
          ["Make", "Demo Camera Co."],
          ["Model", "DO-1"],
          ["DateTimeOriginal", "2026:04:11 07:22:18"],
        ],
      },
      {
        kind: "xmp",
        bytes: 2310,
        preview: [
          ["dc:creator", "Demo data"],
          ["dc:rights", "© 2026 Demo"],
        ],
      },
      ...(source.info.icc ? ([{ kind: "icc" as const, bytes: source.info.icc.bytes }] as const) : []),
    ],
    jxl_reconstruction_eligible: source.info.jxl_reconstruction_eligible ?? false,
    warnings: source.info.warnings ?? [],
  };
}

/** Queue items with their inspection results. `syntheticKind` drives the preview render. */
export type DemoQueueItem = QueueItem & { syntheticKind: DemoSource["kind"] };

export function demoQueue(): DemoQueueItem[] {
  return DEMO_SOURCES.map((source, index) => ({
    id: `demo-item-${String(index + 1).padStart(3, "0")}`,
    display_name: source.name,
    display_path: `${source.dir}\\${source.name}`,
    size: BigInt(source.bytes),
    mtime_ms: BigInt(Date.UTC(2026, 3, 11 + index, 9, 30)),
    info: fullInfo(source),
    root: source.dir,
    syntheticKind: source.kind,
  }));
}

/* -------------------------------------------------------------- presets --- */

/** The six presets brief §9 requires the app to ship. */
export function demoPresets(): Preset[] {
  const make = (
    id: string,
    name: string,
    description: string,
    mutate: (s: ReturnType<typeof defaultExportSettings>) => void,
  ): Preset => {
    const settings = defaultExportSettings();
    mutate(settings);
    return {
      schema_version: 1,
      id,
      name,
      description,
      builtin: true,
      settings,
      modified_at: "2026-09-07T11:04:00Z",
    };
  };

  return [
    make(
      "builtin-web-balanced",
      "Web Balanced",
      "WebP at quality 78, method 4, metadata reduced to attribution.",
      (s) => {
        s.encode = { ...defaultExportSettings("webp").encode };
        s.metadata.policy = { policy: "attribution_only" };
        s.contract = "visually_similar_lossy";
      },
    ),
    make(
      "builtin-web-small",
      "Web Small",
      "AVIF quality 45 at speed 6, long edge limited to 2048 px.",
      (s) => {
        const avif = defaultExportSettings("avif").encode;
        s.encode = avif.format === "avif" ? { ...avif, quality: 45 } : avif;
        s.geometry.resize = { mode: "long_edge", pixels: 2048 };
        s.metadata.policy = { policy: "privacy_safe", drop_timestamps: false };
        s.contract = "visually_similar_lossy";
      },
    ),
    make(
      "builtin-high-fidelity",
      "High Fidelity",
      "JPEG XL at distance 0.5, effort 8, all compatible metadata kept.",
      (s) => {
        const jxl = defaultExportSettings("jxl").encode;
        s.encode = jxl.format === "jxl" ? { ...jxl, distance: 0.5, effort: 8 } : jxl;
        s.contract = "visually_similar_lossy";
      },
    ),
    make(
      "builtin-verified-lossless",
      "Verified Pixel Lossless",
      "PNG with representation reduction and preserved transparent RGB; samples verified numerically after export.",
      (s) => {
        s.encode = defaultExportSettings("png").encode;
        s.contract = "decoded_sample_lossless";
        s.locks = { samples: true, alpha: true, metadata: false, geometry: true };
      },
    ),
    make(
      "builtin-reversible-jpeg",
      "Reversible JPEG Archive",
      "JPEG XL reconstruction mode: the original JPEG byte stream is rebuilt and its digest verified. Not a distance-based preset.",
      (s) => {
        const jxl = defaultExportSettings("jxl").encode;
        s.encode =
          jxl.format === "jxl"
            ? { ...jxl, mode: "jpeg_reconstruction", store_jpeg_metadata: true, container: true }
            : jxl;
        s.contract = "reversible_jpeg_storage";
        s.locks = { samples: true, alpha: true, metadata: true, geometry: true };
      },
    ),
    make(
      "builtin-print-300",
      "Print Geometry 300 DPI",
      "Sets output density to 300 DPI without resampling. Pixel dimensions are unchanged — no detail is added.",
      (s) => {
        s.encode = defaultExportSettings("tiff").encode;
        s.geometry.density = { mode: "set", x: 300, y: 300, unit: "per_inch" };
        s.geometry.resize = { mode: "none" };
        s.contract = "decoded_sample_lossless";
        s.locks = { samples: true, alpha: true, metadata: false, geometry: true };
      },
    ),
  ];
}
