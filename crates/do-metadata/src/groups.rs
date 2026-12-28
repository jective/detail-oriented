//! Exact classification of every metadata field into a [`MetadataGroup`].
//!
//! This table is the single source of truth. `docs/user/metadata-policies.md` is generated
//! from it by `cargo test -p do-metadata` (see `tests/policy_doc.rs`), so the documentation
//! and the code cannot drift apart.
//!
//! Three outcomes exist:
//!
//! * [`TagClass::Group`] — an optional field belonging to one named group. Policies keep or
//!   drop it.
//! * [`TagClass::Structural`] — the field describes how to *interpret* the pixels
//!   (dimensions, orientation, resolution, colour space, EXIF version, subsampling). These
//!   are never treated as privacy metadata: they are rewritten to match the output or
//!   dropped with the whole block.
//! * [`TagClass::Unclassified`] — a tag this build does not recognise. Kept only by
//!   `PreserveCompatible`, because an unknown tag cannot be shown to be free of identifying
//!   information. Every drop is reported.

use do_types::metadata::MetadataGroup;

/// Which IFD a tag was found in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Ifd {
    /// IFD0 — the primary image directory.
    Primary,
    /// IFD1 — the embedded thumbnail directory.
    Thumbnail,
    /// The Exif SubIFD (tag 0x8769).
    Exif,
    /// The GPS IFD (tag 0x8825).
    Gps,
    /// The Interoperability IFD (tag 0xA005).
    Interop,
    /// A MakerNote-internal directory (opaque, vendor-specific).
    MakerNote,
}

impl Ifd {
    /// Short name used in reports and the sidecar.
    pub fn name(self) -> &'static str {
        match self {
            Ifd::Primary => "IFD0",
            Ifd::Thumbnail => "IFD1",
            Ifd::Exif => "ExifIFD",
            Ifd::Gps => "GPS",
            Ifd::Interop => "Interop",
            Ifd::MakerNote => "MakerNote",
        }
    }
}

/// Classification result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagClass {
    /// Optional metadata in a named group.
    Group(MetadataGroup),
    /// Required for interpreting the pixels; rewritten, never treated as privacy data.
    Structural,
    /// Not recognised by this build.
    Unclassified,
}

/// EXIF tags that describe the stored image itself. Rewritten after transformation.
///
/// IFD0/TIFF: ImageWidth 0x0100, ImageLength 0x0101, BitsPerSample 0x0102,
/// Compression 0x0103, PhotometricInterpretation 0x0106, SamplesPerPixel 0x0115,
/// RowsPerStrip 0x0116, PlanarConfiguration 0x011C, Orientation 0x0112,
/// XResolution 0x011A, YResolution 0x011B, ResolutionUnit 0x0128,
/// YCbCrCoefficients 0x0211, YCbCrSubSampling 0x0212, YCbCrPositioning 0x0213,
/// ReferenceBlackWhite 0x0214, WhitePoint 0x013E, PrimaryChromaticities 0x013F,
/// TransferFunction 0x012D, ColorMap 0x0140, and the SubIFD pointers.
/// ExifIFD: ExifVersion 0x9000, FlashpixVersion 0xA000, ColorSpace 0xA001,
/// PixelXDimension 0xA002, PixelYDimension 0xA003, ComponentsConfiguration 0x9101,
/// Gamma 0xA500, CompressedBitsPerPixel 0x9102.
pub const STRUCTURAL_IFD0: &[u16] = &[
    0x0100, 0x0101, 0x0102, 0x0103, 0x0106, 0x0112, 0x0115, 0x0116, 0x011A, 0x011B, 0x011C, 0x0128,
    0x012D, 0x013E, 0x013F, 0x0140, 0x0211, 0x0212, 0x0213, 0x0214, 0x8769, 0x8825, 0x0111, 0x0117,
    0x0108, 0x0109,
];

/// Structural tags inside the Exif SubIFD.
pub const STRUCTURAL_EXIF: &[u16] = &[
    0x9000, 0x9101, 0x9102, 0xA000, 0xA001, 0xA002, 0xA003, 0xA005, 0xA500,
];

/// GPS IFD: the whole directory is location data. Listed for the documentation.
pub const GPS_TAGS: &[u16] = &[
    0x0000, 0x0001, 0x0002, 0x0003, 0x0004, 0x0005, 0x0006, 0x0007, 0x0008, 0x0009, 0x000A, 0x000B,
    0x000C, 0x000D, 0x000E, 0x000F, 0x0010, 0x0011, 0x0012, 0x0013, 0x0014, 0x0015, 0x0016, 0x0017,
    0x0018, 0x0019, 0x001A, 0x001B, 0x001C, 0x001D, 0x001E, 0x001F,
];

