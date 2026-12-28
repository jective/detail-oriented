//! Per-codec tagged parameter schemas. Every field maps to a documented engine field;
//! see docs/user/parameter-mappings.md and the `ParameterSpec` entries produced by
//! `do-capabilities`.

use crate::format::{EngineId, Format};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Chroma subsampling choices for JPEG encoders. Only modes supported by encoder,
/// decoder, preview and tests are listed. (MozJPEG/libjpeg: 4:4:4, 4:2:2, 4:2:0, 4:4:0;
/// Jpegli: 4:4:4, 4:2:2, 4:2:0, 4:4:0.)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "params.ts")]
pub enum JpegChroma {
    /// 4:4:4 (no subsampling).
    Yuv444,
    /// 4:2:2 (horizontal half).
    Yuv422,
    /// 4:2:0 (default for photos).
    #[default]
    Yuv420,
    /// 4:4:0 (vertical half).
    Yuv440,
}

/// JPEG encoder engines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "params.ts")]
pub enum JpegEngine {
    /// MozJPEG (libjpeg-turbo fork) with trellis quantisation.
    #[default]
    Mozjpeg,
    /// Jpegli (libjpeg-compatible API, distance-based quantisation, XYB).
    Jpegli,
}

/// Quality specification for JPEG.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export, export_to = "params.ts")]
pub enum JpegQuality {
    /// libjpeg quality scale 1–100 (both engines; Jpegli maps quality → distance internally).
    Quality {
        /// 1–100.
        value: u8,
    },
    /// Jpegli Butteraugli distance target 0.01–25 (targets, not measured guarantees). Jpegli only.
    Distance {
        /// Distance.
        value: f32,
    },
}

impl Default for JpegQuality {
    fn default() -> Self {
        JpegQuality::Quality { value: 85 }
    }
}

/// MozJPEG quantisation table selection (`JINT_BASE_QUANT_TBL_IDX`; 0–8 per jcparam.c).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "params.ts")]
pub enum MozjpegQuantTable {
    /// 0: JPEG Annex K (default libjpeg).
    #[default]
    AnnexK,
    /// 1: Flat.
    Flat,
    /// 2: Custom, tuned for MS-SSIM (MozJPEG default when `quant_table` not set is 3? No — see mapping doc).
    MsSsimTuned,
    /// 3: ImageMagick table by N. Robidoux.
    ImageMagick,
    /// 4: PSNR-HVS-M tuned.
    PsnrHvsTuned,
    /// 5: Klein, Silverstein and Carney (1992).
    Klein1992,
    /// 6: Watson, Taylor and Borthwick (1997).
    Watson1997,
    /// 7: Ahumada, Watson, Peterson (1993).
    Ahumada1993,
    /// 8: Peterson, Ahumada and Watson (1993).
    Peterson1993,
}

impl MozjpegQuantTable {
    /// Numeric index passed to MozJPEG.
    pub fn index(self) -> i32 {
        match self {
            MozjpegQuantTable::AnnexK => 0,
            MozjpegQuantTable::Flat => 1,
            MozjpegQuantTable::MsSsimTuned => 2,
            MozjpegQuantTable::ImageMagick => 3,
            MozjpegQuantTable::PsnrHvsTuned => 4,
            MozjpegQuantTable::Klein1992 => 5,
            MozjpegQuantTable::Watson1997 => 6,
            MozjpegQuantTable::Ahumada1993 => 7,
            MozjpegQuantTable::Peterson1993 => 8,
        }
    }
}

/// Validated scan-script choices. These are the real scripts MozJPEG/libjpeg produce.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "params.ts")]
pub enum JpegScanScript {
    /// Baseline: single interleaved scan (non-progressive).
    Baseline,
    /// libjpeg `jpeg_simple_progression` standard progressive script.
    SimpleProgressive,
    /// MozJPEG optimised progression (`JBOOLEAN_OPTIMIZE_SCANS`): searches scan splits per component.
    #[default]
    MozjpegOptimizedScans,
}

