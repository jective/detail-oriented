//! Geometry: dimensions, density, orientation, resampling, cropping.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Density unit as stored in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "geometry.ts")]
pub enum DensityUnit {
    /// Pixels per inch.
    PerInch,
    /// Pixels per centimetre.
    PerCm,
    /// Pixels per metre (PNG pHYs).
    PerMeter,
    /// Ratio only, no physical unit (JFIF units=0, TIFF ResolutionUnit=1).
    NoUnit,
}

/// Explicit density. Unknown remains unknown: the whole struct is optional in `ImageInfo`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "geometry.ts")]
pub struct Density {
    /// Horizontal density in `unit`.
    pub x: f64,
    /// Vertical density in `unit`.
    pub y: f64,
    /// Unit.
    pub unit: DensityUnit,
}

impl Density {
    /// Convert to pixels per inch, if the unit is physical.
    pub fn to_ppi(&self) -> Option<(f64, f64)> {
        match self.unit {
            DensityUnit::PerInch => Some((self.x, self.y)),
            DensityUnit::PerCm => Some((self.x * 2.54, self.y * 2.54)),
            DensityUnit::PerMeter => Some((self.x * 0.0254, self.y * 0.0254)),
            DensityUnit::NoUnit => None,
        }
    }
}

/// EXIF orientation 1–8 as stored, or unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "geometry.ts")]
pub struct Orientation(pub u8);

impl Orientation {
    /// Identity.
    pub const NORMAL: Orientation = Orientation(1);
    /// True if this orientation swaps width and height.
    pub fn swaps_dimensions(self) -> bool {
        matches!(self.0, 5..=8)
    }
    /// True for a valid EXIF value.
    pub fn is_valid(self) -> bool {
        (1..=8).contains(&self.0)
    }
}

/// Resampling kernels. Each variant names the exact filter implemented; adapters must
/// not substitute silently. `supported_by` in the registry lists engines per kernel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "geometry.ts")]
pub enum ResampleKernel {
    /// Nearest neighbour.
    Nearest,
    /// Box / area averaging (libvips `shrink`/`reduce` with box kernel; exact for integer factors).
    Box,
    /// Bilinear (triangle).
    Bilinear,
    /// Bicubic, Catmull-Rom spline (B=0, C=0.5).
    CatmullRom,
    /// Bicubic, Mitchell–Netravali (B=1/3, C=1/3).
    MitchellNetravali,
    /// Bicubic, Keys cubic as implemented by libvips `cubic` (B=0, C=0.5 — same as Catmull-Rom).
    /// Kept distinct only when the engine's implementation differs; the registry states which.
    Lanczos2,
    /// Lanczos, a=3 (libvips default).
    #[default]
    Lanczos3,
    /// Magic Kernel Sharp 2013 (libvips `mks2013`).
    MagicKernelSharp2013,
    /// Magic Kernel Sharp 2021 (libvips `mks2021`).
    MagicKernelSharp2021,
}

/// Resize target specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, Default)]
#[serde(tag = "mode", rename_all = "snake_case")]
#[ts(export, export_to = "geometry.ts")]
pub enum ResizeMode {
    /// No resampling.
    #[default]
    None,
    /// Absolute pixel dimensions. Either may be omitted to keep aspect.
    Absolute {
        /// Target width in pixels.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        /// Target height in pixels.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
        /// Lock aspect ratio (if both given and locked, `fit` decides).
        aspect_lock: bool,
    },
    /// Percentage scale (100 = unchanged).
    Percent {
        /// Scale percentage.
        percent: f64,
    },
    /// Long edge to N pixels.
    LongEdge {
        /// Pixels.
        pixels: u32,
    },
    /// Short edge to N pixels.
    ShortEdge {
        /// Pixels.
        pixels: u32,
    },
    /// Fit within a box, preserving aspect.
    FitWithin {
        /// Box width.
        width: u32,
        /// Box height.
        height: u32,
    },
    /// Fill a box and crop the overflow.
    FillAndCrop {
        /// Box width.
        width: u32,
        /// Box height.
        height: u32,
        /// Crop anchor.
        anchor: CropAnchor,
    },
    /// Physical size at a given density (e.g. 10×15 cm at 300 ppi). Resamples.
    Physical {
        /// Width in `unit`.
        width: f64,
        /// Height in `unit`.
        height: f64,
        /// Unit for width/height.
        unit: LengthUnit,
        /// Density in pixels per inch.
        ppi: f64,
    },
}

/// Physical length unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "geometry.ts")]
pub enum LengthUnit {
    /// Inches.
    Inch,
    /// Millimetres.
    Mm,
    /// Centimetres.
    Cm,
}

/// Crop anchor for fill-and-crop and explicit crops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "geometry.ts")]
pub enum CropAnchor {
    /// Centre.
    #[default]
    Center,
    /// Top-left.
    TopLeft,
    /// Top.
    Top,
    /// Top-right.
    TopRight,
    /// Left.
    Left,
    /// Right.
    Right,
    /// Bottom-left.
    BottomLeft,
    /// Bottom.
    Bottom,
    /// Bottom-right.
    BottomRight,
    /// libvips attention-based smart crop (documented as content-dependent).
    Attention,
}

/// Rounding policy when target dimensions are fractional.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "geometry.ts")]
pub enum RoundingPolicy {
    /// Round to nearest.
    #[default]
    Nearest,
    /// Floor.
    Floor,
    /// Ceil.
    Ceil,
}

/// Explicit crop rectangle in source pixels (after orientation is applied).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "geometry.ts")]
pub struct CropRect {
    /// Left.
    pub x: u32,
    /// Top.
    pub y: u32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

/// Density (metadata only) change. Changing DPI alone never changes pixel dimensions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, Default)]
#[serde(tag = "mode", rename_all = "snake_case")]
#[ts(export, export_to = "geometry.ts")]
pub enum DensityChange {
    /// Keep the source density (or absence).
    #[default]
    Preserve,
    /// Set an explicit density.
    Set {
        /// Horizontal density.
        x: f64,
        /// Vertical density.
        y: f64,
        /// Unit.
        unit: DensityUnit,
    },
    /// Remove density information where the format allows.
    Remove,
}

/// Orientation handling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "geometry.ts")]
pub enum OrientationPolicy {
    /// Apply EXIF orientation to pixels exactly once and write orientation=1.
    #[default]
    Apply,
    /// Keep pixels as stored and preserve the orientation tag (only where the destination can carry it).
    PreserveTag,
}

/// Geometry section of export settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, Default)]
#[ts(export, export_to = "geometry.ts")]
pub struct GeometrySettings {
    /// Orientation handling.
    pub orientation: OrientationPolicy,
    /// Optional crop (before resize).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<CropRect>,
    /// Resize.
    pub resize: ResizeMode,
    /// Kernel for resampling.
    pub kernel: ResampleKernel,
    /// Rounding policy for fractional targets.
    pub rounding: RoundingPolicy,
    /// Density change (metadata).
    pub density: DensityChange,
    /// Allow upscaling (default off: a "print 300 DPI" preset must never imply added detail).
    pub allow_upscale: bool,
    /// Premultiply alpha during filtering to avoid fringes (ignored on strict lossless paths).
    pub premultiply_for_filtering: bool,
}
