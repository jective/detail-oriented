//! EXIF reading (kamadak-exif) and writing (little_exif).
//!
//! Reading and writing are deliberately different crates: `kamadak-exif` is a careful,
//! read-only parser that gives us every field with its IFD and type, and `little_exif`
//! can *encode* an IFD tree. The brief is explicit that a read-only parser is not
//! sufficient for metadata writing.
//!
//! The write path never edits the source block in place. It builds a **new** IFD tree from
//! the fields the policy keeps, which is why "write only what the policy keeps" is
//! structurally true rather than a promise: a field that is not copied cannot survive.

use crate::groups::{classify_exif, exif_label, Ifd, TagClass};
use do_types::error::{DoError, DoResult, ErrorCode};
use little_exif::exif_tag::ExifTag;
use little_exif::ifd::ExifTagGroup;
use little_exif::metadata::Metadata;
use little_exif::rational::{iR64, uR64};

/// The six-byte APP1 EXIF identifier.
pub const EXIF_PREFIX: &[u8] = b"Exif\0\0";

/// Strip the `Exif\0\0` identifier if the blob carries it, so what remains starts with the
/// TIFF header (`II*\0` or `MM\0*`).
pub fn strip_prefix(blob: &[u8]) -> &[u8] {
    if blob.len() > EXIF_PREFIX.len() && blob.starts_with(EXIF_PREFIX) {
        &blob[EXIF_PREFIX.len()..]
    } else {
        blob
    }
}

/// One field's value, owned so it can be re-encoded.
#[derive(Debug, Clone, PartialEq)]
pub enum ExifValue {
    /// BYTE.
    Byte(Vec<u8>),
    /// ASCII (NUL terminators removed; multiple strings joined with `\0`).
    Ascii(String),
    /// SHORT.
    Short(Vec<u16>),
    /// LONG.
    Long(Vec<u32>),
    /// RATIONAL (numerator, denominator).
    Rational(Vec<(u32, u32)>),
    /// SBYTE.
    SByte(Vec<i8>),
    /// UNDEFINED.
    Undefined(Vec<u8>),
    /// SSHORT.
    SShort(Vec<i16>),
    /// SLONG.
    SLong(Vec<i32>),
    /// SRATIONAL.
    SRational(Vec<(i32, i32)>),
    /// FLOAT.
    Float(Vec<f32>),
    /// DOUBLE.
    DoubleF(Vec<f64>),
}

/// One parsed EXIF field.
#[derive(Debug, Clone, PartialEq)]
pub struct ExifField {
    /// Which directory it came from.
    pub ifd: Ifd,
    /// Tag id.
    pub tag: u16,
    /// Known name, or `0xNNNN`.
    pub name: String,
    /// Human-readable rendering for the inspector.
    pub display: String,
    /// Classification.
    pub class: TagClass,
    /// Value.
    pub value: ExifValue,
}

/// A parsed EXIF block.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ExifTable {
    /// Every field found, in file order.
    pub fields: Vec<ExifField>,
    /// True if the source block was little-endian.
    pub little_endian: bool,
    /// The IFD1 thumbnail bytes, if present and extractable.
    pub thumbnail: Option<Vec<u8>>,
    /// Non-fatal parse warnings.
    pub warnings: Vec<String>,
}

impl ExifTable {
    /// Find a field by IFD and tag.
    pub fn field(&self, ifd: Ifd, tag: u16) -> Option<&ExifField> {
        self.fields.iter().find(|f| f.ifd == ifd && f.tag == tag)
    }
    /// Orientation value as stored, if present.
    pub fn orientation(&self) -> Option<u16> {
        match self.field(Ifd::Primary, 0x0112).map(|f| &f.value) {
            Some(ExifValue::Short(v)) => v.first().copied(),
            _ => None,
        }
    }
}

fn ifd_of(context: exif::Context, ifd_num: exif::In) -> Ifd {
    match context {
        exif::Context::Tiff => {
            if ifd_num == exif::In::THUMBNAIL {
                Ifd::Thumbnail
            } else {
                Ifd::Primary
            }
        }
        exif::Context::Exif => Ifd::Exif,
        exif::Context::Gps => Ifd::Gps,
        exif::Context::Interop => Ifd::Interop,
        _ => Ifd::Primary,
    }
}