/// MozJPEG-specific options (ignored by Jpegli; validated away by the registry).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "params.ts")]
pub struct MozjpegOptions {
    /// Trellis quantisation of AC coefficients (`JBOOLEAN_TRELLIS_QUANT`).
    pub trellis: bool,
    /// Trellis quantisation of DC coefficients (`JBOOLEAN_TRELLIS_QUANT_DC`).
    pub trellis_dc: bool,
    /// Trellis EOB optimisation (`JBOOLEAN_TRELLIS_EOB_OPT`).
    pub trellis_eob_opt: bool,
    /// Overshoot deringing (`JBOOLEAN_OVERSHOOT_DERINGING`).
    pub overshoot_deringing: bool,
    /// Quantisation table.
    pub quant_table: MozjpegQuantTable,
    /// Luma quality override (1–100). When set, `quality` applies to chroma only (`jpeg_set_quality` then per-component `jpeg_add_quant_table`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub luma_quality: Option<u8>,
    /// Chroma quality override (1–100).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chroma_quality: Option<u8>,
    /// Smoothing factor 0–100 (`smoothing_factor`).
    pub smoothing: u8,
    /// Restart interval in MCU rows (0 = none) (`restart_in_rows`).
    pub restart_interval: u16,
    /// DC scan optimisation (`JBOOLEAN_DC_SCAN_OPT_MODE` 0/1/2).
    pub dc_scan_opt_mode: u8,
}

impl Default for MozjpegOptions {
    fn default() -> Self {
        Self {
            trellis: true,
            trellis_dc: true,
            trellis_eob_opt: true,
            overshoot_deringing: true,
            quant_table: MozjpegQuantTable::ImageMagick,
            luma_quality: None,
            chroma_quality: None,
            smoothing: 0,
            restart_interval: 0,
            dc_scan_opt_mode: 1,
        }
    }
}

/// Jpegli-specific options (ignored by MozJPEG).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "params.ts")]
pub struct JpegliOptions {
    /// Adaptive quantisation (`--noadaptive_quantization` inverts; cjpegli default on).
    pub adaptive_quantization: bool,
    /// Encode in XYB colour space with an embedded XYB ICC profile (`--xyb`). Display
    /// correctness depends on the viewer honouring the ICC profile.
    pub xyb: bool,
    /// Standard quantisation tables instead of Jpegli's (`--std_quant`).
    pub std_quant: bool,
    /// Fixed Huffman tables without optimisation (`--fixed_code`, faster, larger).
    pub fixed_code: bool,
}

impl Default for JpegliOptions {
    fn default() -> Self {
        Self {
            adaptive_quantization: true,
            xyb: false,
            std_quant: false,
            fixed_code: false,
        }
    }
}

/// JPEG lossless coefficient transforms (jpegtran-style; MozJPEG `jpegtran` API).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, Default)]
#[ts(export, export_to = "params.ts")]
pub struct JpegLosslessTransform {
    /// Optimise Huffman tables (always lossless).
    pub optimize_coding: bool,
    /// Convert to progressive (lossless coefficient re-ordering).
    pub progressive: bool,
    /// Rotation in degrees (0/90/180/270). Exact only if dimensions are MCU multiples; otherwise
    /// `trim` decides whether edge blocks are dropped (image content is discarded and labelled so).
    pub rotate: u16,
    /// Horizontal flip.
    pub flip_h: bool,
    /// Vertical flip.
    pub flip_v: bool,
    /// Trim partial MCU edges when the transform would otherwise be inexact.
    pub trim: bool,
    /// Crop aligned to MCU boundaries (x,y snapped down; w,h snapped up). Content outside is discarded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<crate::geometry::CropRect>,
    /// Drop non-essential markers (COM/APPn) — metadata policy still governs EXIF/ICC.
    pub strip_markers: bool,
}

/// JPEG parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "params.ts")]
pub struct JpegParams {
    /// Engine.
    pub engine: JpegEngine,
    /// Quality/distance.
    pub quality: JpegQuality,
    /// Chroma subsampling. Ignored for grayscale output.
    pub chroma: JpegChroma,
    /// Force grayscale output (monochrome is a distinct decision).
    pub grayscale: bool,
    /// Scan script / progressive mode.
    pub scan_script: JpegScanScript,
    /// Optimise Huffman tables (`optimize_coding`).
    pub optimize_coding: bool,
    /// MozJPEG options.
    pub mozjpeg: MozjpegOptions,
    /// Jpegli options.
    pub jpegli: JpegliOptions,
    /// If the source is JPEG and no pixel operation is requested, apply a lossless transform instead of re-encoding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lossless_transform: Option<JpegLosslessTransform>,
}

