//! Quality metrics and Optimize-to-Target.

use crate::format::EngineId;
use crate::settings::ExportSettings;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Which reference the comparison used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "metrics.ts")]
pub enum ComparisonBasis {
    /// Decoded output vs processed pre-encode reference (compression-only change).
    CompressionOnly,
    /// Decoded output vs original mapped to the common geometry (total processing change).
    TotalProcessingChange,
}

/// Extent of the analysed area.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export, export_to = "metrics.ts")]
pub enum AnalysisExtent {
    /// Full image.
    FullImage,
    /// A crop rectangle.
    Crop {
        /// Rectangle.
        rect: crate::geometry::CropRect,
    },
    /// A selected protection region (by id).
    Region {
        /// Region id.
        region_id: String,
    },
    /// Sampled tiles (not a canonical full-image score).
    Sampled {
        /// Tile count.
        tiles: u32,
    },
}

/// Background for compositing transparent pixels before SDR metrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export, export_to = "metrics.ts")]
pub enum CompositeBackground {
    /// Black.
    Black,
    /// White.
    White,
    /// Custom sRGB.
    Custom {
        /// RGB.
        rgb: [u8; 3],
    },
}

/// Metric identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "metrics.ts")]
pub enum MetricId {
    /// SSIMULACRA2 (higher is better; 100 = identical; libjxl 0.12.0 `ssimulacra2` tool).
    Ssimulacra2,
    /// Butteraugli max distance (lower is better; libjxl 0.12.0 `butteraugli_main`, 3-norm also reported).
    Butteraugli,
    /// PSNR in dB over sRGB 8-bit (built-in; higher is better).
    Psnr,
}

/// What the display pipeline did with a high-dynamic-range source before the buffers in
/// [`MetricsBuffers`] were produced.
///
/// SSIMULACRA2 and Butteraugli are SDR metrics. Feeding them HDR-referred samples produces
/// a number that means nothing, so `measure` refuses [`SdrPathStatus::HdrUnmapped`] with a
/// structured error instead of scoring it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export, export_to = "metrics.ts")]
pub enum SdrPathStatus {
    /// The source was SDR; the buffers are the ordinary display-referred sRGB result.
    Sdr,
    /// The source was HDR and an explicit [`crate::color::HdrPolicy`] mapped it to SDR.
    /// The scores describe the mapped image, which is what the user sees.
    HdrMappedToSdr {
        /// Name of the policy that was applied, restated from the settings.
        policy: String,
    },
    /// The source was HDR and no SDR mapping was chosen. Metrics are refused.
    HdrUnmapped {
        /// Why no mapping exists (restated, never guessed).
        reason: String,
    },
}

/// The pixel buffers a metrics request compares.
///
/// Supplied by the caller from the [`crate::preview::PreviewResult`] whose `cache_key` the
/// request names — `measure` never guesses which scratch files belong to a cache key, and
/// the raw buffers on disk carry no geometry of their own.
///
/// All three buffers must share width and height (the preview produces them at the common
/// geometry); `measure` refuses them otherwise.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "metrics.ts")]
pub struct MetricsBuffers {
    /// The decoded encoded artifact — what a viewer will actually see.
    pub output_display: crate::preview::PixelBufferDesc,
    /// The processed pre-encode reference (basis [`ComparisonBasis::CompressionOnly`]).
    pub reference_display: crate::preview::PixelBufferDesc,
    /// The original at the common geometry (basis [`ComparisonBasis::TotalProcessingChange`]).
    pub original_display: crate::preview::PixelBufferDesc,
    /// What happened to an HDR source on the way to these buffers.
    pub sdr_path: SdrPathStatus,
    /// Pixel rectangle for [`AnalysisExtent::Region`], resolved by the caller from the
    /// region id. Ignored for the other extents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region_rect: Option<crate::geometry::CropRect>,
}

/// One named component of a metric that has more than one number (PSNR per channel).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "metrics.ts")]
pub struct MetricComponent {
    /// Component name ("R", "G", "B", "luma", "rgb").
    pub name: String,
    /// Value in the metric's units.
    pub value: f64,
}