fn value_of(v: &exif::Value) -> ExifValue {
    match v {
        exif::Value::Byte(b) => ExifValue::Byte(b.clone()),
        exif::Value::Ascii(parts) => ExifValue::Ascii(
            parts
                .iter()
                .map(|p| String::from_utf8_lossy(p).into_owned())
                .collect::<Vec<_>>()
                .join("\0"),
        ),
        exif::Value::Short(s) => ExifValue::Short(s.clone()),
        exif::Value::Long(l) => ExifValue::Long(l.clone()),
        exif::Value::Rational(r) => {
            ExifValue::Rational(r.iter().map(|x| (x.num, x.denom)).collect())
        }
        exif::Value::SByte(b) => ExifValue::SByte(b.clone()),
        exif::Value::Undefined(b, _) => ExifValue::Undefined(b.clone()),
        exif::Value::SShort(s) => ExifValue::SShort(s.clone()),
        exif::Value::SLong(l) => ExifValue::SLong(l.clone()),
        exif::Value::SRational(r) => {
            ExifValue::SRational(r.iter().map(|x| (x.num, x.denom)).collect())
        }
        exif::Value::Float(f) => ExifValue::Float(f.clone()),
        exif::Value::Double(d) => ExifValue::DoubleF(d.clone()),
        // `Unknown` carries a type code this build does not model; keep the raw bytes so
        // nothing is silently invented.
        other => ExifValue::Undefined(format!("{other:?}").into_bytes()),
    }
}

/// Parse an EXIF block (with or without the `Exif\0\0` identifier).
pub fn parse(blob: &[u8]) -> DoResult<ExifTable> {
    let data = strip_prefix(blob).to_vec();
    let mut reader = exif::Reader::new();
    reader.continue_on_error(true);
    let (exif_data, mut warnings) = match reader.read_raw(data) {
        Ok(e) => (e, Vec::new()),
        Err(exif::Error::PartialResult(partial)) => {
            let (e, errors) = partial.into_inner();
            let notes = errors
                .iter()
                .take(8)
                .map(|e| e.to_string())
                .collect::<Vec<_>>();
            (
                e,
                vec![format!(
                    "the EXIF block is partly damaged and was read as far as possible ({} problem(s)): {}",
                    errors.len(),
                    notes.join("; ")
                )],
            )
        }
        Err(e) => {
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                "the EXIF block could not be parsed",
            )
            .with_detail(e.to_string()))
        }
    };

    let mut table = ExifTable {
        little_endian: exif_data.little_endian(),
        ..Default::default()
    };

    let mut thumb_offset: Option<u32> = None;
    let mut thumb_length: Option<u32> = None;

    for field in exif_data.fields() {
        let ifd = ifd_of(field.tag.context(), field.ifd_num);
        let tag = field.tag.number();
        if ifd == Ifd::Thumbnail {
            match tag {
                0x0201 => {
                    thumb_offset = first_u32(&field.value);
                }
                0x0202 => {
                    thumb_length = first_u32(&field.value);
                }
                _ => {}
            }
        }
        table.fields.push(ExifField {
            ifd,
            tag,
            name: exif_label(ifd, tag),
            display: field.display_value().to_string(),
            class: classify_exif(ifd, tag),
            value: value_of(&field.value),
        });
    }

    if let (Some(off), Some(len)) = (thumb_offset, thumb_length) {
        let buf = exif_data.buf();
        let start = off as usize;
        let end = start.saturating_add(len as usize);
        if end <= buf.len() && len > 0 {
            table.thumbnail = Some(buf[start..end].to_vec());
        } else {
            warnings.push(format!(
                "the embedded thumbnail is declared at offset {off} length {len} but the EXIF block is only {} bytes; it was not read",
                buf.len()
            ));
        }
    }
    table.warnings = warnings;
    Ok(table)
}

fn first_u32(v: &exif::Value) -> Option<u32> {
    match v {
        exif::Value::Long(l) => l.first().copied(),
        exif::Value::Short(s) => s.first().map(|x| *x as u32),
        _ => None,
    }
}

fn group_of(ifd: Ifd) -> ExifTagGroup {
    match ifd {
        Ifd::Exif => ExifTagGroup::EXIF,
        Ifd::Gps => ExifTagGroup::GPS,
        Ifd::Interop => ExifTagGroup::INTEROP,
        // little_exif models IFD0 and IFD1 as "generic" IFD number 0 and 1.
        Ifd::Primary | Ifd::Thumbnail | Ifd::MakerNote => ExifTagGroup::GENERIC,
    }
}