/// Serial numbers, owner names and unique identifiers.
pub const SERIALS_AND_IDS: &[u16] = &[
    0xA430, // CameraOwnerName
    0xA431, // BodySerialNumber
    0xA435, // LensSerialNumber
    0xA420, // ImageUniqueID
];

/// Capture timestamps and their sub-second / UTC-offset companions.
pub const TIMESTAMP_TAGS_IFD0: &[u16] = &[0x0132]; // DateTime (ModifyDate)
/// Timestamp tags inside the Exif SubIFD.
pub const TIMESTAMP_TAGS_EXIF: &[u16] = &[
    0x9003, // DateTimeOriginal
    0x9004, // DateTimeDigitized (CreateDate)
    0x9010, // OffsetTime
    0x9011, // OffsetTimeOriginal
    0x9012, // OffsetTimeDigitized
    0x9290, // SubSecTime
    0x9291, // SubSecTimeOriginal
    0x9292, // SubSecTimeDigitized
];

/// Camera make and model (not serials).
pub const CAMERA_MAKE_MODEL: &[u16] = &[0x010F, 0x0110];

/// Lens description tags.
pub const LENS_INFO: &[u16] = &[
    0xA432, // LensSpecification
    0xA433, // LensMake
    0xA434, // LensModel
];

/// Copyright / attribution tags.
pub const ATTRIBUTION: &[u16] = &[0x013B, 0x8298]; // Artist, Copyright

/// Descriptive text tags.
pub const DESCRIPTIVE: &[u16] = &[
    0x010E, // ImageDescription
    0x9286, // UserComment
    0xA004, // RelatedSoundFile
    0x9C9B, // XPTitle (Windows)
    0x9C9C, // XPComment
    0x9C9D, // XPAuthor  (attribution-adjacent, but Windows stores it as descriptive XP data)
    0x9C9E, // XPKeywords
    0x9C9F, // XPSubject
];

/// Software / processing tags.
pub const SOFTWARE: &[u16] = &[0x0131]; // Software

/// Exposure and camera technical tags (the ExifIFD "how it was shot" set).
pub const EXIF_TECHNICAL: &[u16] = &[
    0x829A, // ExposureTime
    0x829D, // FNumber
    0x8822, // ExposureProgram
    0x8824, // SpectralSensitivity
    0x8827, // PhotographicSensitivity (ISO)
    0x8828, // OECF
    0x8830, // SensitivityType
    0x8831, // StandardOutputSensitivity
    0x8832, // RecommendedExposureIndex
    0x8833, // ISOSpeed
    0x8834, // ISOSpeedLatitudeyyy
    0x8835, // ISOSpeedLatitudezzz
    0x9201, // ShutterSpeedValue
    0x9202, // ApertureValue
    0x9203, // BrightnessValue
    0x9204, // ExposureBiasValue
    0x9205, // MaxApertureValue
    0x9206, // SubjectDistance
    0x9207, // MeteringMode
    0x9208, // LightSource
    0x9209, // Flash
    0x920A, // FocalLength
    0x9214, // SubjectArea
    0x9400, // AmbientTemperature
    0x9401, // Humidity
    0x9402, // Pressure
    0x9403, // WaterDepth
    0x9404, // Acceleration
    0x9405, // CameraElevationAngle
    0xA20B, // FlashEnergy
    0xA20C, // SpatialFrequencyResponse
    0xA20E, // FocalPlaneXResolution
    0xA20F, // FocalPlaneYResolution
    0xA210, // FocalPlaneResolutionUnit
    0xA214, // SubjectLocation
    0xA215, // ExposureIndex
    0xA217, // SensingMethod
    0xA300, // FileSource
    0xA301, // SceneType
    0xA302, // CFAPattern
    0xA401, // CustomRendered
    0xA402, // ExposureMode
    0xA403, // WhiteBalance
    0xA404, // DigitalZoomRatio
    0xA405, // FocalLengthIn35mmFilm
    0xA406, // SceneCaptureType
    0xA407, // GainControl
    0xA408, // Contrast
    0xA409, // Saturation
    0xA40A, // Sharpness
    0xA40B, // DeviceSettingDescription
    0xA40C, // SubjectDistanceRange
    0xA460, // CompositeImage
    0xA461, // CompositeImageCount
    0xA462, // CompositeImageExposureTimes
];