fn one() -> f64 {
    1.0
}

/// Metrics request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "metrics.ts")]
pub struct MetricsRequest {
    /// Monotonic request id.
    pub request_id: u64,
    /// Item id.
    pub item_id: String,
    /// Cache key of the preview artifact to score (must be an exact artifact for canonical scores).
    pub cache_key: String,
    /// Basis.
    pub basis: ComparisonBasis,
    /// Extent.
    pub extent: AnalysisExtent,
    /// Metrics to compute.
    pub metrics: Vec<MetricId>,
    /// Background for alpha compositing.
    pub background: CompositeBackground,
    /// Produce difference maps.
    pub difference_maps: Vec<DifferenceMapKind>,
    /// Buffers to compare (added by workstream F; see `docs/dev/handoffs.md` § F).
    /// `None` makes the request unserviceable: `measure` returns a structured
    /// `ProtocolError` naming the missing field rather than inventing an artifact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffers: Option<MetricsBuffers>,
    /// Display amplification for the absolute-difference maps: the displayed value is
    /// `raw * amplification`, clamped. `None` means 1.0 (raw). The legend on each map
    /// reports the amplification that was used, so an amplified map is never mistaken
    /// for a measurement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map_amplification: Option<f64>,
}

/// Difference map kinds — each is a distinct diagnostic with its own legend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "metrics.ts")]
pub enum DifferenceMapKind {
    /// Real Butteraugli distance map from `butteraugli_main --distmap`.
    Butteraugli,
    /// Absolute RGB difference (max over channels), sRGB 8-bit.
    AbsRgb,
    /// Absolute luma difference (Rec.709 Y of sRGB), 8-bit.
    AbsLuma,
    /// Absolute chroma difference (Cb/Cr magnitude), 8-bit.
    AbsChroma,
    /// Alpha difference.
    Alpha,
}