/// Turn a field into a `little_exif` tag. Uses the typed variant where the tag is known to
/// `little_exif` (so it validates component counts) and an `Unknown*` variant otherwise.
fn to_little_exif(field: &ExifField) -> Option<ExifTag> {
    let group = group_of(field.ifd);
    let tag = field.tag;
    // Offsets are recomputed by the encoder; copying them verbatim would corrupt the block.
    if matches!(
        tag,
        0x8769 | 0x8825 | 0xA005 | 0x0111 | 0x0117 | 0x0201 | 0x0202
    ) {
        return None;
    }
    Some(match &field.value {
        ExifValue::Byte(v) => ExifTag::UnknownINT8U(v.clone(), tag, group),
        ExifValue::Ascii(s) => ExifTag::UnknownSTRING(s.clone(), tag, group),
        ExifValue::Short(v) => ExifTag::UnknownINT16U(v.clone(), tag, group),
        ExifValue::Long(v) => ExifTag::UnknownINT32U(v.clone(), tag, group),
        ExifValue::Rational(v) => ExifTag::UnknownRATIONAL64U(
            v.iter()
                .map(|(n, d)| uR64 {
                    nominator: *n,
                    denominator: *d,
                })
                .collect(),
            tag,
            group,
        ),
        ExifValue::SByte(v) => ExifTag::UnknownINT8S(v.clone(), tag, group),
        ExifValue::Undefined(v) => ExifTag::UnknownUNDEF(v.clone(), tag, group),
        ExifValue::SShort(v) => ExifTag::UnknownINT16S(v.clone(), tag, group),
        ExifValue::SLong(v) => ExifTag::UnknownINT32S(v.clone(), tag, group),
        ExifValue::SRational(v) => ExifTag::UnknownRATIONAL64S(
            v.iter()
                .map(|(n, d)| iR64 {
                    nominator: *n,
                    denominator: *d,
                })
                .collect(),
            tag,
            group,
        ),
        ExifValue::Float(v) => ExifTag::UnknownFLOAT(v.clone(), tag, group),
        ExifValue::DoubleF(v) => ExifTag::UnknownDOUBLE(v.clone(), tag, group),
    })
}

/// What the writer should stamp into the new block.
#[derive(Debug, Clone, PartialEq)]
pub struct ExifRewrite {
    /// Output pixel width (written to ImageWidth 0x0100 and PixelXDimension 0xA002).
    pub width: u32,
    /// Output pixel height (0x0101 / 0xA003).
    pub height: u32,
    /// Orientation to write. `Some(1)` after the pixels have been rotated.
    pub orientation: Option<u16>,
    /// X/Y resolution and unit (0x011A / 0x011B / 0x0128). `None` removes them.
    pub resolution: Option<(f64, f64, u16)>,
    /// Thumbnail bytes to keep in IFD1, if the policy allows and geometry is unchanged.
    pub thumbnail: Option<Vec<u8>>,
}

fn rational_from(v: f64) -> uR64 {
    // Densities are stored as RATIONAL. Two decimal places is enough for every unit the app
    // offers (ppi, ppcm, ppm) and keeps the denominator small and exact.
    let denominator = 100u32;
    let nominator = (v * denominator as f64).round().max(0.0) as u32;
    uR64 {
        nominator,
        denominator,
    }
}

