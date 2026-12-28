/**
 * Explanatory copy for the non-codec settings sections (brief §7) and for the
 * loss-contract and lock controls (brief §5). Kept beside the parameter table so all
 * user-facing settings text is reviewable in one place.
 */
import type { IccAction, RenderingIntent, UntaggedRgbPolicy } from "../bindings/color";
import type { MetadataGroup, MetadataPolicy } from "../bindings/metadata";
import type { ResampleKernel, RoundingPolicy, CropAnchor } from "../bindings/geometry";
import type { Locks } from "../bindings/settings";
import type { CollisionPolicy } from "../bindings/output";

/** Fixed, deterministic preprocessing order — shown in the preprocessing section. */
export const PREPROCESS_ORDER = [
  "orientation",
  "crop",
  "denoise",
  "resize",
  "sharpen",
  "colour convert",
  "encode",
] as const;

export const GEOMETRY_COPY = {
  densityVsResampling:
    "Density and resampling are different operations. Density is metadata that says how large a pixel is when printed; changing it alone never changes the pixel dimensions. Resampling changes the pixel dimensions and therefore the samples.",
  printSizeNote:
    "Print size is computed from the output pixel dimensions and the output density. A 300 DPI setting does not add detail — it only declares a smaller physical size for the same pixels.",
  upscaleNote:
    "Upscaling is off by default. Enabling it invents samples by interpolation; it cannot recover detail that is not in the source.",
  premultiplyNote:
    "Filtering premultiplied colour prevents dark or light fringes around soft alpha edges. It is ignored on strict lossless paths, where untouched samples must stay untouched.",
  linearLightNote:
    "Resampling in linear light is a colour-managed operation: samples are converted to linear, filtered and converted back. It changes the result of the filter, not the declared colour space.",
  kernelNote:
    "Only kernels an engine in this build actually implements are listed. Nothing is silently substituted — if a kernel is missing from this list, no adapter offers it here.",
} as const;

export const KERNEL_LABELS: Record<ResampleKernel, string> = {
  nearest: "Nearest neighbour",
  box: "Box / area average",
  bilinear: "Bilinear",
  catmull_rom: "Catmull-Rom (bicubic)",
  mitchell_netravali: "Mitchell-Netravali (bicubic)",
  lanczos2: "Lanczos 2",
  lanczos3: "Lanczos 3",
  magic_kernel_sharp2013: "Magic Kernel Sharp 2013",
  magic_kernel_sharp2021: "Magic Kernel Sharp 2021",
};

export const KERNEL_NOTES: Record<ResampleKernel, string> = {
  nearest:
    "No interpolation. Preserves exact sample values for integer-factor scaling; aliases badly otherwise.",
  box: "Averages the covered source area. The correct choice for large integer downscales.",
  bilinear: "Cheap and soft. Visible blur when downscaling by more than about half.",
  catmull_rom: "Bicubic with B=0, C=0.5. Sharper than Mitchell, with mild ringing.",
  mitchell_netravali: "Bicubic with B=1/3, C=1/3. Balanced blur and ringing; a safe default for photographs.",
  lanczos2: "Two-lobe windowed sinc. Sharp with less ringing than Lanczos 3.",
  lanczos3: "Three-lobe windowed sinc. Sharpest of the general kernels; can ring on hard edges.",
  magic_kernel_sharp2013: "Magic Kernel with the 2013 sharpening step.",
  magic_kernel_sharp2021:
    "Magic Kernel with the 2021 sharpening step; less ringing than Lanczos 3 at similar sharpness.",
};

export const ROUNDING_LABELS: Record<RoundingPolicy, string> = {
  nearest: "Round to nearest",
  floor: "Round down",
  ceil: "Round up",
};

export const ANCHOR_LABELS: Record<CropAnchor, string> = {
  center: "Centre",
  top_left: "Top left",
  top: "Top",
  top_right: "Top right",
  left: "Left",
  right: "Right",
  bottom_left: "Bottom left",
  bottom: "Bottom",
  bottom_right: "Bottom right",
  attention: "Attention (salience-weighted)",
};

export const COLOR_COPY = {
  /** The required distinction, shown at the top of the ICC actions. */
  assignVsConvert:
    "Assignment changes interpretation: the same samples are declared to mean something different. Conversion changes samples: values are transformed so the appearance is retained under the new profile. They are separate actions and are never combined implicitly.",
  softProofPreviewOnly:
    "Soft proofing is a preview operation. It changes what you see on screen and nothing about the exported file. It never converts the output to CMYK.",
  displayPathNote:
    "Previews are produced as tagged sRGB through one colour pipeline and handed to the webview, which lets the OS apply the monitor transform. Actual appearance depends on your display calibration and the OS/webview colour path.",
  cmykNote:
    "CMYK export is enabled only for destinations validated for it. No CMYK profile is bundled, because we cannot verify redistribution rights for the usual press profiles — supply your own.",
  hdrNote:
    "Compatible HDR signalling and auxiliary data are preserved where the destination supports them. Tone mapping happens only when you select an operator explicitly. This webview shows an SDR rendering; it is not reference HDR mastering.",
} as const;

