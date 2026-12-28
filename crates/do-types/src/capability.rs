//! Runtime capability registry types. Populated by probing the compiled/bundled
//! engines at startup (never hard-coded), then used to drive settings visibility,
//! validation, presets, export preflight and the About › Codec Capabilities view.

use crate::format::{EngineId, Format};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use ts_rs::TS;

/// How an engine is integrated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "capability.ts")]
pub enum EngineKind {
    /// Linked into the worker process (static or dynamic library).
    InProcess,
    /// Separate bundled executable managed by the app (argument arrays only).
    HelperProcess,
}

/// Probed engine information.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "capability.ts")]
pub struct EngineInfo {
    /// Engine identifier.
    pub id: EngineId,
    /// Display name.
    pub name: String,
    /// Version string as reported by the engine itself at runtime.
    pub version: String,
    /// Integration kind.
    pub kind: EngineKind,
    /// SPDX license expression of the engine as bundled.
    pub license: String,
    /// Whether the engine was found and probed successfully in this installation.
    pub available: bool,
    /// If unavailable or gated, the exact reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
    /// Absolute path of the helper executable or shared library actually loaded (diagnostics).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// Pixel models a format contract can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "capability.ts")]
pub enum PixelModel {
    /// Single channel.
    Gray,
    /// Gray with alpha.
    GrayAlpha,
    /// Three channel RGB.
    Rgb,
    /// RGB with alpha.
    Rgba,
    /// Four channel CMYK (no alpha).
    Cmyk,
    /// Indexed / palette.
    Indexed,
    /// YCbCr-coded (JPEG family, lossy WebP/AVIF/HEIC); user-visible as RGB.
    Ycbcr,
}

/// Sample precision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "capability.ts")]
pub enum SamplePrecision {
    /// Sub-byte (1/2/4 bit) integer.
    Int1,
    /// 2-bit integer.
    Int2,
    /// 4-bit integer.
    Int4,
    /// 8-bit integer.
    Int8,
    /// 10-bit integer.
    Int10,
    /// 12-bit integer.
    Int12,
    /// 16-bit integer.
    Int16,
    /// 32-bit integer.
    Int32,
    /// 16-bit float.
    Float16,
    /// 32-bit float.
    Float32,
}

/// Levels of support for one dimension of a contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "capability.ts")]
pub enum Support {
    /// Implemented, tested, available in this build.
    Supported,
    /// Format allows it, but the bundled engine does not implement it.
    NotInEngine,
    /// The format itself cannot represent it.
    NotInFormat,
    /// Implemented but gated by a named constraint (see `note`).
    Gated,
}

/// A support statement with an explanatory note.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "capability.ts")]
pub struct SupportNote {
    /// Level.
    pub support: Support,
    /// Explanation (why not, what constraint, what variant).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl SupportNote {
    /// Supported without note.
    pub fn yes() -> Self {
        Self {
            support: Support::Supported,
            note: None,
        }
    }
    /// Supported with note.
    pub fn yes_note(n: impl Into<String>) -> Self {
        Self {
            support: Support::Supported,
            note: Some(n.into()),
        }
    }
    /// Not in format.
    pub fn not_in_format(n: impl Into<String>) -> Self {
        Self {
            support: Support::NotInFormat,
            note: Some(n.into()),
        }
    }
    /// Not in engine.
    pub fn not_in_engine(n: impl Into<String>) -> Self {
        Self {
            support: Support::NotInEngine,
            note: Some(n.into()),
        }
    }
    /// Gated.
    pub fn gated(n: impl Into<String>) -> Self {
        Self {
            support: Support::Gated,
            note: Some(n.into()),
        }
    }
}

/// Metadata classes a format can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "capability.ts")]
pub enum MetadataKind {
    /// EXIF (TIFF-structured) block.
    Exif,
    /// XMP packet.
    Xmp,
    /// IPTC-IIM.
    Iptc,
    /// Embedded ICC profile.
    Icc,
    /// Coding-independent code points (colour primaries / transfer / matrix).
    Cicp,
    /// Format-native text chunks/tags (PNG tEXt, TIFF ImageDescription, …).
    NativeText,
    /// Embedded thumbnail.
    Thumbnail,
    /// Gain map / HDR auxiliary image.
    GainMap,
}

/// One side (decode or encode) of a format contract for a given engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "capability.ts")]
pub struct SideContract {
    /// Engines that implement this side, in preference order.
    pub engines: Vec<EngineId>,
    /// Pixel models supported.
    pub pixel_models: Vec<PixelModel>,
    /// Sample precisions supported.
    pub precisions: Vec<SamplePrecision>,
    /// Alpha channel support.
    pub alpha: SupportNote,
    /// Premultiplied-alpha handling statement.
    pub premultiplied_alpha: SupportNote,
    /// Animation (frame sequence with timing).
    pub animation: SupportNote,
    /// Multi-page (independent images in one container).
    pub pages: SupportNote,
    /// Layers (composited editable layers).
    pub layers: SupportNote,
    /// Metadata kinds preserved/written.
    pub metadata: Vec<MetadataKind>,
    /// ICC profile handling statement.
    pub icc: SupportNote,
    /// HDR / wide-gamut signaling statement.
    pub hdr: SupportNote,
    /// Sample-exact lossless statement (for encode: can this side produce a verified lossless output).
    pub lossless: SupportNote,
    /// Maximum width/height honoured by this build (engine or app limit).
    pub max_dimension: u32,
    /// Free-form documented limitations.
    pub limitations: Vec<String>,
}

/// Full contract for one format.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "capability.ts")]
pub struct FormatCapability {
    /// Format.
    pub format: Format,
    /// Decode side, if any engine decodes this format in this build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decode: Option<SideContract>,
    /// Encode side, if any engine encodes this format in this build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encode: Option<SideContract>,
    /// Variants explicitly not decodable/encodable, with reasons (shown before destructive work).
    pub unsupported_variants: Vec<String>,
    /// Whether the encoder is gated, and the exact constraint if so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encode_gate: Option<String>,
}

/// Valid range of a numeric parameter as probed from the engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "capability.ts")]
pub struct NumericRange {
    /// Minimum inclusive.
    pub min: f64,
    /// Maximum inclusive.
    pub max: f64,
    /// Step (1.0 for integers).
    pub step: f64,
    /// Engine default.
    pub default: f64,
}

/// Description of a single parameter as exposed by an engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "capability.ts")]
pub struct ParameterSpec {
    /// Stable key matching the field name in the tagged params struct.
    pub key: String,
    /// Display label.
    pub label: String,
    /// Units ("quality 1–100", "Butteraugli distance", "iterations", "px").
    pub units: String,
    /// Range for numeric parameters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<NumericRange>,
    /// Allowed values for enumerated parameters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    /// Which engines honour it.
    pub engines: Vec<EngineId>,
    /// Interaction notes ("ignored when lossless", "requires progressive").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interactions: Vec<String>,
    /// Practical effect description.
    pub effect: String,
    /// Engine field/flag this maps to (documentation of the real mapping).
    pub maps_to: String,
}

/// Snapshot of everything the app can do in this installation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "capability.ts")]
pub struct CapabilityRegistry {
    /// Application version that produced this snapshot.
    pub app_version: String,
    /// Target triple of the worker binary.
    pub target: String,
    /// Probed engines.
    pub engines: Vec<EngineInfo>,
    /// Per-format contracts (keyed by format).
    pub formats: Vec<FormatCapability>,
    /// Per-format parameter specs (keyed by format serde name).
    pub parameters: BTreeMap<String, Vec<ParameterSpec>>,
    /// Global resource limits in force.
    pub limits: ResourceLimits,
    /// ISO-8601 time the probe ran.
    pub probed_at: String,
}

impl CapabilityRegistry {
    /// Find a format contract.
    pub fn format(&self, f: Format) -> Option<&FormatCapability> {
        self.formats.iter().find(|c| c.format == f)
    }
    /// Find an engine.
    pub fn engine(&self, id: EngineId) -> Option<&EngineInfo> {
        self.engines.iter().find(|e| e.id == id)
    }
    /// True if the format can be encoded (not gated) in this build.
    pub fn can_encode(&self, f: Format) -> bool {
        self.format(f)
            .map(|c| c.encode.is_some() && c.encode_gate.is_none())
            .unwrap_or(false)
    }
    /// True if the format can be decoded in this build.
    pub fn can_decode(&self, f: Format) -> bool {
        self.format(f).map(|c| c.decode.is_some()).unwrap_or(false)
    }
}

/// Hard limits enforced by the workers. Defaults are documented in docs/user/limits.md.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "capability.ts")]
pub struct ResourceLimits {
    /// Maximum width or height in pixels.
    pub max_dimension: u32,
    /// Maximum decoded samples (width × height × channels × frames) per image.
    pub max_samples: u64,
    /// Maximum embedded metadata bytes accepted from an input.
    pub max_metadata_bytes: u64,
    /// Maximum animation frames / pages.
    pub max_frames: u32,
    /// Maximum SVG nesting / use recursion depth.
    pub max_svg_recursion: u32,
    /// Maximum decompressed bytes from a single compressed stream.
    pub max_decompressed_bytes: u64,
    /// Maximum temporary disk use per job in bytes.
    pub max_temp_bytes: u64,
    /// Maximum wall-clock seconds for a single worker request.
    pub max_worker_seconds: u32,
    /// Maximum resident memory a worker may target (soft), bytes.
    pub worker_memory_budget: u64,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            max_dimension: 65_500,
            max_samples: 4_000_000_000,
            max_metadata_bytes: 64 * 1024 * 1024,
            max_frames: 10_000,
            max_svg_recursion: 32,
            max_decompressed_bytes: 8 * 1024 * 1024 * 1024,
            max_temp_bytes: 32 * 1024 * 1024 * 1024,
            max_worker_seconds: 3600,
            worker_memory_budget: 4 * 1024 * 1024 * 1024,
        }
    }
}
