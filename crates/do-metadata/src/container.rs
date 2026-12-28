//! Reading metadata blocks out of file containers, and the per-destination capability table.
//!
//! Two sources of blocks exist:
//!
//! * **`img-parts`** for JPEG, PNG and WebP, where this crate walks the container itself
//!   (segments / chunks) and can therefore see XMP, IPTC and native text, not just EXIF.
//! * **libvips metadata fields** for TIFF, GIF, JXL, AVIF and HEIF. `do-pipeline` reads
//!   `exif-data`, `xmp-data`, `iptc-data`, `icc-profile-data` and `orientation` off the
//!   loaded image and hands them here through [`MetadataBundle::from_fields`]; this crate
//!   does not link libvips.

use crate::base64;
use do_types::capability::MetadataKind;
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::Format;
use img_parts::jpeg::{markers, Jpeg};
use img_parts::png::Png;
use img_parts::webp::WebP;
use img_parts::{Bytes, ImageEXIF, ImageICC};

/// XMP identifier in a JPEG APP1 segment.
pub const JPEG_XMP_ID: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
/// PNG iTXt keyword that carries XMP.
pub const PNG_XMP_KEYWORD: &[u8] = b"XML:com.adobe.xmp";

/// One piece of format-native text (PNG tEXt/iTXt/zTXt, and equivalents).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeText {
    /// Chunk kind as written ("tEXt", "iTXt", "zTXt").
    pub kind: String,
    /// Keyword.
    pub keyword: String,
    /// Decoded text, when this build can decode it.
    pub text: Option<String>,
    /// Raw chunk contents, always kept so nothing is lost in the sidecar.
    pub raw: Vec<u8>,
}

/// Every metadata block found in a source.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MetadataBundle {
    /// EXIF, TIFF-structured, without the `Exif\0\0` identifier.
    pub exif: Option<Vec<u8>>,
    /// XMP packet (XML text as stored).
    pub xmp: Option<Vec<u8>>,
    /// IPTC-IIM datasets (unwrapped from any Photoshop APP13 container).
    pub iptc: Option<Vec<u8>>,
    /// Embedded ICC profile.
    pub icc: Option<Vec<u8>>,
    /// Format-native text.
    pub native_text: Vec<NativeText>,
    /// Warnings raised while reading.
    pub warnings: Vec<String>,
}

impl MetadataBundle {
    /// Build from libvips metadata fields (or decoder-provided blobs).
    pub fn from_fields(
        exif: Option<Vec<u8>>,
        xmp: Option<Vec<u8>>,
        iptc: Option<Vec<u8>>,
        icc: Option<Vec<u8>>,
    ) -> Self {
        let mut warnings = Vec::new();
        let exif = exif.map(|b| crate::exif::strip_prefix(&b).to_vec());
        let iptc = iptc.and_then(|b| {
            let r = crate::iptc::extract(&b);
            if r.is_none() {
                warnings.push(
                    "an IPTC block was present but no IIM dataset stream could be located in it"
                        .to_string(),
                );
            }
            r
        });
        Self {
            exif,
            xmp,
            iptc,
            icc,
            native_text: Vec::new(),
            warnings,
        }
    }

    /// Which kinds are actually present.
    pub fn kinds(&self) -> Vec<MetadataKind> {
        let mut v = Vec::new();
        if self.exif.is_some() {
            v.push(MetadataKind::Exif);
        }
        if self.xmp.is_some() {
            v.push(MetadataKind::Xmp);
        }
        if self.iptc.is_some() {
            v.push(MetadataKind::Iptc);
        }
        if self.icc.is_some() {
            v.push(MetadataKind::Icc);
        }
        if !self.native_text.is_empty() {
            v.push(MetadataKind::NativeText);
        }
        v
    }

    /// True if nothing at all was found.
    pub fn is_empty(&self) -> bool {
        self.exif.is_none()
            && self.xmp.is_none()
            && self.iptc.is_none()
            && self.icc.is_none()
            && self.native_text.is_empty()
    }
}

/// Read every block this crate can see from a JPEG / PNG / WebP byte stream.
pub fn read_container(format: Format, bytes: &[u8]) -> DoResult<MetadataBundle> {
    match format {
        Format::Jpeg => read_jpeg(bytes),
        Format::Png | Format::Apng => read_png(bytes),
        Format::Webp => read_webp(bytes),
        other => Err(DoError::new(
            ErrorCode::UnsupportedByEngine,
            format!(
                "{} containers are read through libvips metadata fields, not img-parts",
                other.display_name()
            ),
        )),
    }
}

fn map_err(what: &str, e: img_parts::Error) -> DoError {
    DoError::new(
        ErrorCode::MalformedInput,
        format!("the {what} container could not be parsed for metadata"),
    )
    .with_detail(e.to_string())
}