/// Classify one EXIF tag.
pub fn classify_exif(ifd: Ifd, tag: u16) -> TagClass {
    // The thumbnail directory is a whole group, whatever its tags say.
    if ifd == Ifd::Thumbnail {
        return TagClass::Group(MetadataGroup::Thumbnail);
    }
    if ifd == Ifd::MakerNote {
        return TagClass::Group(MetadataGroup::MakerNote);
    }
    if ifd == Ifd::Gps {
        return TagClass::Group(MetadataGroup::Gps);
    }
    if ifd == Ifd::Interop {
        // Interoperability index/version describe the file's conformance, not the subject.
        return TagClass::Structural;
    }
    if tag == 0x927C {
        return TagClass::Group(MetadataGroup::MakerNote);
    }
    if tag == 0x8825 {
        // The GPS pointer itself only exists to reach the GPS IFD.
        return TagClass::Group(MetadataGroup::Gps);
    }
    if tag == 0x0201 || tag == 0x0202 {
        // ThumbnailOffset / ThumbnailLength.
        return TagClass::Group(MetadataGroup::Thumbnail);
    }
    let structural = match ifd {
        Ifd::Primary => STRUCTURAL_IFD0.contains(&tag),
        Ifd::Exif => STRUCTURAL_EXIF.contains(&tag),
        _ => false,
    };
    if structural {
        return TagClass::Structural;
    }
    if SERIALS_AND_IDS.contains(&tag) {
        return TagClass::Group(MetadataGroup::SerialsAndIds);
    }
    if CAMERA_MAKE_MODEL.contains(&tag) {
        return TagClass::Group(MetadataGroup::CameraMakeModel);
    }
    if LENS_INFO.contains(&tag) {
        return TagClass::Group(MetadataGroup::LensInfo);
    }
    if ATTRIBUTION.contains(&tag) {
        return TagClass::Group(MetadataGroup::Attribution);
    }
    if SOFTWARE.contains(&tag) {
        return TagClass::Group(MetadataGroup::Software);
    }
    if (ifd == Ifd::Primary && TIMESTAMP_TAGS_IFD0.contains(&tag))
        || (ifd == Ifd::Exif && TIMESTAMP_TAGS_EXIF.contains(&tag))
    {
        return TagClass::Group(MetadataGroup::Timestamps);
    }
    if DESCRIPTIVE.contains(&tag) {
        return TagClass::Group(MetadataGroup::Descriptive);
    }
    if EXIF_TECHNICAL.contains(&tag) {
        return TagClass::Group(MetadataGroup::ExifTechnical);
    }
    TagClass::Unclassified
}

/// XMP properties, classified by namespace URI and local name.
///
/// The full mapping (namespace prefix → URI) this build understands:
///
/// | Prefix | URI |
/// |---|---|
/// | `dc` | `http://purl.org/dc/elements/1.1/` |
/// | `xmp` | `http://ns.adobe.com/xap/1.0/` |
/// | `xmpRights` | `http://ns.adobe.com/xap/1.0/rights/` |
/// | `xmpMM` | `http://ns.adobe.com/xap/1.0/mm/` |
/// | `photoshop` | `http://ns.adobe.com/photoshop/1.0/` |
/// | `tiff` | `http://ns.adobe.com/tiff/1.0/` |
/// | `exif` | `http://ns.adobe.com/exif/1.0/` |
/// | `exifEX` | `http://cipa.jp/exif/1.0/` |
/// | `aux` | `http://ns.adobe.com/exif/1.0/aux/` |
/// | `Iptc4xmpCore` | `http://iptc.org/std/Iptc4xmpCore/1.0/xmlns/` |
/// | `Iptc4xmpExt` | `http://iptc.org/std/Iptc4xmpExt/2008-02-29/` |
/// | `crs` | `http://ns.adobe.com/camera-raw-settings/1.0/` |
/// | `plus` | `http://ns.useplus.org/ldf/xmp/1.0/` |
pub mod xmp_ns {
    /// Dublin Core.
    pub const DC: &str = "http://purl.org/dc/elements/1.1/";
    /// XMP basic.
    pub const XMP: &str = "http://ns.adobe.com/xap/1.0/";
    /// XMP rights management.
    pub const XMP_RIGHTS: &str = "http://ns.adobe.com/xap/1.0/rights/";
    /// XMP media management.
    pub const XMP_MM: &str = "http://ns.adobe.com/xap/1.0/mm/";
    /// Photoshop.
    pub const PHOTOSHOP: &str = "http://ns.adobe.com/photoshop/1.0/";
    /// TIFF properties.
    pub const TIFF: &str = "http://ns.adobe.com/tiff/1.0/";
    /// EXIF properties.
    pub const EXIF: &str = "http://ns.adobe.com/exif/1.0/";
    /// EXIF 2.3 extensions (CIPA).
    pub const EXIF_EX: &str = "http://cipa.jp/exif/1.0/";
    /// Camera Raw auxiliary.
    pub const AUX: &str = "http://ns.adobe.com/exif/1.0/aux/";
    /// IPTC Core.
    pub const IPTC_CORE: &str = "http://iptc.org/std/Iptc4xmpCore/1.0/xmlns/";
    /// IPTC Extension.
    pub const IPTC_EXT: &str = "http://iptc.org/std/Iptc4xmpExt/2008-02-29/";
    /// Camera Raw settings.
    pub const CRS: &str = "http://ns.adobe.com/camera-raw-settings/1.0/";
    /// PLUS licensing.
    pub const PLUS: &str = "http://ns.useplus.org/ldf/xmp/1.0/";
}

