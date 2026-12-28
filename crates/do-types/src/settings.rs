//! Complete export settings bundle, loss contracts, locks, preprocessing, masks.

use crate::color::ColorSettings;
use crate::geometry::GeometrySettings;
use crate::metadata::MetadataSettings;
use crate::params::EncodeParams;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The five loss/preservation modes, always shown in UI and reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "settings.ts")]
pub enum LossContract {
    /// Byte identity of the original file, established by digest.
    OriginalPreservation,
    /// JPEG → JXL with verified byte reconstruction of the original JPEG.
    ReversibleJpegStorage,
    /// Exact retained samples, channels, precision, alpha, interpretation.
    DecodedSampleLossless,
    /// May alter hidden RGB, representation or metadata; appearance preserved.
    AppearanceOptimization,
    /// Lossy, controlled by codec parameters and measured comparisons.
    #[default]
    VisuallySimilarLossy,
}

/// Independent locks with conflict validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, Default)]
#[ts(export, export_to = "settings.ts")]
pub struct Locks {
    /// Samples must be preserved exactly (rejects resize/denoise/sharpen/palette/precision/gamut changes/alpha flatten/lossy chroma).
    pub samples: bool,
    /// Alpha channel must be preserved (no flattening, no premultiply change).
    pub alpha: bool,
    /// Metadata policy locked to preserve-compatible.
    pub metadata: bool,
    /// Geometry locked (no crop/resize/orientation change).
    pub geometry: bool,
}

/// Bilateral denoise controls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "settings.ts")]
pub struct BilateralDenoise {
    /// Spatial sigma in pixels (0.5–10).
    pub sigma_spatial: f32,
    /// Range sigma in normalised sample units 0–1 (0.01–0.5).
    pub sigma_range: f32,
    /// Apply to luma.
    pub luma: bool,
    /// Apply to chroma (separately in YCbCr working space).
    pub chroma: bool,
}

/// Non-local-means denoise controls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "settings.ts")]
pub struct NlMeansDenoise {
    /// Filter strength h (0.01–0.5 normalised).
    pub strength: f32,
    /// Patch size (odd, 3–9).
    pub patch_size: u8,
    /// Search window (odd, 7–35).
    pub search_window: u8,
    /// Apply to luma.
    pub luma: bool,
    /// Apply to chroma.
    pub chroma: bool,
}

/// Denoise selection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, Default)]
#[serde(tag = "method", rename_all = "snake_case")]
#[ts(export, export_to = "settings.ts")]
pub enum Denoise {
    /// Off (default).
    #[default]
    Off,
    /// Bilateral.
    Bilateral(BilateralDenoise),
    /// Non-local means.
    NlMeans(NlMeansDenoise),
}

/// Unsharp mask.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "settings.ts")]
pub struct UnsharpMask {
    /// Amount 0–5 (1.0 = 100%).
    pub amount: f32,
    /// Radius in pixels (0.1–50) = Gaussian sigma.
    pub radius: f32,
    /// Threshold 0–1 normalised: minimum difference before sharpening applies.
    pub threshold: f32,
    /// Luma only.
    pub luma_only: bool,
}

/// Preprocessing (default off). Order is fixed and shown in the UI:
/// orientation → crop → denoise → resize → sharpen → colour convert → encode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, Default)]
#[ts(export, export_to = "settings.ts")]
pub struct Preprocess {
    /// Denoise.
    pub denoise: Denoise,
    /// Sharpen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharpen: Option<UnsharpMask>,
}

/// Protection mask polygon/rectangle region, in source pixel coordinates (after orientation).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "settings.ts")]
pub struct MaskRegion {
    /// Stable id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Polygon vertices (closed implicitly). Rectangles are 4 vertices.
    pub points: Vec<[f32; 2]>,
    /// Feather radius in pixels.
    pub feather_px: f32,
    /// Protection strength 0–1 (1 = fully exclude from preprocessing).
    pub strength: f32,
    /// Whether the region is enabled.
    pub enabled: bool,
}