impl Default for JpegParams {
    fn default() -> Self {
        Self {
            engine: JpegEngine::Mozjpeg,
            quality: JpegQuality::default(),
            chroma: JpegChroma::Yuv420,
            grayscale: false,
            scan_script: JpegScanScript::MozjpegOptimizedScans,
            optimize_coding: true,
            mozjpeg: MozjpegOptions::default(),
            jpegli: JpegliOptions::default(),
            lossless_transform: None,
        }
    }
}

/// PNG filter strategy exposed by OxiPNG (`oxipng::RowFilter` set).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "params.ts")]
pub enum PngFilter {
    /// None.
    None,
    /// Sub.
    Sub,
    /// Up.
    Up,
    /// Average.
    Average,
    /// Paeth.
    Paeth,
    /// OxiPNG heuristic: MinSum.
    MinSum,
    /// OxiPNG heuristic: Entropy.
    Entropy,
    /// OxiPNG heuristic: Bigrams.
    Bigrams,
    /// OxiPNG heuristic: BigEnt.
    BigEnt,
    /// OxiPNG heuristic: Brute force per line.
    Brute,
}

/// Deflate backend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export, export_to = "params.ts")]
pub enum PngDeflate {
    /// libdeflate via OxiPNG (`Deflaters::Libdeflater { compression: 1..=12 }`).
    Libdeflate {
        /// 1–12.
        compression: u8,
    },
    /// Zopfli via OxiPNG (`Deflaters::Zopfli { iterations: 1..=255 }`). Slow; best ratio.
    Zopfli {
        /// Iterations 1–255 (OxiPNG passes NonZeroU8).
        iterations: u8,
    },
}

impl Default for PngDeflate {
    fn default() -> Self {
        PngDeflate::Libdeflate { compression: 11 }
    }
}

/// Lossy palette quantisation via libimagequant (only when explicitly enabled).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "params.ts")]
pub struct PaletteQuantization {
    /// Maximum colours 2–256 (`Attributes::set_max_colors`).
    pub max_colors: u16,
    /// Quality range minimum 0–100 (`set_quality(min, max)`); below `min` the quantiser fails rather than degrade.
    pub quality_min: u8,
    /// Quality range maximum 0–100.
    pub quality_max: u8,
    /// Speed 1–10 (`set_speed`; 1 slowest/best, 10 fastest).
    pub speed: u8,
    /// Dithering level 0.0–1.0 (`QuantizationResult::set_dithering_level`).
    pub dithering: f32,
    /// Posterize output to this many bits (0 = off) (`set_min_posterization`).
    pub posterize_bits: u8,
    /// Keep the last palette entry transparent (`set_last_index_transparent`).
    pub last_index_transparent: bool,
}

impl Default for PaletteQuantization {
    fn default() -> Self {
        Self {
            max_colors: 256,
            quality_min: 0,
            quality_max: 100,
            speed: 4,
            dithering: 1.0,
            posterize_bits: 0,
            last_index_transparent: false,
        }
    }
}

/// Policy for RGB under fully transparent pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "params.ts")]
pub enum TransparentPixelPolicy {
    /// Preserve hidden RGB exactly (required by the sample-lossless contract).
    #[default]
    Preserve,
    /// Allow the optimiser to alter hidden RGB for smaller files (appearance-only).
    AllowAlter,
}

/// PNG parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "params.ts")]
pub struct PngParams {
    /// OxiPNG optimisation level 0–6 (`Options::from_preset`), overridden by explicit fields below.
    pub level: u8,
    /// Row filters to try (empty = level preset).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<PngFilter>,
    /// Deflate backend.
    pub deflate: PngDeflate,
    /// Adam7 interlacing.
    pub interlace: bool,
    /// Allow lossless bit-depth/colour-type reduction (representation reduction, not quantisation).
    pub reduce_representation: bool,
    /// Lossy palette conversion (explicit). `None` keeps truecolor/gray.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub palette: Option<PaletteQuantization>,
    /// Transparent pixel policy.
    pub transparent_pixels: TransparentPixelPolicy,
    /// Strip ancillary chunks not covered by the metadata policy (OxiPNG `strip`).
    pub strip_safe_chunks: bool,
    /// Output bit depth request (8 or 16; None = keep source precision where possible).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<u8>,
}