export const ICC_ACTION_INFO: Record<IccAction["action"], { label: string; note: string }> = {
  preserve: {
    label: "Preserve",
    note: "Carry the source profile through unchanged. Untagged data stays untagged.",
  },
  assign: {
    label: "Assign to untagged data",
    note: "Declare a profile for data that has none. Samples are untouched; only the interpretation changes.",
  },
  convert: {
    label: "Convert to profile",
    note: "Transform samples into the destination profile with the chosen intent. Sample values change.",
  },
  strip: {
    label: "Strip profile",
    note: "Remove the profile without transforming samples. Consumers will guess, usually sRGB — appearance can shift.",
  },
  embed: {
    label: "Embed profile",
    note: "Write the chosen profile into the output without transforming samples. Use only when the data really is in that space.",
  },
};

export const INTENT_INFO: Record<RenderingIntent, { label: string; note: string }> = {
  perceptual: {
    label: "Perceptual",
    note: "Compresses the whole gamut smoothly. Good for photographs into smaller gamuts; shifts in-gamut colours too.",
  },
  relative_colorimetric: {
    label: "Relative colorimetric",
    note: "Keeps in-gamut colours exact and clips out-of-gamut ones, after adapting white to the destination white point.",
  },
  saturation: {
    label: "Saturation",
    note: "Favours vivid colour over accuracy. Intended for business graphics, not photographs.",
  },
  absolute_colorimetric: {
    label: "Absolute colorimetric",
    note: "Keeps absolute colorimetry including the source white point, so paper white is simulated rather than mapped.",
  },
};

export const BPC_NOTE =
  "Black point compensation scales the darkest tone of the source onto the darkest tone of the destination, avoiding blocked-up shadows. It applies to relative colorimetric and perceptual conversions.";

export const UNTAGGED_RGB_INFO: Record<UntaggedRgbPolicy, string> = {
  assume_srgb: "Treat untagged RGB as sRGB. Correct for most web content.",
  assume_selected: "Treat untagged RGB as the profile selected below.",
  refuse_conversion:
    "Refuse to convert untagged RGB. Conversions fail with an explanation instead of guessing.",
};

/**
 * Exact field definitions for each metadata policy (brief §7). ICC and required colour
 * interpretation are handled by the colour section, never by these policies.
 */
export const METADATA_POLICY_INFO: Record<
  MetadataPolicy["policy"],
  { label: string; keeps: string[]; drops: string[]; note: string }
> = {
  preserve_compatible: {
    label: "Preserve compatible metadata",
    keeps: [
      "EXIF technical fields the destination can carry",
      "XMP and IPTC blocks",
      "Attribution and descriptive fields",
      "Camera make/model, lens, exposure",
      "GPS coordinates",
      "Serial numbers and maker notes",
      "Capture and modification timestamps",
    ],
    drops: [
      "Embedded thumbnails (regenerated or dropped — never copied stale)",
      "Dimension and orientation fields that transformation made stale (rewritten)",
      "Blocks the destination format cannot carry (reported)",
    ],
    note: "The most faithful policy. It keeps GPS, serial numbers and maker notes, so it is not privacy-safe.",
  },
  privacy_safe: {
    label: "Privacy-safe",
    keeps: [
      "Orientation and colour-relevant technical fields",
      "Copyright, creator and licence fields",
      "Descriptive title, caption and keywords",
    ],
    drops: [
      "GPS position, altitude and timestamps",
      "Camera and lens serial numbers, body IDs, owner name",
      "Maker notes (opaque vendor blocks that can contain anything)",
      "Embedded thumbnails",
      "Software and edit-history fields",
      "Capture timestamps, when the timestamp option is enabled",
    ],
    note: "Removes fields that identify a person, a device or a place. Capture timestamps are kept unless you also drop them.",
  },
  attribution_only: {
    label: "Copyright / attribution only",
    keeps: [
      "Copyright notice and rights statement",
      "Creator, credit line and contact",
      "Licence URL",
      "Orientation and colour-relevant technical fields",
    ],
    drops: [
      "Everything else, including all camera, lens, GPS, timestamp, descriptive and history fields",
      "Embedded thumbnails and maker notes",
    ],
    note: "The smallest policy that still identifies the rights holder.",
  },
  custom: {
    label: "Custom selection",
    keeps: ["Exactly the field groups you select"],
    drops: ["Every group you do not select"],
    note: "Orientation and colour-relevant technical fields are always retained, because dropping them changes how the image is displayed.",
  },
  strip_optional: {
    label: "Strip optional metadata",
    keeps: [
      "Only what the destination needs to display the image correctly: orientation and colour interpretation",
    ],
    drops: ["All EXIF, XMP, IPTC, native text chunks, thumbnails and maker notes"],
    note: "The ICC profile is governed by the colour section; this policy does not remove it.",
  },
};