fn read_jpeg(bytes: &[u8]) -> DoResult<MetadataBundle> {
    let jpeg = Jpeg::from_bytes(Bytes::copy_from_slice(bytes)).map_err(|e| map_err("JPEG", e))?;
    let mut bundle = MetadataBundle {
        exif: jpeg.exif().map(|b| crate::exif::strip_prefix(&b).to_vec()),
        icc: jpeg.icc_profile().map(|b| b.to_vec()),
        ..Default::default()
    };
    // XMP lives in an APP1 whose contents start with the XMP identifier.
    for segment in jpeg.segments_by_marker(markers::APP1) {
        let contents = segment.contents();
        if contents.starts_with(JPEG_XMP_ID) {
            bundle.xmp = Some(contents[JPEG_XMP_ID.len()..].to_vec());
            break;
        }
    }
    // IPTC lives in an APP13 Photoshop resource block.
    for segment in jpeg.segments_by_marker(markers::APP13) {
        if let Some(iim) = crate::iptc::extract(segment.contents()) {
            bundle.iptc = Some(iim);
            break;
        }
    }
    // COM segments are the only native text a JPEG carries.
    for segment in jpeg.segments_by_marker(markers::COM) {
        let raw = segment.contents().to_vec();
        bundle.native_text.push(NativeText {
            kind: "COM".to_string(),
            keyword: "Comment".to_string(),
            text: Some(String::from_utf8_lossy(&raw).into_owned()),
            raw,
        });
    }
    Ok(bundle)
}

fn split_keyword(contents: &[u8]) -> (String, usize) {
    match contents.iter().position(|&b| b == 0) {
        Some(p) => (String::from_utf8_lossy(&contents[..p]).into_owned(), p + 1),
        None => (String::new(), 0),
    }
}

fn read_png(bytes: &[u8]) -> DoResult<MetadataBundle> {
    let png = Png::from_bytes(Bytes::copy_from_slice(bytes)).map_err(|e| map_err("PNG", e))?;
    let mut bundle = MetadataBundle {
        exif: png.exif().map(|b| crate::exif::strip_prefix(&b).to_vec()),
        icc: png.icc_profile().map(|b| b.to_vec()),
        ..Default::default()
    };
    for chunk in png.chunks() {
        let kind = chunk.kind();
        let contents = chunk.contents();
        match &kind {
            b"tEXt" => {
                let (keyword, at) = split_keyword(contents);
                bundle.native_text.push(NativeText {
                    kind: "tEXt".to_string(),
                    keyword,
                    text: Some(String::from_utf8_lossy(&contents[at..]).into_owned()),
                    raw: contents.to_vec(),
                });
            }
            b"iTXt" => {
                let (keyword, at) = split_keyword(contents);
                // iTXt: keyword \0 compression_flag compression_method language \0 translated \0 text
                let mut text = None;
                if contents.len() > at + 2 {
                    let compressed = contents[at] != 0;
                    let rest = &contents[at + 2..];
                    let mut parts = rest.splitn(3, |&b| b == 0);
                    let _lang = parts.next();
                    let _translated = parts.next();
                    if let Some(payload) = parts.next() {
                        if compressed {
                            bundle.warnings.push(format!(
                                "the PNG iTXt chunk \"{keyword}\" is deflate-compressed; this build keeps it verbatim but cannot show its text"
                            ));
                        } else {
                            text = Some(String::from_utf8_lossy(payload).into_owned());
                            if keyword.as_bytes() == PNG_XMP_KEYWORD {
                                bundle.xmp = Some(payload.to_vec());
                            }
                        }
                    }
                }
                bundle.native_text.push(NativeText {
                    kind: "iTXt".to_string(),
                    keyword,
                    text,
                    raw: contents.to_vec(),
                });
            }
            b"zTXt" => {
                let (keyword, _) = split_keyword(contents);
                bundle.warnings.push(format!(
                    "the PNG zTXt chunk \"{keyword}\" is deflate-compressed; this build keeps it verbatim but cannot show its text"
                ));
                bundle.native_text.push(NativeText {
                    kind: "zTXt".to_string(),
                    keyword,
                    text: None,
                    raw: contents.to_vec(),
                });
            }
            b"iCCP" => { /* handled by ImageICC */ }
            _ => {}
        }
    }
    Ok(bundle)
}

fn read_webp(bytes: &[u8]) -> DoResult<MetadataBundle> {
    let webp = WebP::from_bytes(Bytes::copy_from_slice(bytes)).map_err(|e| map_err("WebP", e))?;
    let mut bundle = MetadataBundle {
        exif: webp.exif().map(|b| crate::exif::strip_prefix(&b).to_vec()),
        icc: webp.icc_profile().map(|b| b.to_vec()),
        ..Default::default()
    };
    if let Some(chunk) = webp.chunk_by_id(*b"XMP ") {
        if let Some(contents) = chunk.content().data() {
            bundle.xmp = Some(contents.to_vec());
        }
    }
    Ok(bundle)
}