impl Default for PngParams {
    fn default() -> Self {
        Self {
            level: 3,
            filters: vec![],
            deflate: PngDeflate::default(),
            interlace: false,
            reduce_representation: true,
            palette: None,
            transparent_pixels: TransparentPixelPolicy::Preserve,
            strip_safe_chunks: false,
            bit_depth: None,
        }
    }
}

/// libwebp preset hint (`WebPPreset`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "params.ts")]
pub enum WebpPreset {
    /// Default.
    #[default]
    Default,
    /// Picture (portrait, indoor).
    Picture,
    /// Photo (outdoor, natural).
    Photo,
    /// Drawing (high-contrast).
    Drawing,
    /// Icon (small, colourful).
    Icon,
    /// Text.
    Text,
}

/// WebP parameters. Lossy WebP is always 4:2:0; no subsampling selector is offered.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "params.ts")]
pub struct WebpParams {
    /// Lossless (VP8L) mode. When true `quality` becomes the lossless effort mapping via `WebPConfigLosslessPreset(level)` only if `lossless_preset` is set.
    pub lossless: bool,
    /// Quality 0–100 (`WebPConfig.quality`). In lossless mode: effort/quality trade-off.
    pub quality: f32,
    /// Method 0–6 (`WebPConfig.method`).
    pub method: u8,
    /// Preset hint (`WebPConfigPreset`).
    pub preset: WebpPreset,
    /// Optional lossless preset helper 0–9 (`WebPConfigLosslessPreset`); sets method+quality; explicit method/quality then override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lossless_preset: Option<u8>,
    /// Near-lossless 0–100 (`near_lossless`; 100 = off). Lossless mode only.
    pub near_lossless: u8,
    /// Exact: preserve RGB under fully transparent pixels (`exact`). Required by the sample-lossless contract.
    pub exact: bool,
    /// Sharp YUV RGB→YUV conversion (`use_sharp_yuv`). Lossy only.
    pub sharp_yuv: bool,
    /// Spatial noise shaping 0–100 (`sns_strength`).
    pub sns_strength: u8,
    /// Filter strength 0–100 (`filter_strength`).
    pub filter_strength: u8,
    /// Filter sharpness 0–7 (`filter_sharpness`).
    pub filter_sharpness: u8,
    /// Strong filter (`filter_type` 1) vs simple (0).
    pub strong_filter: bool,
    /// Auto-filter (`autofilter`).
    pub autofilter: bool,
    /// Alpha compression 0/1 (`alpha_compression`).
    pub alpha_compression: bool,
    /// Alpha filtering 0–2 (`alpha_filtering`: none/fast/best).
    pub alpha_filtering: u8,
    /// Alpha quality 0–100 (`alpha_quality`).
    pub alpha_quality: u8,
    /// Entropy analysis passes 1–10 (`pass`).
    pub passes: u8,
    /// Segments 1–4 (`segments`).
    pub segments: u8,
    /// Target size in bytes (0 = off) (`target_size`; uses `pass` iterations).
    pub target_size: u32,
    /// Animation: minimum keyframe distance (`WebPAnimEncoderOptions.kmin`).
    pub anim_kmin: u32,
    /// Animation: maximum keyframe distance (`kmax`).
    pub anim_kmax: u32,
    /// Animation: allow mixed lossy/lossless frames (`allow_mixed`).
    pub anim_allow_mixed: bool,
    /// Animation: minimise size (`minimize_size`).
    pub anim_minimize_size: bool,
}

impl Default for WebpParams {
    fn default() -> Self {
        Self {
            lossless: false,
            quality: 80.0,
            method: 4,
            preset: WebpPreset::Default,
            lossless_preset: None,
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
            anim_kmin: 0,
            anim_kmax: 0,
            anim_allow_mixed: false,
            anim_minimize_size: false,
        }
    }
}

/// AVIF chroma format (`avifenc --yuv`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "params.ts")]
pub enum AvifChroma {
    /// 4:4:4.
    Yuv444,
    /// 4:2:2.
    Yuv422,
    /// 4:2:0.
    #[default]
    Yuv420,
    /// Monochrome (4:0:0).
    Yuv400,
}

/// AVIF range (`--range`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "params.ts")]
pub enum AvifRange {
    /// Full range.
    #[default]
    Full,
    /// Limited (studio) range.
    Limited,
}