/// One metric score.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "metrics.ts")]
pub struct MetricScore {
    /// Metric.
    pub metric: MetricId,
    /// Value.
    pub value: f64,
    /// Secondary value (Butteraugli 3-norm).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary: Option<f64>,
    /// Engine + version that produced it.
    pub engine: EngineId,
    /// Engine version string.
    pub engine_version: String,
    /// Direction note ("higher is better").
    pub direction: String,
    /// Extent analysed.
    pub extent: AnalysisExtent,
    /// Preprocessing convention ("composited on black, sRGB 8-bit PNG, intensity target 80 nits").
    pub convention: String,
    /// Per-component values when the metric has more than one number (PSNR per channel).
    /// Empty for single-valued metrics.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<MetricComponent>,
    /// Honest qualification of this particular value (sample-identical inputs, a mean over
    /// sampled tiles, …). Never a guess.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// A difference map artifact.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "metrics.ts")]
pub struct DifferenceMap {
    /// Kind.
    pub kind: DifferenceMapKind,
    /// Display buffer (false-colour or grayscale, sRGB 8-bit).
    pub display: crate::preview::PixelBufferDesc,
    /// Legend: min value, max value, units.
    pub legend_min: f64,
    /// Legend max.
    pub legend_max: f64,
    /// Units.
    pub units: String,
    /// Display amplification applied to the raw values before colouring
    /// (`displayed = raw * amplification`, clamped). 1.0 = raw.
    #[serde(default = "one")]
    pub amplification: f64,
    /// What the colours mean, restated ("grayscale ramp over the legend range",
    /// "heat map produced by butteraugli_main"). Never invented.
    #[serde(default)]
    pub colouring: String,
}

/// Metrics result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "metrics.ts")]
pub struct MetricsResult {
    /// Request id echoed.
    pub request_id: u64,
    /// Item id.
    pub item_id: String,
    /// Basis.
    pub basis: ComparisonBasis,
    /// Scores.
    pub scores: Vec<MetricScore>,
    /// Maps.
    pub maps: Vec<DifferenceMap>,
    /// Notes (HDR handled as..., alpha composited on...).
    pub notes: Vec<String>,
    /// Wall time in ms.
    pub elapsed_ms: u64,
    /// Human-readable scope of every score in this result: "full image (1024x768)",
    /// "crop 100,100 256x256", "region 'face' 40,10 90x90", "sampled: 9 tiles of 256x256".
    #[serde(default)]
    pub scope: String,
}

/// Optimize-to-Target constraints.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "metrics.ts")]
pub struct TargetConstraints {
    /// Maximum bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
    /// Minimum measured quality (metric + threshold).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_quality: Option<(MetricId, f64)>,
    /// Maximum candidate encodes (work budget).
    pub max_candidates: u32,
    /// Maximum wall seconds.
    pub max_seconds: u32,
    /// Basis for quality measurement.
    pub basis: ComparisonBasis,
}

/// Target search request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "metrics.ts")]
pub struct TargetSearchRequest {
    /// Request id.
    pub request_id: u64,
    /// Item id.
    pub item_id: String,
    /// Base settings; the search varies the primary quality parameter of `encode`.
    pub base_settings: ExportSettings,
    /// Constraints.
    pub constraints: TargetConstraints,
}

/// One evaluated candidate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "metrics.ts")]
pub struct TargetCandidate {
    /// Settings used.
    pub settings: ExportSettings,
    /// Bytes of the complete artifact.
    pub bytes: u64,
    /// Scores measured.
    pub scores: Vec<MetricScore>,
    /// Encode + measure time in ms.
    pub elapsed_ms: u64,
    /// Meets all constraints.
    pub feasible: bool,
    /// Cache key of the artifact (reusable for export).
    pub cache_key: String,
}

/// Target search result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "metrics.ts")]
pub struct TargetSearchResult {
    /// Request id.
    pub request_id: u64,
    /// Best verified feasible candidate, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best: Option<TargetCandidate>,
    /// All retained candidates.
    pub candidates: Vec<TargetCandidate>,
    /// True if no candidate met the constraints within the budget.
    pub infeasible: bool,
    /// Explanation of the search (monotonicity not assumed; bracketing steps taken).
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------------------------------
// Histograms (added by workstream B; see docs/dev/handoffs.md § B)
// ---------------------------------------------------------------------------------------

/// Which stage of the pipeline a histogram describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "metrics.ts")]
pub enum HistogramStage {
    /// The decoded source, before any processing.
    Source,
    /// The processed pre-encode reference (geometry, preprocessing and colour applied).
    Processed,
    /// The encoded artifact decoded again — what a viewer will actually see.
    DecodedOutput,
}

/// One channel of a histogram.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "metrics.ts")]
pub struct HistogramChannel {
    /// Channel label ("R", "G", "B", "A", "Y", "Gray", "C", "M", "Y", "K").
    pub name: String,
    /// Bin counts, low to high. Length equals `Histogram::bins`.
    pub counts: Vec<u64>,
    /// Samples at or below the lowest representable value.
    pub clipped_low: u64,
    /// Samples at or above the highest representable value.
    pub clipped_high: u64,
}

/// A histogram of one raster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "metrics.ts")]
pub struct Histogram {
    /// Stage this histogram describes.
    pub stage: HistogramStage,
    /// Number of bins per channel.
    pub bins: u32,
    /// Per-channel data, in storage order.
    pub channels: Vec<HistogramChannel>,
    /// True when the samples were mapped through the display pipeline to sRGB 8-bit
    /// first. False means the histogram is of source-referred samples at their own
    /// precision, in their own colour space.
    pub display_referred: bool,
    /// Description of the space the counts live in ("source samples, embedded profile",
    /// "display-referred sRGB 8-bit"). Never invented: it restates what was done.
    pub interpretation: String,
    /// Total pixels counted.
    pub pixels: u64,
}

/// Histograms for the three comparison references shown together in the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "metrics.ts")]
pub struct HistogramSet {
    /// Decoded source.
    pub source: Histogram,
    /// Processed pre-encode reference.
    pub processed: Histogram,
    /// Decoded output, when an encoded artifact exists (exact previews and exports).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decoded_output: Option<Histogram>,
}
