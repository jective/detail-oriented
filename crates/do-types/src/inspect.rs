//! Inspection results: what a source file actually contains.

use crate::capability::{MetadataKind, PixelModel, SamplePrecision};
use crate::color::Cicp;
use crate::format::{EngineId, Format};
use crate::geometry::{Density, Orientation};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Alpha association.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "inspect.ts")]
pub enum AlphaMode {
    /// No alpha channel.
    None,
    /// Straight (unassociated) alpha.
    Straight,
    /// Premultiplied (associated) alpha.
    Premultiplied,
    /// Present but the file does not declare association (treated as straight; reported).
    Unknown,
}

/// Embedded ICC profile summary (bytes are fetched separately by handle).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "inspect.ts")]
pub struct IccSummary {
    /// Byte length.
    pub bytes: u32,
    /// Profile description tag, if parseable. Never invented.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Colour space signature ("RGB ", "GRAY", "CMYK", "Lab ").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_space: Option<String>,
    /// Profile class ("mntr", "prtr", "scnr", "spac"...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// Profile version ("2.1", "4.3").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// True if LittleCMS could open it.
    pub parseable: bool,
    /// BLAKE3 hex digest of the profile bytes.
    pub digest: String,
}

/// Chroma subsampling as stored in a YCbCr-coded source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "inspect.ts")]
pub enum ChromaSubsampling {
    /// 4:4:4.
    Yuv444,
    /// 4:2:2.
    Yuv422,
    /// 4:2:0.
    Yuv420,
    /// 4:4:0.
    Yuv440,
    /// 4:1:1.
    Yuv411,
    /// Monochrome / no chroma planes.
    Mono,
}

/// One frame of an animation or one page of a multi-page file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "inspect.ts")]
pub struct FrameInfo {
    /// Index.
    pub index: u32,
    /// Frame width (may differ from canvas for GIF/APNG sub-rectangles).
    pub width: u32,
    /// Frame height.
    pub height: u32,
    /// Offset x on canvas.
    pub x: u32,
    /// Offset y on canvas.
    pub y: u32,
    /// Duration in milliseconds (animation only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<f64>,
    /// Disposal method ("none", "background", "previous").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disposal: Option<String>,
    /// Blend method ("source", "over").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend: Option<String>,
}

/// Metadata block found in the source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "inspect.ts")]
pub struct MetadataBlock {
    /// Kind.
    pub kind: MetadataKind,
    /// Size in bytes.
    pub bytes: u32,
    /// Parsed key/value preview (bounded; full data via the sidecar/inspector handle).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preview: Vec<(String, String)>,
}

/// Complete description of a source as decoded by the inspecting engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "inspect.ts")]
pub struct ImageInfo {
    /// Detected format (by magic bytes).
    pub format: Format,
    /// Format variant text ("baseline JPEG, 4:2:0, 3 scans", "PNG 16-bit RGBA", "TIFF LZW 16-bit, 3 pages").
    pub variant: String,
    /// Engine that produced this inspection.
    pub inspected_by: EngineId,
    /// Stored width (before orientation).
    pub width: u32,
    /// Stored height (before orientation).
    pub height: u32,
    /// Orientation tag if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orientation: Option<Orientation>,
    /// Density if present. Unknown stays `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub density: Option<Density>,
    /// Pixel model.
    pub pixel_model: PixelModel,
    /// Channel count including alpha.
    pub channels: u8,
    /// Sample precision as stored.
    pub precision: SamplePrecision,
    /// Alpha.
    pub alpha: AlphaMode,
    /// Embedded ICC summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icc: Option<IccSummary>,
    /// Non-ICC signaling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cicp: Option<Cicp>,
    /// Stored chroma subsampling for YCbCr-coded sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chroma: Option<ChromaSubsampling>,
    /// True if the source is a progressive/interlaced encoding.
    pub progressive: bool,
    /// Frames (animation) or pages. Length 1 for stills.
    pub frames: Vec<FrameInfo>,
    /// True if `frames` is an animation (timed) rather than pages.
    pub is_animation: bool,
    /// Loop count for animations (0 = infinite).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_count: Option<u32>,
    /// Layer count for layered sources (PSD); composite only is decodable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layers: Option<u32>,
    /// True if the source carries HDR signaling (PQ/HLG transfer, or >8-bit with wide primaries).
    pub hdr_signaled: bool,
    /// File size in bytes.
    pub file_size: u64,
    /// BLAKE3 digest of the whole file (hex).
    pub file_digest: String,
    /// Metadata blocks found.
    pub metadata: Vec<MetadataBlock>,
    /// Whether this JPEG is eligible for reversible JPEG XL reconstruction (baseline/progressive
    /// Huffman, no arithmetic coding, no 12-bit, restart markers allowed).
    pub jxl_reconstruction_eligible: bool,
    /// Human-readable warnings ("alpha association not declared", "ICC profile unparseable").
    pub warnings: Vec<String>,
}