/// AVIF parameters (libavif `avifenc` 1.4.x with aom).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "params.ts")]
pub struct AvifParams {
    /// Lossless: `--lossless` (sets qcolor/qalpha 0, yuv 444, identity matrix, full range). Verified end-to-end; only exact for 8-bit RGB(A) and requires identity MC.
    pub lossless: bool,
    /// Colour quality 0–100 (`-q` / `--qcolor`).
    pub quality: u8,
    /// Alpha quality 0–100 (`--qalpha`).
    pub alpha_quality: u8,
    /// Speed 0–10 (`-s`; 0 slowest).
    pub speed: u8,
    /// Bit depth 8/10/12 (`-d`).
    pub bit_depth: u8,
    /// Chroma format.
    pub chroma: AvifChroma,
    /// Range.
    pub range: AvifRange,
    /// Chroma sample position (`--cicp` is separate; this maps to `--chroma-loc`? no: `avifenc` uses `--yuv` and `--cicp`; chroma location is `--chroma-loc` unsupported → not exposed).
    /// Sharp YUV conversion (`--sharpyuv`).
    pub sharp_yuv: bool,
    /// Tile rows log2 0–6 (`--tilerowslog2`).
    pub tile_rows_log2: u8,
    /// Tile cols log2 0–6 (`--tilecolslog2`).
    pub tile_cols_log2: u8,
    /// Auto tiling (`--autotiling`).
    pub autotiling: bool,
    /// Encoder threads (`-j`; 0 = all).
    pub jobs: u16,
    /// CICP override (`--cicp P/T/M`). None = derive from source ICC/CICP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cicp: Option<crate::color::Cicp>,
    /// aom tuning (`-a tune=ssim|psnr`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aom_tune: Option<String>,
}

impl Default for AvifParams {
    fn default() -> Self {
        Self {
            lossless: false,
            quality: 60,
            alpha_quality: 100,
            speed: 6,
            bit_depth: 8,
            chroma: AvifChroma::Yuv420,
            range: AvifRange::Full,
            sharp_yuv: false,
            tile_rows_log2: 0,
            tile_cols_log2: 0,
            autotiling: true,
            jobs: 0,
            cicp: None,
            aom_tune: None,
        }
    }
}

/// JPEG XL coding mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "params.ts")]
pub enum JxlMode {
    /// VarDCT lossy (`distance` > 0).
    #[default]
    VarDct,
    /// Modular lossless (`distance` 0, `JXL_ENC_FRAME_SETTING_MODULAR = 1`).
    Lossless,
    /// Modular lossy (`JXL_ENC_FRAME_SETTING_MODULAR = 1` with distance > 0).
    ModularLossy,
    /// Reversible JPEG reconstruction (`JxlEncoderAddJPEGFrame`); source must be an eligible JPEG.
    JpegReconstruction,
}

/// JPEG XL parameters (libjxl 0.12).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "params.ts")]
pub struct JxlParams {
    /// Mode.
    pub mode: JxlMode,
    /// Butteraugli distance 0.0–25.0 (`JxlEncoderSetFrameDistance`). Ignored for lossless/reconstruction.
    pub distance: f32,
    /// Effort 1–10 (`JXL_ENC_FRAME_SETTING_EFFORT`, libjxl 0.12 range 1–10; 10 requires `allow_expert_options`).
    pub effort: u8,
    /// Decoding speed tier 0–4 (`JXL_ENC_FRAME_SETTING_DECODING_SPEED`).
    pub decoding_speed: u8,
    /// Progressive DC / AC (`JXL_ENC_FRAME_SETTING_PROGRESSIVE_AC`, `_QPROGRESSIVE_AC`, `_PROGRESSIVE_DC`).
    pub progressive: bool,
    /// Alpha distance (`JxlEncoderSetExtraChannelDistance` for channel 0), None = same as `distance`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alpha_distance: Option<f32>,
    /// Encode alpha premultiplied (`JxlExtraChannelInfo.alpha_premultiplied`).
    pub alpha_premultiplied: bool,
    /// Use the original colour space instead of XYB (`JxlEncoderSetColorEncoding` + `JXL_ENC_FRAME_SETTING_...`; lossless implies true).
    pub keep_original_colorspace: bool,
    /// Use container format even when not required (`JxlEncoderUseContainer`).
    pub container: bool,
    /// Store JPEG reconstruction data in JpegReconstruction mode (`JxlEncoderStoreJPEGMetadata`).
    pub store_jpeg_metadata: bool,
    /// Photon noise ISO (`JXL_ENC_FRAME_SETTING_PHOTON_NOISE`), 0 = off.
    pub photon_noise_iso: f32,
    /// Output bit depth for lossless (8/16; float sources 16/32 where supported).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<u8>,
}