/// Classify an XMP property.
///
/// Exact assignments:
///
/// * **Gps** — `exif:GPS*`, `exifEX:GPS*`, `Iptc4xmpCore:Location`,
///   `Iptc4xmpExt:LocationCreated`, `Iptc4xmpExt:LocationShown`,
///   `photoshop:City`/`State`/`Country`/`Location`.
/// * **SerialsAndIds** — `exifEX:BodySerialNumber`, `exifEX:LensSerialNumber`,
///   `exifEX:CameraOwnerName`, `exif:ImageUniqueID`, `aux:SerialNumber`,
///   `aux:LensSerialNumber`.
/// * **Attribution** — `dc:creator`, `dc:rights`, every `xmpRights:*`,
///   `photoshop:Credit`, `photoshop:Source`, `plus:*`.
/// * **Timestamps** — `xmp:CreateDate`, `xmp:ModifyDate`, `xmp:MetadataDate`,
///   `exif:DateTimeOriginal`, `exif:DateTimeDigitized`, `photoshop:DateCreated`.
/// * **EditHistory** — every `xmpMM:*`.
/// * **Descriptive** — `dc:title`, `dc:description`, `dc:subject`, `xmp:Label`,
///   `xmp:Rating`, `photoshop:Headline`, `photoshop:Instructions`,
///   `Iptc4xmpCore:*` (other than location).
/// * **Software** — `xmp:CreatorTool`, `crs:*`.
/// * **CameraMakeModel** — `tiff:Make`, `tiff:Model`.
/// * **LensInfo** — `exifEX:Lens*`, `aux:Lens*`.
/// * **Structural** — `tiff:ImageWidth`, `tiff:ImageLength`, `tiff:Orientation`,
///   `tiff:XResolution`, `tiff:YResolution`, `tiff:ResolutionUnit`,
///   `tiff:BitsPerSample`, `tiff:PhotometricInterpretation`, `tiff:Compression`,
///   `tiff:SamplesPerPixel`, `exif:PixelXDimension`, `exif:PixelYDimension`,
///   `exif:ColorSpace`, `exif:ExifVersion`.
/// * everything else — `Unclassified`.
pub fn classify_xmp(ns: &str, local: &str) -> TagClass {
    use xmp_ns::*;
    if ns == XMP_MM {
        return TagClass::Group(MetadataGroup::EditHistory);
    }
    if ns == PLUS {
        return TagClass::Group(MetadataGroup::Attribution);
    }
    if ns == CRS {
        return TagClass::Group(MetadataGroup::Software);
    }
    if (ns == EXIF || ns == EXIF_EX) && local.starts_with("GPS") {
        return TagClass::Group(MetadataGroup::Gps);
    }
    match (ns, local) {
        (TIFF, "ImageWidth")
        | (TIFF, "ImageLength")
        | (TIFF, "Orientation")
        | (TIFF, "XResolution")
        | (TIFF, "YResolution")
        | (TIFF, "ResolutionUnit")
        | (TIFF, "BitsPerSample")
        | (TIFF, "PhotometricInterpretation")
        | (TIFF, "Compression")
        | (TIFF, "SamplesPerPixel")
        | (EXIF, "PixelXDimension")
        | (EXIF, "PixelYDimension")
        | (EXIF, "ColorSpace")
        | (EXIF, "ExifVersion") => TagClass::Structural,

        (TIFF, "Make") | (TIFF, "Model") => TagClass::Group(MetadataGroup::CameraMakeModel),

        (EXIF_EX, "BodySerialNumber")
        | (EXIF_EX, "LensSerialNumber")
        | (EXIF_EX, "CameraOwnerName")
        | (EXIF, "ImageUniqueID")
        | (AUX, "SerialNumber")
        | (AUX, "LensSerialNumber") => TagClass::Group(MetadataGroup::SerialsAndIds),

        (DC, "creator") | (DC, "rights") | (PHOTOSHOP, "Credit") | (PHOTOSHOP, "Source") => {
            TagClass::Group(MetadataGroup::Attribution)
        }
        (XMP_RIGHTS, _) => TagClass::Group(MetadataGroup::Attribution),

        (XMP, "CreateDate")
        | (XMP, "ModifyDate")
        | (XMP, "MetadataDate")
        | (EXIF, "DateTimeOriginal")
        | (EXIF, "DateTimeDigitized")
        | (PHOTOSHOP, "DateCreated") => TagClass::Group(MetadataGroup::Timestamps),

        (XMP, "CreatorTool") => TagClass::Group(MetadataGroup::Software),

        (DC, "title")
        | (DC, "description")
        | (DC, "subject")
        | (XMP, "Label")
        | (XMP, "Rating")
        | (PHOTOSHOP, "Headline")
        | (PHOTOSHOP, "Instructions") => TagClass::Group(MetadataGroup::Descriptive),

        (PHOTOSHOP, "City")
        | (PHOTOSHOP, "State")
        | (PHOTOSHOP, "Country")
        | (PHOTOSHOP, "Location") => TagClass::Group(MetadataGroup::Gps),

        (IPTC_CORE, "Location") | (IPTC_EXT, "LocationCreated") | (IPTC_EXT, "LocationShown") => {
            TagClass::Group(MetadataGroup::Gps)
        }
        (IPTC_CORE, _) | (IPTC_EXT, _) => TagClass::Group(MetadataGroup::Descriptive),

        (EXIF_EX, l) if l.starts_with("Lens") => TagClass::Group(MetadataGroup::LensInfo),
        (AUX, l) if l.starts_with("Lens") => TagClass::Group(MetadataGroup::LensInfo),

        (EXIF, _) | (EXIF_EX, _) => TagClass::Group(MetadataGroup::ExifTechnical),
        (TIFF, _) => TagClass::Group(MetadataGroup::ExifTechnical),

        _ => TagClass::Unclassified,
    }
}

