//! Metadata policies with exact field definitions.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Named metadata policy. Exact field lists are in `MetadataPolicy::fields()` and
/// docs/user/metadata-policies.md; ICC / colour interpretation are handled by
/// `ColorSettings`, never by these policies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, Default)]
#[serde(tag = "policy", rename_all = "snake_case")]
#[ts(export, export_to = "metadata.ts")]
pub enum MetadataPolicy {
    /// Keep every metadata block the destination can carry. Stale dimension/orientation/
    /// thumbnail fields are rewritten or dropped after transformation (never blindly copied).
    #[default]
    PreserveCompatible,
    /// Drop GPS, serial numbers, owner names, maker notes, embedded thumbnails, unique IDs,
    /// timestamps optional. Keeps copyright/attribution, technical exposure data, XMP without
    /// location/identity. Full list: `PRIVACY_SAFE_DROPPED`.
    PrivacySafe {
        /// Also drop capture timestamps.
        drop_timestamps: bool,
    },
    /// Keep only copyright/artist/credit/rights fields (EXIF Copyright, Artist; XMP dc:rights,
    /// dc:creator, xmpRights:*, photoshop:Credit; IPTC By-line, Copyright Notice).
    AttributionOnly,
    /// Custom selection by field group.
    Custom {
        /// Groups to keep.
        keep: Vec<MetadataGroup>,
    },
    /// Strip all optional metadata (colour interpretation stays under ColorSettings).
    StripOptional,
}

/// Field groups for custom selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "metadata.ts")]
pub enum MetadataGroup {
    /// EXIF exposure/camera technical tags (ExposureTime, FNumber, ISO, FocalLength, Flash…).
    ExifTechnical,
    /// EXIF/XMP capture date & time tags.
    Timestamps,
    /// Camera make and model (not serial).
    CameraMakeModel,
    /// Lens make/model.
    LensInfo,
    /// Body/lens serial numbers, ImageUniqueID, owner name.
    SerialsAndIds,
    /// GPS IFD and XMP location.
    Gps,
    /// MakerNote (opaque; incompatible after transformation, dropped by default).
    MakerNote,
    /// Embedded EXIF thumbnail (IFD1).
    Thumbnail,
    /// Copyright, artist, credit, rights.
    Attribution,
    /// Descriptive: title, description, keywords, rating.
    Descriptive,
    /// XMP edit history (xmpMM:History) and document IDs.
    EditHistory,
    /// Format-native text (PNG tEXt/iTXt, TIFF ImageDescription, WebP/JXL text boxes).
    NativeText,
    /// Software / processing tags (EXIF Software, XMP CreatorTool).
    Software,
}

/// Groups removed by the privacy-safe policy. Documented and tested.
pub const PRIVACY_SAFE_DROPPED: &[MetadataGroup] = &[
    MetadataGroup::Gps,
    MetadataGroup::SerialsAndIds,
    MetadataGroup::MakerNote,
    MetadataGroup::Thumbnail,
    MetadataGroup::EditHistory,
];

/// One dropped or rewritten field, for the dropped-field report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "metadata.ts")]
pub struct MetadataChange {
    /// Block ("EXIF", "XMP", "IPTC", "PNG tEXt", …).
    pub block: String,
    /// Field/tag name.
    pub field: String,
    /// What happened.
    pub action: MetadataAction,
    /// Reason ("privacy policy", "destination cannot carry EXIF", "stale after resize").
    pub reason: String,
}

/// Action taken on a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "metadata.ts")]
pub enum MetadataAction {
    /// Field kept verbatim.
    Kept,
    /// Field rewritten (e.g. dimensions, orientation).
    Rewritten,
    /// Field dropped.
    Dropped,
    /// Field moved to the sidecar only.
    SidecarOnly,
}

/// Metadata section of export settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, Default)]
#[ts(export, export_to = "metadata.ts")]
pub struct MetadataSettings {
    /// Policy.
    pub policy: MetadataPolicy,
    /// Write a JSON sidecar with the original metadata (all blocks, base64 for opaque).
    pub write_sidecar: bool,
    /// Preserve source modification time on the output where the platform allows.
    pub preserve_mtime: bool,
}