impl Default for JxlParams {
    fn default() -> Self {
        Self {
            mode: JxlMode::VarDct,
            distance: 1.0,
            effort: 7,
            decoding_speed: 0,
            progressive: false,
            alpha_distance: None,
            alpha_premultiplied: false,
            keep_original_colorspace: false,
            container: false,
            store_jpeg_metadata: true,
            photon_noise_iso: 0.0,
            bit_depth: None,
        }
    }
}

/// TIFF compression (libvips `tiffsave` compression enum, restricted to tested values).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "params.ts")]
pub enum TiffCompression {
    /// Uncompressed.
    None,
    /// LZW (lossless).
    #[default]
    Lzw,
    /// Deflate/ZIP (lossless).
    Deflate,
    /// PackBits (lossless).
    PackBits,
    /// ZSTD (lossless; not readable by all consumers).
    Zstd,
    /// JPEG (lossy; 8-bit only).
    Jpeg,
    /// WebP in TIFF (lossy or lossless; 8-bit only; limited consumer support).
    Webp,
    /// CCITT Group 4 (1-bit only).
    CcittFax4,
}

/// TIFF predictor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "params.ts")]
pub enum TiffPredictor {
    /// None.
    None,
    /// Horizontal differencing.
    #[default]
    Horizontal,
    /// Floating-point predictor.
    Float,
}

/// TIFF parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "params.ts")]
pub struct TiffParams {
    /// Compression.
    pub compression: TiffCompression,
    /// Predictor (LZW/Deflate/ZSTD).
    pub predictor: TiffPredictor,
    /// Quality 1–100 for JPEG/WebP compression.
    pub quality: u8,
    /// Deflate 1–9 / ZSTD 1–22 level (0 = engine default).
    pub level: u8,
    /// Tiled layout.
    pub tiled: bool,
    /// Tile size (tiled only).
    pub tile_size: u16,
    /// Write pyramid.
    pub pyramid: bool,
    /// BigTIFF.
    pub bigtiff: bool,
    /// Bit depth: 1/2/4/8 via `bitdepth` or 16 by keeping ushort input; None = keep source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<u8>,
    /// Save with premultiplied alpha (`premultiply`).
    pub premultiplied_alpha: bool,
    /// Multi-page handling (all pages preserved as IFDs via `page-height`).
    pub pages: crate::settings::MultiImagePolicy,
}

impl Default for TiffParams {
    fn default() -> Self {
        Self {
            compression: TiffCompression::Lzw,
            predictor: TiffPredictor::Horizontal,
            quality: 90,
            level: 0,
            tiled: false,
            tile_size: 256,
            pyramid: false,
            bigtiff: false,
            bit_depth: None,
            premultiplied_alpha: false,
            pages: crate::settings::MultiImagePolicy::PreserveAll,
        }
    }
}

/// HEIF codec selection (HEIF container vs coding).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "params.ts")]
pub enum HeifCodec {
    /// HEVC (H.265) — `.heic`.
    #[default]
    Hevc,
    /// AV1 — `.avif` (handled by the AVIF adapter; listed for completeness of the container story).
    Av1,
}

/// HEIF/HEIC parameters (libheif helper with x265). Only settings accepted by the compiled plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "params.ts")]
pub struct HeifParams {
    /// Codec.
    pub codec: HeifCodec,
    /// Quality 0–100 (`heif_encoder_set_lossy_quality`).
    pub quality: u8,
    /// Lossless (`heif_encoder_set_lossless`; x265 lossless mode, 4:4:4 required).
    pub lossless: bool,
    /// Chroma (`chroma` parameter: 420/422/444).
    pub chroma: AvifChroma,
    /// Bit depth 8/10/12 as supported by the compiled x265 (probed).
    pub bit_depth: u8,
    /// x265 preset name (`preset` parameter, e.g. "medium").
    pub preset: String,
    /// x265 tune (`tune` parameter, e.g. "ssim").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tune: Option<String>,
}