/// Build a new EXIF block from the kept fields plus the rewritten structural fields.
///
/// Returns the TIFF-structured bytes **without** the `Exif\0\0` identifier; container code
/// adds whatever prefix the destination needs.
pub fn write(kept: &[&ExifField], rewrite: &ExifRewrite) -> DoResult<Vec<u8>> {
    let mut metadata = Metadata::new();

    for field in kept {
        if field.ifd == Ifd::Thumbnail {
            continue; // IFD1 is rebuilt below, never copied field by field.
        }
        // Structural fields are always regenerated from `rewrite`, so skip the stale ones.
        if is_rewritten(field.ifd, field.tag) {
            continue;
        }
        if let Some(tag) = to_little_exif(field) {
            metadata.get_ifd_mut(group_of(field.ifd), 0).set_tag(tag);
        }
    }

    // Structural rewrites.
    metadata
        .get_ifd_mut(ExifTagGroup::GENERIC, 0)
        .set_tag(ExifTag::ImageWidth(vec![rewrite.width]));
    metadata
        .get_ifd_mut(ExifTagGroup::GENERIC, 0)
        .set_tag(ExifTag::ImageHeight(vec![rewrite.height]));
    metadata
        .get_ifd_mut(ExifTagGroup::EXIF, 0)
        .set_tag(ExifTag::ExifImageWidth(vec![rewrite.width]));
    metadata
        .get_ifd_mut(ExifTagGroup::EXIF, 0)
        .set_tag(ExifTag::ExifImageHeight(vec![rewrite.height]));
    if let Some(o) = rewrite.orientation {
        metadata
            .get_ifd_mut(ExifTagGroup::GENERIC, 0)
            .set_tag(ExifTag::Orientation(vec![o]));
    }
    if let Some((x, y, unit)) = rewrite.resolution {
        let ifd = metadata.get_ifd_mut(ExifTagGroup::GENERIC, 0);
        ifd.set_tag(ExifTag::XResolution(vec![rational_from(x)]));
        ifd.set_tag(ExifTag::YResolution(vec![rational_from(y)]));
        ifd.set_tag(ExifTag::ResolutionUnit(vec![unit]));
    }

    if let Some(thumb) = &rewrite.thumbnail {
        let ifd = metadata.get_ifd_mut(ExifTagGroup::GENERIC, 1);
        ifd.set_tag(ExifTag::ThumbnailOffset(vec![0], thumb.clone()));
        ifd.set_tag(ExifTag::ThumbnailLength(vec![thumb.len() as u32]));
    }

    let bytes = metadata.encode().map_err(|e| {
        DoError::new(
            ErrorCode::Internal,
            "the new EXIF block could not be encoded",
        )
        .with_detail(e.to_string())
    })?;
    Ok(bytes)
}