/// IPTC-IIM dataset classification, by `record:dataset`.
///
/// Exact assignments:
///
/// * **Attribution** — 2:80 By-line, 2:85 By-line Title, 2:110 Credit, 2:115 Source,
///   2:116 Copyright Notice, 2:118 Contact.
/// * **Gps** — 2:90 City, 2:92 Sub-location, 2:95 Province/State,
///   2:100 Country/Primary Location Code, 2:101 Country/Primary Location Name.
/// * **Timestamps** — 2:55 Date Created, 2:60 Time Created, 2:62 Digital Creation Date,
///   2:63 Digital Creation Time.
/// * **Descriptive** — 2:5 Object Name, 2:25 Keywords, 2:105 Headline, 2:120 Caption,
///   2:122 Writer/Editor, 2:40 Special Instructions, 2:10 Urgency, 2:15 Category,
///   2:20 Supplemental Category.
/// * **Software** — 2:65 Originating Program, 2:70 Program Version.
/// * **Structural** — record 1 (envelope) and record 7 (pre-object data) datasets.
/// * everything else — `Unclassified`.
pub fn classify_iptc(record: u8, dataset: u8) -> TagClass {
    if record == 1 || record == 7 {
        return TagClass::Structural;
    }
    if record != 2 {
        return TagClass::Unclassified;
    }
    match dataset {
        80 | 85 | 110 | 115 | 116 | 118 => TagClass::Group(MetadataGroup::Attribution),
        90 | 92 | 95 | 100 | 101 => TagClass::Group(MetadataGroup::Gps),
        55 | 60 | 62 | 63 => TagClass::Group(MetadataGroup::Timestamps),
        5 | 10 | 15 | 20 | 25 | 40 | 105 | 120 | 122 => TagClass::Group(MetadataGroup::Descriptive),
        65 | 70 => TagClass::Group(MetadataGroup::Software),
        _ => TagClass::Unclassified,
    }
}