impl Default for HeifParams {
    fn default() -> Self {
        Self {
            codec: HeifCodec::Hevc,
            quality: 75,
            lossless: false,
            chroma: AvifChroma::Yuv420,
            bit_depth: 8,
            preset: "medium".into(),
            tune: None,
        }
    }
}

/// GIF parameters (libvips `gifsave` via cgif + libimagequant for palette).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "params.ts")]
pub struct GifParams {
    /// Palette quantisation (GIF is always ≤256 colours; this is an explicit lossy step).
    pub palette: PaletteQuantization,
    /// Bits per pixel 1–8 (`bitdepth`).
    pub bit_depth: u8,
    /// Interlaced.
    pub interlace: bool,
    /// Inter-frame max error for transparency optimisation (`interframe-maxerror` 0–32).
    pub interframe_max_error: f32,
    /// Inter-palette max error for palette reuse (`interpalette-maxerror` 0–256).
    pub interpalette_max_error: f32,
    /// Reuse input palette when the source is GIF (`reuse`).
    pub reuse_palette: bool,
    /// Keep duplicate frames instead of merging (`keep-duplicate-frames`).
    pub keep_duplicate_frames: bool,
    /// Alpha threshold 0–255: alpha below this becomes transparent (GIF has 1-bit transparency).
    pub alpha_threshold: u8,
}

impl Default for GifParams {
    fn default() -> Self {
        Self {
            palette: PaletteQuantization::default(),
            bit_depth: 8,
            interlace: false,
            interframe_max_error: 0.0,
            interpalette_max_error: 3.0,
            reuse_palette: false,
            keep_duplicate_frames: false,
            alpha_threshold: 128,
        }
    }
}

/// BMP parameters (`image` crate BMP encoder: 24-bit RGB / 32-bit RGBA, uncompressed).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, Default)]
#[ts(export, export_to = "params.ts")]
pub struct BmpParams {
    /// Keep alpha as 32-bit BGRA (else 24-bit BGR after flattening onto `flatten_rgb`).
    pub keep_alpha: bool,
}

/// ICO parameters (`ico` crate: PNG-compressed or BMP entries).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "params.ts")]
pub struct IcoParams {
    /// Sizes to generate (each ≤ 256). Empty = keep source size only.
    pub sizes: Vec<u16>,
    /// Store entries as PNG (else 32-bit BMP).
    pub png_entries: bool,
    /// Kernel used for downscaling entries.
    pub kernel: crate::geometry::ResampleKernel,
}

impl Default for IcoParams {
    fn default() -> Self {
        Self {
            sizes: vec![16, 32, 48, 256],
            png_entries: true,
            kernel: Default::default(),
        }
    }
}

/// QOI parameters (`qoi` crate; RGB/RGBA 8-bit, lossless).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, Default)]
#[ts(export, export_to = "params.ts")]
pub struct QoiParams {
    /// Colour space flag written to the header (0 = sRGB with linear alpha, 1 = all linear). Informational only.
    pub linear_flag: bool,
}

/// APNG parameters (`png` crate animated encoder).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, Default)]
#[ts(export, export_to = "params.ts")]
pub struct ApngParams {
    /// Underlying PNG settings (per-frame compression; OxiPNG is not applied to APNG streams).
    pub png: PngParams,
    /// Loop count (0 = infinite).
    pub loop_count: u32,
    /// Emit a default image that is not part of the animation (first frame excluded).
    pub separate_default_image: bool,
}

/// PNM parameters (optional coverage).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, Default)]
#[ts(export, export_to = "params.ts")]
pub struct PnmParams {
    /// Write ASCII (plain) variant.
    pub ascii: bool,
}

/// Tagged encoder parameters. The tag is the destination format.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "format", rename_all = "snake_case")]
#[ts(export, export_to = "params.ts")]
pub enum EncodeParams {
    /// JPEG.
    Jpeg(JpegParams),
    /// PNG.
    Png(PngParams),
    /// APNG.
    Apng(ApngParams),
    /// WebP.
    Webp(WebpParams),
    /// AVIF.
    Avif(AvifParams),
    /// JPEG XL.
    Jxl(JxlParams),
    /// TIFF.
    Tiff(TiffParams),
    /// HEIF.
    Heif(HeifParams),
    /// GIF.
    Gif(GifParams),
    /// BMP.
    Bmp(BmpParams),
    /// ICO.
    Ico(IcoParams),
    /// QOI.
    Qoi(QoiParams),
    /// PNM.
    Pnm(PnmParams),
}