/// True for structural tags that `write` regenerates rather than copies.
pub fn is_rewritten(ifd: Ifd, tag: u16) -> bool {
    match ifd {
        Ifd::Primary => matches!(tag, 0x0100 | 0x0101 | 0x0112 | 0x011A | 0x011B | 0x0128),
        Ifd::Exif => matches!(tag, 0xA002 | 0xA003),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a small but real EXIF block with little_exif, for tests.
    fn sample_exif() -> Vec<u8> {
        let mut m = Metadata::new();
        m.set_tag(ExifTag::Make("DetailOriented".to_string()));
        m.set_tag(ExifTag::Model("Fixture 1".to_string()));
        m.set_tag(ExifTag::Orientation(vec![6]));
        m.set_tag(ExifTag::ImageWidth(vec![4000]));
        m.set_tag(ExifTag::ImageHeight(vec![3000]));
        m.set_tag(ExifTag::XResolution(vec![uR64 {
            nominator: 7200,
            denominator: 100,
        }]));
        m.set_tag(ExifTag::YResolution(vec![uR64 {
            nominator: 7200,
            denominator: 100,
        }]));
        m.set_tag(ExifTag::ResolutionUnit(vec![2]));
        m.set_tag(ExifTag::Artist("A Photographer".to_string()));
        m.set_tag(ExifTag::Copyright("(c) 2026 A Photographer".to_string()));
        m.set_tag(ExifTag::Software("DetailOriented Pro".to_string()));
        m.set_tag(ExifTag::ExposureTime(vec![uR64 {
            nominator: 1,
            denominator: 250,
        }]));
        m.set_tag(ExifTag::FNumber(vec![uR64 {
            nominator: 56,
            denominator: 10,
        }]));
        m.set_tag(ExifTag::ISO(vec![400]));
        m.set_tag(ExifTag::DateTimeOriginal("2026:01:02 03:04:05".to_string()));
        m.set_tag(ExifTag::ModifyDate("2026:01:02 03:04:05".to_string()));
        m.set_tag(ExifTag::ExifImageWidth(vec![4000]));
        m.set_tag(ExifTag::ExifImageHeight(vec![3000]));
        m.set_tag(ExifTag::SerialNumber("BODY-12345".to_string()));
        m.set_tag(ExifTag::LensSerialNumber("LENS-67890".to_string()));
        m.set_tag(ExifTag::OwnerName("The Owner".to_string()));
        m.set_tag(ExifTag::ImageUniqueID("UID-0001".to_string()));
        m.set_tag(ExifTag::LensModel("50mm f/1.8".to_string()));
        m.set_tag(ExifTag::MakerNote(vec![1, 2, 3, 4, 5, 6, 7, 8]));
        m.set_tag(ExifTag::GPSLatitudeRef("N".to_string()));
        m.set_tag(ExifTag::GPSLatitude(vec![
            uR64 {
                nominator: 51,
                denominator: 1,
            },
            uR64 {
                nominator: 30,
                denominator: 1,
            },
            uR64 {
                nominator: 0,
                denominator: 1,
            },
        ]));
        m.set_tag(ExifTag::GPSLongitudeRef("W".to_string()));
        m.set_tag(ExifTag::GPSLongitude(vec![
            uR64 {
                nominator: 0,
                denominator: 1,
            },
            uR64 {
                nominator: 7,
                denominator: 1,
            },
            uR64 {
                nominator: 0,
                denominator: 1,
            },
        ]));
        m.encode().expect("encode fixture")
    }

    #[test]
    fn parses_every_field_with_its_ifd_and_class() {
        let blob = sample_exif();
        let table = parse(&blob).expect("parse");
        assert!(table.warnings.is_empty(), "{:?}", table.warnings);
        assert_eq!(table.orientation(), Some(6));

        let make = table.field(Ifd::Primary, 0x010F).expect("Make");
        assert_eq!(make.name, "Make");
        assert_eq!(make.value, ExifValue::Ascii("DetailOriented".to_string()));
        assert_eq!(
            make.class,
            TagClass::Group(do_types::metadata::MetadataGroup::CameraMakeModel)
        );

        let serial = table.field(Ifd::Exif, 0xA431).expect("BodySerialNumber");
        assert_eq!(
            serial.class,
            TagClass::Group(do_types::metadata::MetadataGroup::SerialsAndIds)
        );

        let lat = table.field(Ifd::Gps, 0x0002).expect("GPSLatitude");
        assert_eq!(
            lat.class,
            TagClass::Group(do_types::metadata::MetadataGroup::Gps)
        );
        assert_eq!(
            lat.value,
            ExifValue::Rational(vec![(51, 1), (30, 1), (0, 1)])
        );

        let maker = table.field(Ifd::Exif, 0x927C).expect("MakerNote");
        assert_eq!(
            maker.class,
            TagClass::Group(do_types::metadata::MetadataGroup::MakerNote)
        );
        assert_eq!(
            maker.value,
            ExifValue::Undefined(vec![1, 2, 3, 4, 5, 6, 7, 8])
        );

        assert_eq!(
            table.field(Ifd::Primary, 0x0112).map(|f| f.class),
            Some(TagClass::Structural)
        );
    }

    #[test]
    fn strip_prefix_handles_both_shapes() {
        let mut with = EXIF_PREFIX.to_vec();
        with.extend_from_slice(b"II*\0\x08\0\0\0");
        assert_eq!(strip_prefix(&with), b"II*\0\x08\0\0\0");
        assert_eq!(strip_prefix(b"II*\0\x08\0\0\0"), b"II*\0\x08\0\0\0");
        assert_eq!(strip_prefix(b""), b"");
    }

    #[test]
    fn write_keeps_only_the_supplied_fields() {
        let blob = sample_exif();
        let table = parse(&blob).unwrap();
        // Keep attribution and exposure only.
        let kept: Vec<&ExifField> = table
            .fields
            .iter()
            .filter(|f| {
                matches!(
                    f.class,
                    TagClass::Group(do_types::metadata::MetadataGroup::Attribution)
                        | TagClass::Group(do_types::metadata::MetadataGroup::ExifTechnical)
                )
            })
            .collect();
        assert!(!kept.is_empty());
        let out = write(
            &kept,
            &ExifRewrite {
                width: 1000,
                height: 750,
                orientation: Some(1),
                resolution: Some((300.0, 300.0, 2)),
                thumbnail: None,
            },
        )
        .unwrap();
        let back = parse(&out).unwrap();

        // Kept.
        assert_eq!(
            back.field(Ifd::Primary, 0x013B).map(|f| f.value.clone()),
            Some(ExifValue::Ascii("A Photographer".to_string()))
        );
        assert_eq!(
            back.field(Ifd::Primary, 0x8298).map(|f| f.value.clone()),
            Some(ExifValue::Ascii("(c) 2026 A Photographer".to_string()))
        );
        assert!(back.field(Ifd::Exif, 0x829A).is_some(), "ExposureTime kept");
        assert!(back.field(Ifd::Exif, 0x8827).is_some(), "ISO kept");

        // Dropped.
        for (ifd, tag, what) in [
            (Ifd::Exif, 0xA431u16, "BodySerialNumber"),
            (Ifd::Exif, 0xA435, "LensSerialNumber"),
            (Ifd::Exif, 0xA430, "CameraOwnerName"),
            (Ifd::Exif, 0xA420, "ImageUniqueID"),
            (Ifd::Exif, 0x927C, "MakerNote"),
            (Ifd::Gps, 0x0002, "GPSLatitude"),
            (Ifd::Gps, 0x0004, "GPSLongitude"),
            (Ifd::Primary, 0x010F, "Make"),
            (Ifd::Primary, 0x0131, "Software"),
            (Ifd::Exif, 0x9003, "DateTimeOriginal"),
        ] {
            assert!(back.field(ifd, tag).is_none(), "{what} must be gone");
        }

        // Rewritten.
        assert_eq!(back.orientation(), Some(1));
        assert_eq!(
            back.field(Ifd::Primary, 0x0100).map(|f| f.value.clone()),
            Some(ExifValue::Long(vec![1000]))
        );
        assert_eq!(
            back.field(Ifd::Primary, 0x0101).map(|f| f.value.clone()),
            Some(ExifValue::Long(vec![750]))
        );
        assert_eq!(
            back.field(Ifd::Exif, 0xA002).map(|f| f.value.clone()),
            Some(ExifValue::Long(vec![1000]))
        );
        assert_eq!(
            back.field(Ifd::Exif, 0xA003).map(|f| f.value.clone()),
            Some(ExifValue::Long(vec![750]))
        );
        assert_eq!(
            back.field(Ifd::Primary, 0x011A).map(|f| f.value.clone()),
            Some(ExifValue::Rational(vec![(30000, 100)]))
        );
        assert_eq!(
            back.field(Ifd::Primary, 0x0128).map(|f| f.value.clone()),
            Some(ExifValue::Short(vec![2]))
        );
    }

    #[test]
    fn stale_structural_fields_are_never_copied_verbatim() {
        let blob = sample_exif();
        let table = parse(&blob).unwrap();
        // Keep *everything*, including the structural fields, and check they are still
        // regenerated rather than carried over.
        let kept: Vec<&ExifField> = table.fields.iter().collect();
        let out = write(
            &kept,
            &ExifRewrite {
                width: 640,
                height: 480,
                orientation: Some(1),
                resolution: None,
                thumbnail: None,
            },
        )
        .unwrap();
        let back = parse(&out).unwrap();
        assert_eq!(back.orientation(), Some(1), "orientation reset, not 6");
        assert_eq!(
            back.field(Ifd::Primary, 0x0100).map(|f| f.value.clone()),
            Some(ExifValue::Long(vec![640]))
        );
        assert!(
            back.field(Ifd::Primary, 0x011A).is_none(),
            "resolution removed when the rewrite asks for none"
        );
        // Non-structural fields survived.
        assert!(back.field(Ifd::Primary, 0x010F).is_some(), "Make survived");
        assert!(back.field(Ifd::Gps, 0x0002).is_some(), "GPS survived");
    }

    #[test]
    fn thumbnail_round_trip_is_verified_before_being_claimed() {
        let blob = sample_exif();
        let table = parse(&blob).unwrap();
        let kept: Vec<&ExifField> = table.fields.iter().collect();
        let thumb: Vec<u8> = (0..64u8).collect();
        let out = write(
            &kept,
            &ExifRewrite {
                width: 4000,
                height: 3000,
                orientation: Some(1),
                resolution: None,
                thumbnail: Some(thumb.clone()),
            },
        )
        .unwrap();
        let back = parse(&out).unwrap();
        // This asserts the behaviour the policy layer relies on: if the thumbnail cannot be
        // re-muxed, `back.thumbnail` is None and the policy layer reports it as dropped.
        // Either way the claim made to the user matches reality.
        match back.thumbnail {
            Some(got) => assert_eq!(got, thumb, "the thumbnail must survive byte for byte"),
            None => panic!(
                "little_exif did not re-encode the IFD1 thumbnail; \
                 crate::policy must report Thumbnail as dropped (see THUMBNAIL_REMUX_SUPPORTED)"
            ),
        }
    }
}
