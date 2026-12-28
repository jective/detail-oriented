//! Preview scheduling, artifacts and pixel transport descriptors.

use crate::settings::ExportSettings;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Preview fidelity. Always displayed to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "preview.ts")]
pub enum PreviewFidelity {
    /// Quick approximation: reduced resolution and/or crop-only encode. Byte counts are estimates.
    Approximate,
    /// Exact: full image encoded with export settings and metadata muxing, then decoded. Byte count is authoritative.
    Exact,
}

/// Preview request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "preview.ts")]
pub struct PreviewRequest {
    /// Monotonically increasing per session; stale results are suppressed.
    pub request_id: u64,
    /// Item id.
    pub item_id: String,
    /// Settings.
    pub settings: ExportSettings,
    /// Fidelity.
    pub fidelity: PreviewFidelity,
    /// Frame/page index to preview.
    pub frame_index: u32,
    /// For approximate previews: viewport crop in source coordinates (None = whole image reduced).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<crate::geometry::CropRect>,
    /// For approximate previews: maximum long-edge pixels of the reduced encode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_edge: Option<u32>,
    /// Absolute source path, filled in by the backend after it has authorised `item_id`.
    ///
    /// The webview must leave this unset: whatever it sends is discarded and replaced with
    /// the path the path registry resolves for `item_id`. It exists because the worker
    /// protocol forwards this struct verbatim and a worker cannot resolve an item id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
}

/// Sample format of a pixel buffer handed across the protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "preview.ts")]
pub enum SampleFormat {
    /// u8.
    U8,
    /// u16 native-endian.
    U16,
    /// f32 native-endian.
    F32,
}

/// Descriptor of a raw pixel buffer stored in a scratch file (never base64 in JSON).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "preview.ts")]
pub struct PixelBufferDesc {
    /// Opaque artifact handle (resolved by the artifact store; not a path).
    pub handle: String,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
    /// Channels (1–4).
    pub channels: u8,
    /// Sample format.
    pub format: SampleFormat,
    /// Row stride in bytes.
    pub stride: u32,
    /// True if RGB is premultiplied by alpha.
    pub premultiplied: bool,
    /// Colour interpretation: "srgb8-display" for display buffers, "source" for source-referred samples.
    pub interpretation: String,
}

/// Size information for a preview artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export, export_to = "preview.ts")]
pub enum ByteCount {
    /// Complete encoded artifact size.
    Exact {
        /// Bytes.
        bytes: u64,
    },
    /// Estimate derived from a reduced/crop encode; labelled as such.
    Estimate {
        /// Bytes.
        bytes: u64,
        /// Basis ("crop 512×512 at 1:1", "reduced to 1024 px").
        basis_note_index: u8,
    },
    /// Not yet available.
    Pending,
}

/// Preview result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "preview.ts")]
pub struct PreviewResult {
    /// Request id echoed.
    pub request_id: u64,
    /// Item id.
    pub item_id: String,
    /// Fidelity actually delivered.
    pub fidelity: PreviewFidelity,
    /// Cache key of the encoded artifact (source digest + settings digest + engine versions + profile digest).
    pub cache_key: String,
    /// Opaque handle of the encoded output artifact (exact previews only; reusable by export after identity check).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoded_artifact: Option<String>,
    /// Byte count.
    pub byte_count: ByteCount,
    /// Basis notes for estimates.
    pub notes: Vec<String>,
    /// Display-referred sRGB tiles of the decoded output (tagged sRGB 8-bit; OS/webview handles display).
    pub output_display: PixelBufferDesc,
    /// Display-referred sRGB of the processed pre-encode reference at matching geometry.
    pub reference_display: PixelBufferDesc,
    /// Display-referred sRGB of the original mapped to the common geometry (for total-change comparison).
    pub original_display: PixelBufferDesc,
    /// Source-referred samples of the decoded output (for pixel inspection), if requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_samples: Option<PixelBufferDesc>,
    /// Source-referred samples of the *reference* (the processed pre-encode image at the
    /// preview geometry), if requested.
    ///
    /// Added for the pixel inspector: brief §9 requires source and output sample readings
    /// to be labelled separately, and a display-referred value substituted for the source
    /// row would be exactly the fabrication that requirement exists to prevent. `None`
    /// means "this preview did not include a source-referred reference buffer" — never
    /// "the samples are zero".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_samples: Option<PixelBufferDesc>,
    /// Change summary as validated.
    pub changes: crate::settings::ChangeSummary,
    /// Wall time in ms.
    pub elapsed_ms: u64,
    /// True if the source is HDR and this is an SDR rendering (label it).
    pub sdr_rendering_of_hdr: bool,
}