impl EncodeParams {
    /// Destination format.
    pub fn format(&self) -> Format {
        match self {
            EncodeParams::Jpeg(_) => Format::Jpeg,
            EncodeParams::Png(_) => Format::Png,
            EncodeParams::Apng(_) => Format::Apng,
            EncodeParams::Webp(_) => Format::Webp,
            EncodeParams::Avif(_) => Format::Avif,
            EncodeParams::Jxl(_) => Format::Jxl,
            EncodeParams::Tiff(_) => Format::Tiff,
            EncodeParams::Heif(_) => Format::Heif,
            EncodeParams::Gif(_) => Format::Gif,
            EncodeParams::Bmp(_) => Format::Bmp,
            EncodeParams::Ico(_) => Format::Ico,
            EncodeParams::Qoi(_) => Format::Qoi,
            EncodeParams::Pnm(_) => Format::Pnm,
        }
    }

    /// Default parameters for a destination format, if encodable at all.
    pub fn default_for(format: Format) -> Option<EncodeParams> {
        Some(match format {
            Format::Jpeg => EncodeParams::Jpeg(Default::default()),
            Format::Png => EncodeParams::Png(Default::default()),
            Format::Apng => EncodeParams::Apng(Default::default()),
            Format::Webp => EncodeParams::Webp(Default::default()),
            Format::Avif => EncodeParams::Avif(Default::default()),
            Format::Jxl => EncodeParams::Jxl(Default::default()),
            Format::Tiff => EncodeParams::Tiff(Default::default()),
            Format::Heif => EncodeParams::Heif(Default::default()),
            Format::Gif => EncodeParams::Gif(Default::default()),
            Format::Bmp => EncodeParams::Bmp(Default::default()),
            Format::Ico => EncodeParams::Ico(Default::default()),
            Format::Qoi => EncodeParams::Qoi(Default::default()),
            Format::Pnm => EncodeParams::Pnm(Default::default()),
            _ => return None,
        })
    }

    /// Primary engine that will perform the encode.
    pub fn primary_engine(&self) -> EngineId {
        match self {
            EncodeParams::Jpeg(p) => match p.engine {
                JpegEngine::Mozjpeg => EngineId::Mozjpeg,
                JpegEngine::Jpegli => EngineId::Jpegli,
            },
            EncodeParams::Png(_) => EngineId::Oxipng,
            EncodeParams::Apng(_) => EngineId::PngCrate,
            EncodeParams::Webp(_) => EngineId::Libwebp,
            EncodeParams::Avif(_) => EngineId::LibavifTools,
            EncodeParams::Jxl(_) => EngineId::Libjxl,
            EncodeParams::Tiff(_) => EngineId::Libvips,
            EncodeParams::Heif(_) => EngineId::LibheifHelper,
            EncodeParams::Gif(_) => EngineId::Libvips,
            EncodeParams::Bmp(_) => EngineId::ImageCrate,
            EncodeParams::Ico(_) => EngineId::ImageCrate,
            EncodeParams::Qoi(_) => EngineId::ImageCrate,
            EncodeParams::Pnm(_) => EngineId::ImageCrate,
        }
    }

    /// True if these parameters *claim* a sample-lossless encode. Verification is separate.
    pub fn claims_lossless(&self) -> bool {
        match self {
            EncodeParams::Jpeg(p) => p.lossless_transform.is_some(),
            EncodeParams::Png(p) => p.palette.is_none(),
            EncodeParams::Apng(p) => p.png.palette.is_none(),
            EncodeParams::Webp(p) => p.lossless && p.near_lossless == 100,
            EncodeParams::Avif(p) => p.lossless,
            EncodeParams::Jxl(p) => {
                matches!(p.mode, JxlMode::Lossless | JxlMode::JpegReconstruction)
            }
            EncodeParams::Tiff(p) => {
                !matches!(p.compression, TiffCompression::Jpeg | TiffCompression::Webp)
            }
            EncodeParams::Heif(p) => p.lossless,
            EncodeParams::Gif(_) => false,
            EncodeParams::Bmp(_) => true,
            EncodeParams::Ico(_) => true,
            EncodeParams::Qoi(_) => true,
            EncodeParams::Pnm(_) => true,
        }
    }
}