/// Which metadata kinds a destination format can carry in **this** build.
///
/// Sources, so the table can be audited:
///
/// * JPEG — EXIF (APP1), XMP (APP1), IPTC (APP13/8BIM), ICC (APP2 multi-segment),
///   native text (COM). No CICP, no gain map in this build.
/// * PNG / APNG — EXIF (`eXIf`), XMP (`iTXt` `XML:com.adobe.xmp`), ICC (`iCCP`),
///   native text (`tEXt`/`iTXt`/`zTXt`), CICP (`cICP`, PNG third edition). No IPTC:
///   PNG has no standard IIM chunk.
/// * WebP — EXIF, XMP, ICC chunks. No IPTC chunk exists.
/// * AVIF / HEIF — EXIF and XMP items, ICC (`colr`), CICP (`colr` nclx). No IPTC.
/// * JXL — EXIF, XMP, ICC boxes; CICP-equivalent signalling in the codestream.
/// * TIFF — EXIF (it *is* TIFF), XMP (tag 700), IPTC (tag 33723), ICC (tag 34675),
///   native text (ImageDescription).
/// * GIF — comment extension only.
/// * BMP / ICO / QOI / PNM — no metadata containers this build writes.
pub fn destination_supports(format: Format) -> &'static [MetadataKind] {
    use MetadataKind::*;
    match format {
        Format::Jpeg => &[Exif, Xmp, Iptc, Icc, NativeText, Thumbnail],
        Format::Png | Format::Apng => &[Exif, Xmp, Icc, NativeText, Cicp],
        Format::Webp => &[Exif, Xmp, Icc],
        Format::Avif | Format::Heif => &[Exif, Xmp, Icc, Cicp],
        Format::Jxl => &[Exif, Xmp, Icc, Cicp],
        Format::Tiff => &[Exif, Xmp, Iptc, Icc, NativeText],
        Format::Gif => &[NativeText],
        _ => &[],
    }
}

/// Human-readable name for a metadata kind, used in change reports.
pub fn kind_name(kind: MetadataKind) -> &'static str {
    match kind {
        MetadataKind::Exif => "EXIF",
        MetadataKind::Xmp => "XMP",
        MetadataKind::Iptc => "IPTC",
        MetadataKind::Icc => "ICC profile",
        MetadataKind::Cicp => "colour signalling (CICP)",
        MetadataKind::NativeText => "native text",
        MetadataKind::Thumbnail => "embedded thumbnail",
        MetadataKind::GainMap => "gain map",
    }
}

/// Encode a binary block for the sidecar.
pub fn to_base64(data: &[u8]) -> String {
    base64::encode(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destination_capability_is_explicit_per_format() {
        assert!(destination_supports(Format::Jpeg).contains(&MetadataKind::Iptc));
        assert!(!destination_supports(Format::Png).contains(&MetadataKind::Iptc));
        assert!(!destination_supports(Format::Webp).contains(&MetadataKind::Iptc));
        assert!(destination_supports(Format::Png).contains(&MetadataKind::Exif));
        assert!(destination_supports(Format::Tiff).contains(&MetadataKind::Iptc));
        assert!(destination_supports(Format::Bmp).is_empty());
        assert!(destination_supports(Format::Qoi).is_empty());
        assert_eq!(
            destination_supports(Format::Gif),
            &[MetadataKind::NativeText]
        );
    }

    #[test]
    fn from_fields_strips_the_exif_identifier_and_unwraps_iptc() {
        let mut exif = crate::exif::EXIF_PREFIX.to_vec();
        exif.extend_from_slice(b"II*\0\x08\0\0\0");
        let iim = {
            let mut v = vec![0x1C, 2, 80];
            v.extend_from_slice(&2u16.to_be_bytes());
            v.extend_from_slice(b"me");
            v
        };
        let wrapped = crate::iptc::wrap_photoshop(&iim);
        let bundle = MetadataBundle::from_fields(Some(exif), None, Some(wrapped), None);
        assert_eq!(bundle.exif.as_deref(), Some(b"II*\0\x08\0\0\0".as_slice()));
        assert_eq!(bundle.iptc.as_deref(), Some(iim.as_slice()));
        assert!(bundle.warnings.is_empty());
        assert_eq!(bundle.kinds(), vec![MetadataKind::Exif, MetadataKind::Iptc]);
    }

    #[test]
    fn unrecognised_iptc_container_is_warned_about_not_guessed() {
        let bundle =
            MetadataBundle::from_fields(None, None, Some(b"not iptc at all".to_vec()), None);
        assert!(bundle.iptc.is_none());
        assert_eq!(bundle.warnings.len(), 1);
    }

    #[test]
    fn empty_bundle_reports_empty() {
        assert!(MetadataBundle::default().is_empty());
        assert!(MetadataBundle::default().kinds().is_empty());
    }

    #[test]
    fn unsupported_container_is_an_error_not_a_silent_empty() {
        let e = read_container(Format::Tiff, b"II*\0").unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedByEngine);
    }
}