export const METADATA_GROUP_INFO: Record<MetadataGroup, { label: string; note: string }> = {
  exif_technical: {
    label: "EXIF technical",
    note: "Exposure, aperture, ISO, focal length, flash, metering.",
  },
  timestamps: {
    label: "Timestamps",
    note: "DateTimeOriginal, CreateDate, ModifyDate and sub-second variants.",
  },
  camera_make_model: { label: "Camera make and model", note: "Manufacturer and model name of the body." },
  lens_info: { label: "Lens information", note: "Lens make, model and focal-length range." },
  serials_and_ids: {
    label: "Serial numbers and IDs",
    note: "Body serial, lens serial, owner name, unique image ID.",
  },
  gps: { label: "GPS", note: "Latitude, longitude, altitude, GPS timestamp, and any location name fields." },
  maker_note: {
    label: "Maker notes",
    note: "Opaque vendor blocks. They can contain serials, GPS and thumbnails; they are never rewritten, only kept or dropped.",
  },
  thumbnail: {
    label: "Embedded thumbnail",
    note: "A stale thumbnail is never copied — it is regenerated or dropped.",
  },
  attribution: { label: "Attribution and rights", note: "Copyright, creator, credit, licence, contact." },
  descriptive: { label: "Descriptive", note: "Title, caption, keywords, subject, ratings." },
  edit_history: { label: "Edit history", note: "XMP history, derived-from and document IDs." },
  native_text: {
    label: "Native text chunks",
    note: "PNG tEXt/iTXt, GIF comments, WebP XMP text and similar.",
  },
  software: { label: "Software", note: "Processing-software and host-application names." },
};

export const METADATA_COPY = {
  sidecarNote:
    "The sidecar is a JSON file written next to the output containing every metadata block found in the source, including opaque blocks as base64. It is a record of what was in the original, not a re-import path.",
  staleFieldsNote:
    "Dimension, orientation and thumbnail fields are rewritten or discarded after any transformation that made them wrong. Old thumbnails and incompatible opaque blocks are never blindly copied.",
  droppedReportNote:
    "The dropped-field report lists every field that was kept, rewritten, dropped or moved to the sidecar, with the reason.",
} as const;

export const PREPROCESS_COPY = {
  defaultOff: "All preprocessing is off by default. Every operation here changes samples.",
  orderNote:
    "The order is fixed and deterministic: orientation, crop, denoise, resize, sharpen, colour convert, encode. Denoising before resizing avoids amplifying noise; sharpening after resizing compensates for filter softening.",
  costNote:
    "Non-local-means is far more expensive than bilateral — cost grows with the search window squared. The measured cost per megapixel for this build is in About › Codec Capabilities.",
  maskNote:
    "Protection masks exclude regions from preprocessing. They do not alter the encoder's quantisation model: JPEG has no per-region quantiser that preprocessing masks could reach. Codec ROI quantisation is offered only for backends with a tested mapping.",
} as const;

export const LOCK_INFO: Record<keyof Locks, { label: string; note: string }> = {
  samples: {
    label: "Preserve samples exactly",
    note: "Rejects resize, denoise, sharpen, palette conversion, precision reduction, gamut conversion, alpha flattening and lossy chroma. Verified numerically at source precision after export.",
  },
  alpha: {
    label: "Preserve alpha",
    note: "Rejects flattening, alpha quality below lossless, alpha thresholding, and any change of alpha association.",
  },
  metadata: {
    label: "Lock metadata policy",
    note: "Pins the metadata policy to preserve-compatible so a preset or format switch cannot quietly strip fields.",
  },
  geometry: {
    label: "Lock geometry",
    note: "Rejects crop, resize and orientation changes. Density changes are metadata and remain allowed.",
  },
};

export const COLLISION_INFO: Record<CollisionPolicy, { label: string; note: string }> = {
  skip: { label: "Skip", note: "Leave the existing file alone and record the item as skipped." },
  rename: {
    label: "Rename",
    note: "Append a numeric suffix until the name is free. The default: nothing is lost.",
  },
  overwrite: {
    label: "Overwrite",
    note: "Replace the existing file. Preflight lists every affected path and requires explicit confirmation.",
  },
  backup: {
    label: "Backup then overwrite",
    note: "Rename the existing file to a .bak sibling first, then write the new output.",
  },
};

export const COMPARISON_BASIS_INFO = {
  compression_only: {
    label: "Compression only",
    note: "Compares the decoded output against the processed pre-encode reference. Shows what the encoder cost you, with resizing and denoising excluded because both references already include them.",
  },
  total_processing_change: {
    label: "Total processing change",
    note: "Compares the decoded output against the original mapped to the same geometry. Includes resizing, denoising, sharpening and colour conversion as well as the encode.",
  },
} as const;