/// Mask set attached to an item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, Default)]
#[ts(export, export_to = "settings.ts")]
pub struct ProtectionMasks {
    /// Regions.
    pub regions: Vec<MaskRegion>,
    /// Invert: protect everything except the regions.
    pub invert: bool,
}

/// How to handle multi-frame/multi-page/multi-layer sources.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "settings.ts")]
pub enum MultiImagePolicy {
    /// Preserve all frames/pages when the destination supports it; otherwise the item fails preflight.
    #[default]
    PreserveAll,
    /// Export a specific index (explicit user choice).
    SelectIndex,
    /// Export each frame/page as a separate file (`{index}` in the naming template).
    SeparateFiles,
}

/// Multi-image handling with the explicit index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, Default)]
#[ts(export, export_to = "settings.ts")]
pub struct MultiImageSettings {
    /// Policy.
    pub policy: MultiImagePolicy,
    /// Index for `SelectIndex`.
    pub index: u32,
}

/// Complete export settings for an item or a batch default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "settings.ts")]
pub struct ExportSettings {
    /// Schema version for persistence/migration.
    pub schema_version: u32,
    /// Declared loss contract (validated against everything else).
    pub contract: LossContract,
    /// Locks.
    pub locks: Locks,
    /// Encoder parameters (tagged by destination format).
    pub encode: EncodeParams,
    /// Geometry.
    pub geometry: GeometrySettings,
    /// Colour.
    pub color: ColorSettings,
    /// Metadata.
    pub metadata: MetadataSettings,
    /// Preprocessing.
    pub preprocess: Preprocess,
    /// Multi-image policy.
    pub multi_image: MultiImageSettings,
    /// Only write the output if it is smaller than the source (complete outputs compared; format conversion respected).
    pub only_keep_smaller: bool,
    /// Alpha flattening background (sRGB 8-bit) for destinations without alpha. None = fail instead of flattening.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flatten_rgb: Option<[u8; 3]>,
}

/// Current settings schema version.
pub const SETTINGS_SCHEMA_VERSION: u32 = 1;

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            schema_version: SETTINGS_SCHEMA_VERSION,
            contract: LossContract::VisuallySimilarLossy,
            locks: Locks::default(),
            encode: EncodeParams::Jpeg(Default::default()),
            geometry: GeometrySettings::default(),
            color: ColorSettings::default(),
            metadata: MetadataSettings::default(),
            preprocess: Preprocess::default(),
            multi_image: MultiImageSettings::default(),
            only_keep_smaller: false,
            flatten_rgb: None,
        }
    }
}

/// One entry of the export change summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "settings.ts")]
pub struct ChangeEntry {
    /// Category.
    pub category: ChangeCategory,
    /// Human summary ("4:2:0 chroma subsampling", "3000×2000 → 1500×1000 (Lanczos3)").
    pub summary: String,
    /// True if the change discards information relative to the decoded source.
    pub lossy: bool,
}

/// Change categories, in report order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "settings.ts")]
pub enum ChangeCategory {
    /// Geometry (orientation, crop, resize, density).
    Geometry,
    /// Chroma subsampling.
    Chroma,
    /// Quantisation (lossy coding).
    Quantization,
    /// Denoise.
    Denoise,
    /// Sharpening.
    Sharpening,
    /// Bit depth / precision.
    BitDepth,
    /// Gamut / colour conversion.
    Gamut,
    /// Alpha.
    Alpha,
    /// Metadata.
    Metadata,
    /// Frames / pages / layers.
    Frames,
    /// Palette reduction.
    Palette,
}

/// Export change summary produced by validation (before any work) and confirmed after export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, Default)]
#[ts(export, export_to = "settings.ts")]
pub struct ChangeSummary {
    /// Entries.
    pub entries: Vec<ChangeEntry>,
    /// Effective contract after validation (may be downgraded with explanation, never silently).
    pub effective_contract: LossContract,
    /// Explanations when the requested contract could not be honoured.
    pub contract_notes: Vec<String>,
}