/// Human-readable name for an EXIF tag, or `None` when this build does not know it.
///
/// Used in the dropped-field report so users see names rather than hex. Never invents a
/// name: unknown tags are reported as `0xNNNN`.
pub fn exif_tag_name(ifd: Ifd, tag: u16) -> Option<&'static str> {
    if ifd == Ifd::Gps {
        return Some(match tag {
            0x0000 => "GPSVersionID",
            0x0001 => "GPSLatitudeRef",
            0x0002 => "GPSLatitude",
            0x0003 => "GPSLongitudeRef",
            0x0004 => "GPSLongitude",
            0x0005 => "GPSAltitudeRef",
            0x0006 => "GPSAltitude",
            0x0007 => "GPSTimeStamp",
            0x0008 => "GPSSatellites",
            0x0009 => "GPSStatus",
            0x000A => "GPSMeasureMode",
            0x000B => "GPSDOP",
            0x000C => "GPSSpeedRef",
            0x000D => "GPSSpeed",
            0x000E => "GPSTrackRef",
            0x000F => "GPSTrack",
            0x0010 => "GPSImgDirectionRef",
            0x0011 => "GPSImgDirection",
            0x0012 => "GPSMapDatum",
            0x0013 => "GPSDestLatitudeRef",
            0x0014 => "GPSDestLatitude",
            0x0015 => "GPSDestLongitudeRef",
            0x0016 => "GPSDestLongitude",
            0x0017 => "GPSDestBearingRef",
            0x0018 => "GPSDestBearing",
            0x0019 => "GPSDestDistanceRef",
            0x001A => "GPSDestDistance",
            0x001B => "GPSProcessingMethod",
            0x001C => "GPSAreaInformation",
            0x001D => "GPSDateStamp",
            0x001E => "GPSDifferential",
            0x001F => "GPSHPositioningError",
            _ => return None,
        });
    }
    Some(match tag {
        0x0100 => "ImageWidth",
        0x0101 => "ImageLength",
        0x0102 => "BitsPerSample",
        0x0103 => "Compression",
        0x0106 => "PhotometricInterpretation",
        0x0108 => "CellWidth",
        0x0109 => "CellLength",
        0x010E => "ImageDescription",
        0x010F => "Make",
        0x0110 => "Model",
        0x0111 => "StripOffsets",
        0x0112 => "Orientation",
        0x0115 => "SamplesPerPixel",
        0x0116 => "RowsPerStrip",
        0x0117 => "StripByteCounts",
        0x011A => "XResolution",
        0x011B => "YResolution",
        0x011C => "PlanarConfiguration",
        0x0128 => "ResolutionUnit",
        0x012D => "TransferFunction",
        0x0131 => "Software",
        0x0132 => "DateTime",
        0x013B => "Artist",
        0x013E => "WhitePoint",
        0x013F => "PrimaryChromaticities",
        0x0140 => "ColorMap",
        0x0201 => "ThumbnailOffset",
        0x0202 => "ThumbnailLength",
        0x0211 => "YCbCrCoefficients",
        0x0212 => "YCbCrSubSampling",
        0x0213 => "YCbCrPositioning",
        0x0214 => "ReferenceBlackWhite",
        0x8298 => "Copyright",
        0x829A => "ExposureTime",
        0x829D => "FNumber",
        0x8769 => "ExifOffset",
        0x8822 => "ExposureProgram",
        0x8824 => "SpectralSensitivity",
        0x8825 => "GPSInfo",
        0x8827 => "PhotographicSensitivity",
        0x8828 => "OECF",
        0x8830 => "SensitivityType",
        0x8831 => "StandardOutputSensitivity",
        0x8832 => "RecommendedExposureIndex",
        0x8833 => "ISOSpeed",
        0x8834 => "ISOSpeedLatitudeyyy",
        0x8835 => "ISOSpeedLatitudezzz",
        0x9000 => "ExifVersion",
        0x9003 => "DateTimeOriginal",
        0x9004 => "DateTimeDigitized",
        0x9010 => "OffsetTime",
        0x9011 => "OffsetTimeOriginal",
        0x9012 => "OffsetTimeDigitized",
        0x9101 => "ComponentsConfiguration",
        0x9102 => "CompressedBitsPerPixel",
        0x9201 => "ShutterSpeedValue",
        0x9202 => "ApertureValue",
        0x9203 => "BrightnessValue",
        0x9204 => "ExposureBiasValue",
        0x9205 => "MaxApertureValue",
        0x9206 => "SubjectDistance",
        0x9207 => "MeteringMode",
        0x9208 => "LightSource",
        0x9209 => "Flash",
        0x920A => "FocalLength",
        0x9214 => "SubjectArea",
        0x927C => "MakerNote",
        0x9286 => "UserComment",
        0x9290 => "SubSecTime",
        0x9291 => "SubSecTimeOriginal",
        0x9292 => "SubSecTimeDigitized",
        0x9400 => "AmbientTemperature",
        0x9401 => "Humidity",
        0x9402 => "Pressure",
        0x9403 => "WaterDepth",
        0x9404 => "Acceleration",
        0x9405 => "CameraElevationAngle",
        0x9C9B => "XPTitle",
        0x9C9C => "XPComment",
        0x9C9D => "XPAuthor",
        0x9C9E => "XPKeywords",
        0x9C9F => "XPSubject",
        0xA000 => "FlashpixVersion",
        0xA001 => "ColorSpace",
        0xA002 => "PixelXDimension",
        0xA003 => "PixelYDimension",
        0xA004 => "RelatedSoundFile",
        0xA005 => "InteroperabilityOffset",
        0xA20B => "FlashEnergy",
        0xA20C => "SpatialFrequencyResponse",
        0xA20E => "FocalPlaneXResolution",
        0xA20F => "FocalPlaneYResolution",
        0xA210 => "FocalPlaneResolutionUnit",
        0xA214 => "SubjectLocation",
        0xA215 => "ExposureIndex",
        0xA217 => "SensingMethod",
        0xA300 => "FileSource",
        0xA301 => "SceneType",
        0xA302 => "CFAPattern",
        0xA401 => "CustomRendered",
        0xA402 => "ExposureMode",
        0xA403 => "WhiteBalance",
        0xA404 => "DigitalZoomRatio",
        0xA405 => "FocalLengthIn35mmFilm",
        0xA406 => "SceneCaptureType",
        0xA407 => "GainControl",
        0xA408 => "Contrast",
        0xA409 => "Saturation",
        0xA40A => "Sharpness",
        0xA40B => "DeviceSettingDescription",
        0xA40C => "SubjectDistanceRange",
        0xA420 => "ImageUniqueID",
        0xA430 => "CameraOwnerName",
        0xA431 => "BodySerialNumber",
        0xA432 => "LensSpecification",
        0xA433 => "LensMake",
        0xA434 => "LensModel",
        0xA435 => "LensSerialNumber",
        0xA460 => "CompositeImage",
        0xA461 => "CompositeImageCount",
        0xA462 => "CompositeImageExposureTimes",
        0xA500 => "Gamma",
        _ => return None,
    })
}

/// Display label for a tag, falling back to the hex id.
pub fn exif_label(ifd: Ifd, tag: u16) -> String {
    match exif_tag_name(ifd, tag) {
        Some(n) => n.to_string(),
        None => format!("0x{tag:04X}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn privacy_relevant_tags_land_in_the_right_groups() {
        assert_eq!(
            classify_exif(Ifd::Exif, 0xA431),
            TagClass::Group(MetadataGroup::SerialsAndIds)
        );
        assert_eq!(
            classify_exif(Ifd::Exif, 0xA435),
            TagClass::Group(MetadataGroup::SerialsAndIds)
        );
        assert_eq!(
            classify_exif(Ifd::Exif, 0xA430),
            TagClass::Group(MetadataGroup::SerialsAndIds)
        );
        assert_eq!(
            classify_exif(Ifd::Exif, 0xA420),
            TagClass::Group(MetadataGroup::SerialsAndIds)
        );
        assert_eq!(
            classify_exif(Ifd::Exif, 0x927C),
            TagClass::Group(MetadataGroup::MakerNote)
        );
        for &t in GPS_TAGS {
            assert_eq!(
                classify_exif(Ifd::Gps, t),
                TagClass::Group(MetadataGroup::Gps),
                "GPS tag 0x{t:04X}"
            );
        }
        assert_eq!(
            classify_exif(Ifd::Primary, 0x8825),
            TagClass::Group(MetadataGroup::Gps)
        );
    }

    #[test]
    fn the_thumbnail_ifd_is_a_group_whatever_it_contains() {
        for tag in [0x0100u16, 0x0112, 0x0201, 0x0202, 0x829A] {
            assert_eq!(
                classify_exif(Ifd::Thumbnail, tag),
                TagClass::Group(MetadataGroup::Thumbnail),
                "IFD1 tag 0x{tag:04X}"
            );
        }
    }

    #[test]
    fn timestamps_cover_subsec_and_offset_variants() {
        assert_eq!(
            classify_exif(Ifd::Primary, 0x0132),
            TagClass::Group(MetadataGroup::Timestamps)
        );
        for t in [
            0x9003u16, 0x9004, 0x9010, 0x9011, 0x9012, 0x9290, 0x9291, 0x9292,
        ] {
            assert_eq!(
                classify_exif(Ifd::Exif, t),
                TagClass::Group(MetadataGroup::Timestamps),
                "0x{t:04X}"
            );
        }
    }

    #[test]
    fn structural_tags_are_not_privacy_metadata() {
        for t in [0x0100u16, 0x0101, 0x0112, 0x011A, 0x011B, 0x0128] {
            assert_eq!(
                classify_exif(Ifd::Primary, t),
                TagClass::Structural,
                "0x{t:04X}"
            );
        }
        for t in [0x9000u16, 0xA001, 0xA002, 0xA003] {
            assert_eq!(
                classify_exif(Ifd::Exif, t),
                TagClass::Structural,
                "0x{t:04X}"
            );
        }
    }

    #[test]
    fn attribution_and_technical_are_separate() {
        assert_eq!(
            classify_exif(Ifd::Primary, 0x013B),
            TagClass::Group(MetadataGroup::Attribution)
        );
        assert_eq!(
            classify_exif(Ifd::Primary, 0x8298),
            TagClass::Group(MetadataGroup::Attribution)
        );
        assert_eq!(
            classify_exif(Ifd::Exif, 0x829A),
            TagClass::Group(MetadataGroup::ExifTechnical)
        );
        assert_eq!(
            classify_exif(Ifd::Exif, 0x8827),
            TagClass::Group(MetadataGroup::ExifTechnical)
        );
    }

    #[test]
    fn unknown_tags_are_unclassified_not_guessed() {
        assert_eq!(classify_exif(Ifd::Primary, 0xDEAD), TagClass::Unclassified);
        assert_eq!(exif_tag_name(Ifd::Primary, 0xDEAD), None);
        assert_eq!(exif_label(Ifd::Primary, 0xDEAD), "0xDEAD");
    }

    #[test]
    fn xmp_classification() {
        use xmp_ns::*;
        assert_eq!(
            classify_xmp(DC, "creator"),
            TagClass::Group(MetadataGroup::Attribution)
        );
        assert_eq!(
            classify_xmp(DC, "rights"),
            TagClass::Group(MetadataGroup::Attribution)
        );
        assert_eq!(
            classify_xmp(XMP_RIGHTS, "Marked"),
            TagClass::Group(MetadataGroup::Attribution)
        );
        assert_eq!(
            classify_xmp(XMP_RIGHTS, "WebStatement"),
            TagClass::Group(MetadataGroup::Attribution)
        );
        assert_eq!(
            classify_xmp(PHOTOSHOP, "Credit"),
            TagClass::Group(MetadataGroup::Attribution)
        );
        assert_eq!(
            classify_xmp(EXIF, "GPSLatitude"),
            TagClass::Group(MetadataGroup::Gps)
        );
        assert_eq!(
            classify_xmp(PHOTOSHOP, "City"),
            TagClass::Group(MetadataGroup::Gps)
        );
        assert_eq!(
            classify_xmp(XMP_MM, "History"),
            TagClass::Group(MetadataGroup::EditHistory)
        );
        assert_eq!(
            classify_xmp(XMP_MM, "DocumentID"),
            TagClass::Group(MetadataGroup::EditHistory)
        );
        assert_eq!(classify_xmp(TIFF, "Orientation"), TagClass::Structural);
        assert_eq!(classify_xmp(EXIF, "PixelXDimension"), TagClass::Structural);
        assert_eq!(
            classify_xmp(EXIF_EX, "BodySerialNumber"),
            TagClass::Group(MetadataGroup::SerialsAndIds)
        );
        assert_eq!(
            classify_xmp(EXIF_EX, "LensModel"),
            TagClass::Group(MetadataGroup::LensInfo)
        );
        assert_eq!(
            classify_xmp("http://example.invalid/custom/", "Thing"),
            TagClass::Unclassified
        );
    }

    #[test]
    fn iptc_classification() {
        assert_eq!(
            classify_iptc(2, 80),
            TagClass::Group(MetadataGroup::Attribution)
        );
        assert_eq!(
            classify_iptc(2, 116),
            TagClass::Group(MetadataGroup::Attribution)
        );
        assert_eq!(classify_iptc(2, 90), TagClass::Group(MetadataGroup::Gps));
        assert_eq!(
            classify_iptc(2, 120),
            TagClass::Group(MetadataGroup::Descriptive)
        );
        assert_eq!(
            classify_iptc(2, 55),
            TagClass::Group(MetadataGroup::Timestamps)
        );
        assert_eq!(classify_iptc(1, 90), TagClass::Structural);
        assert_eq!(classify_iptc(2, 254), TagClass::Unclassified);
    }
}
