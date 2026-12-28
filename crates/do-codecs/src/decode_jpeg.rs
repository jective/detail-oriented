//! JPEG decoding.
//!
//! Two engines cooperate, and the split is deliberate:
//!
//! * **Structure** comes from [`crate::jpeg_header`], a pure-Rust marker walker. It reads
//!   the real SOF marker, the sample precision, the per-component sampling factors (so the
//!   reported chroma subsampling is measured, never guessed), the Adobe APP14 transform,
//!   the restart interval and the APP1/APP2/APP13 metadata blocks — without touching a
//!   single entropy-coded byte. [`JpegDecoder::inspect`] therefore allocates no pixel
//!   buffer at all.
//! * **Samples** come from libvips' `jpegload` (a MozJPEG-derived libjpeg in this bundle).
//!   CMYK stays four-channel CMYK, grayscale stays one channel, and the EXIF orientation is
//!   *reported and never applied* (`autorotate=false`), because rotating pixels behind the
//!   user's back would silently change the image.
//!
//! The original file bytes ride along in [`Decoded::source_jpeg`]; that is what makes the
//! reversible JPEG XL reconstruction path and the MozJPEG lossless-transform path possible
//! without re-reading the file.

use crate::api::{check_cancel, Decoded, Decoder, FrameSelection, MetadataBlobs};
use crate::context::CodecContext;
use crate::jpeg_header::{self, AdobeTransform, JpegHeader};
use crate::{digest_hex, ffi_mozjpeg, limits, pixels, sniff, vips_util};
use do_raster::Raster;
use do_types::capability::{
    EngineInfo, EngineKind, MetadataKind, PixelModel, ResourceLimits, SamplePrecision,
};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::geometry::{Density, DensityUnit};
use do_types::inspect::{AlphaMode, FrameInfo, IccSummary, ImageInfo, MetadataBlock};
use do_vips::Arg;
use std::path::Path;

/// The JPEG decoding adapter.
///
/// `probe()` reports MozJPEG because that is the JPEG engine this installation bundles
/// (libvips' `jpegload` is linked against the same MozJPEG-derived `libjpeg-62.dll`, and
/// the in-process re-encode/transform paths use `mozjpeg-sys` directly). The samples
/// themselves are produced by libvips, which is what [`Decoded::decoded_by`] records.
#[derive(Debug, Clone)]
pub struct JpegDecoder {
    ctx: CodecContext,
}

impl JpegDecoder {
    /// Build a decoder bound to an installation.
    pub fn new(ctx: &CodecContext) -> Self {
        Self { ctx: ctx.clone() }
    }
}

/// Read a source file, refusing one larger than the decompressed-bytes limit before any
/// allocation happens.
fn read_source(path: &Path, limits: &ResourceLimits) -> DoResult<Vec<u8>> {
    let meta = std::fs::metadata(path)
        .map_err(|e| DoError::io(format!("could not read {}: {e}", path.display())))?;
    if !meta.is_file() {
        return Err(DoError::io(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    if meta.len() > limits.max_decompressed_bytes {
        return Err(DoError::new(
            ErrorCode::LimitExceeded,
            format!(
                "{} is {} bytes, above the {} byte limit",
                path.display(),
                meta.len(),
                limits.max_decompressed_bytes
            ),
        )
        .with_suggestion("Raise the decompressed-size limit in Settings › Limits"));
    }
    std::fs::read(path).map_err(|e| DoError::io(format!("could not read {}: {e}", path.display())))
}

/// Confirm the bytes really are a JPEG (the extension is never trusted).
fn require_jpeg_bytes(bytes: &[u8], path: &Path) -> DoResult<()> {
    match sniff::sniff(bytes) {
        Some(Format::Jpeg) => Ok(()),
        Some(other) => Err(DoError::new(
            ErrorCode::UnrecognizedInput,
            format!(
                "{} is named like a JPEG but its content is {}",
                path.display(),
                other.display_name()
            ),
        )
        .with_suggestion("Open it with the decoder for its real format")),
        None => Err(DoError::new(
            ErrorCode::UnrecognizedInput,
            format!("{} is not a recognised image format", path.display()),
        )),
    }
}

/// Pixel model implied by the frame header.
///
/// Three components are YCbCr unless the Adobe APP14 marker says transform 0 or the
/// component IDs spell `R`, `G`, `B` (the JFIF-less RGB convention). Four components are
/// CMYK, whether stored directly or as YCCK — the ink model is the same; only the coding
/// transform differs, and that is recorded in the variant string.
fn pixel_model_of(h: &JpegHeader) -> DoResult<PixelModel> {
    Ok(match h.components.len() {
        1 => PixelModel::Gray,
        3 => {
            let ids: Vec<u8> = h.components.iter().map(|c| c.id).collect();
            match h.adobe_transform {
                Some(AdobeTransform::None) => PixelModel::Rgb,
                Some(_) => PixelModel::Ycbcr,
                None => {
                    if ids == [b'R', b'G', b'B'] {
                        PixelModel::Rgb
                    } else {
                        PixelModel::Ycbcr
                    }
                }
            }
        }
        4 => PixelModel::Cmyk,
        n => {
            return Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                format!("a {n}-component JPEG frame is not decodable by this build"),
            ))
        }
    })
}

/// JFIF density from the APP0 marker. Unit code 0 means "aspect ratio only", which is not
/// a physical density and is reported as such rather than invented as dpi.
fn jfif_density(h: &JpegHeader) -> Option<Density> {
    let (unit, x, y) = h.jfif_density?;
    if x == 0 || y == 0 {
        return None;
    }
    let unit = match unit {
        1 => DensityUnit::PerInch,
        2 => DensityUnit::PerCm,
        _ => DensityUnit::NoUnit,
    };
    Some(Density {
        x: x as f64,
        y: y as f64,
        unit,
    })
}

/// Four-character ICC signature at `offset`, if it is printable ASCII.
fn icc_sig(bytes: &[u8], offset: usize) -> Option<String> {
    let s = bytes.get(offset..offset + 4)?;
    if s.iter().all(|b| (0x20..0x7F).contains(b)) {
        Some(String::from_utf8_lossy(s).into_owned())
    } else {
        None
    }
}

/// Summarise an embedded ICC profile from its 128-byte header.
///
/// This adapter cannot depend on `do-color` (LittleCMS lives there), so `parseable` records
/// a **structural** check — the declared profile size matches the blob and the `acsp`
/// signature is in place — and `description`, which needs a tag-table walk and locale
/// handling, is left `None` for the colour layer to fill in. Nothing is invented.
fn summarize_icc(bytes: &[u8]) -> IccSummary {
    let declared = bytes
        .get(0..4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let structurally_valid = bytes.len() >= 132
        && icc_sig(bytes, 36).as_deref() == Some("acsp")
        && declared == Some(bytes.len());
    IccSummary {
        bytes: bytes.len() as u32,
        description: None,
        color_space: icc_sig(bytes, 16),
        class: icc_sig(bytes, 12),
        version: bytes
            .get(8..10)
            .map(|v| format!("{}.{}", v[0], (v[1] >> 4) & 0x0F)),
        parseable: structurally_valid,
        digest: digest_hex(bytes),
    }
}

/// Metadata blobs exactly as the marker walk found them (EXIF without its `Exif\0\0`
/// prefix, ICC reassembled from its APP2 chunk sequence, COM segments as native text).
fn blobs_of(h: &JpegHeader) -> MetadataBlobs {
    MetadataBlobs {
        icc: h.icc.clone(),
        exif: h.exif.clone(),
        xmp: h.xmp.clone(),
        iptc: h.iptc.clone(),
        native_text: h
            .comments
            .iter()
            .enumerate()
            .map(|(i, c)| (format!("COM{i}"), String::from_utf8_lossy(c).into_owned()))
            .collect(),
    }
}

/// Enforce the metadata limits on every block the walk found.
fn check_metadata_limits(h: &JpegHeader, limits: &ResourceLimits) -> DoResult<()> {
    for (what, block) in [
        ("the EXIF block", h.exif.as_ref()),
        ("the XMP packet", h.xmp.as_ref()),
        ("the ICC profile", h.icc.as_ref()),
        ("the IPTC block", h.iptc.as_ref()),
    ] {
        if let Some(b) = block {
            limits::check_metadata_bytes(b.len() as u64, limits, what)?;
        }
    }
    let comments: u64 = h.comments.iter().map(|c| c.len() as u64).sum();
    limits::check_metadata_bytes(comments, limits, "the COM comment segments")
}

/// Build the `ImageInfo` for already-read bytes. Limits are enforced before anything is
/// allocated on their behalf.
fn inspect_bytes(bytes: &[u8], path: &Path, limits: &ResourceLimits) -> DoResult<ImageInfo> {
    require_jpeg_bytes(bytes, path)?;
    let h = jpeg_header::parse(bytes)?;

    let model = pixel_model_of(&h)?;
    let channels = h.components.len() as u8;
    // Header dimensions decide, before any buffer exists.
    limits::check_dimensions(h.width as u64, h.height as u64, limits)?;
    limits::check_still(
        h.width as u64,
        h.height as u64,
        channels as u64,
        if h.precision > 8 { 2 } else { 1 },
        limits,
    )?;
    check_metadata_limits(&h, limits)?;

    let mut metadata = Vec::new();
    let mut push = |kind: MetadataKind, len: usize| {
        metadata.push(MetadataBlock {
            kind,
            bytes: len as u32,
            preview: Vec::new(),
        })
    };
    if let Some(v) = &h.exif {
        push(MetadataKind::Exif, v.len());
    }
    if let Some(v) = &h.xmp {
        push(MetadataKind::Xmp, v.len());
    }
    if let Some(v) = &h.iptc {
        push(MetadataKind::Iptc, v.len());
    }
    if let Some(v) = &h.icc {
        push(MetadataKind::Icc, v.len());
    }
    if !h.comments.is_empty() {
        let n: usize = h.comments.iter().map(|c| c.len()).sum();
        push(MetadataKind::NativeText, n);
    }

    let mut warnings = h.warnings.clone();
    // The `Orientation` tag lives in IFD0 of the APP1 EXIF block as a single SHORT, and it
    // is the one metadata field a decoder must understand to describe its own geometry.
    // Reporting `None` for a file that plainly carries one left the metadata inspector
    // unable to show the rotation the decode path would apply
    // (`docs/dev/handoffs.md` § "D2 → backend" 3); it is read here, and anything this
    // reader cannot parse still stays unknown rather than becoming a guess.
    let orientation = h
        .exif
        .as_deref()
        .and_then(crate::exif_orientation::orientation_from_exif);
    if h.exif.is_some() && orientation.is_none() {
        warnings.push(
            "an EXIF block is present but states no readable orientation tag; the pixels are \
             described as stored"
                .to_string(),
        );
    }
    if let Some(b) = h.reconstruction_blocker() {
        warnings.push(format!(
            "not eligible for reversible JPEG XL reconstruction: {b}"
        ));
    }

    Ok(ImageInfo {
        format: Format::Jpeg,
        variant: h.variant(),
        // The structure below is produced by this crate's own marker walker, not by an
        // external engine, and says so.
        inspected_by: EngineId::Builtin,
        width: h.width,
        height: h.height,
        orientation,
        density: jfif_density(&h),
        pixel_model: model,
        channels,
        precision: pixels::precision_for_bits(h.precision),
        alpha: AlphaMode::None,
        icc: h.icc.as_deref().map(summarize_icc),
        cicp: None,
        chroma: h.chroma(),
        progressive: h.sof.is_progressive(),
        frames: vec![FrameInfo {
            index: 0,
            width: h.width,
            height: h.height,
            x: 0,
            y: 0,
            duration_ms: None,
            disposal: None,
            blend: None,
        }],
        is_animation: false,
        loop_count: None,
        layers: None,
        hdr_signaled: false,
        file_size: bytes.len() as u64,
        file_digest: digest_hex(bytes),
        metadata,
        jxl_reconstruction_eligible: h.jxl_reconstruction_eligible(),
        warnings,
    })
}

impl Decoder for JpegDecoder {
    fn probe(&self) -> EngineInfo {
        EngineInfo {
            id: EngineId::Mozjpeg,
            name: "MozJPEG".to_string(),
            version: ffi_mozjpeg::version(),
            kind: EngineKind::InProcess,
            license: "BSD-3-Clause AND IJG".to_string(),
            available: true,
            unavailable_reason: None,
            path: None,
        }
    }

    fn inspect(&self, path: &Path, limits: &ResourceLimits) -> DoResult<ImageInfo> {
        let bytes = read_source(path, limits)?;
        inspect_bytes(&bytes, path, limits)
    }

    fn decode(
        &self,
        path: &Path,
        frame: FrameSelection,
        limits: &ResourceLimits,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Decoded> {
        check_cancel(cancel)?;
        // A JPEG file holds exactly one image; anything but that single frame is an error
        // rather than a silently truncated selection.
        frame.resolve(1).map_err(|_| {
            DoError::new(
                ErrorCode::IncompatibleParameters,
                format!("a JPEG holds one image; {frame:?} selects something else"),
            )
            .with_suggestion("Use FrameSelection::All or FrameSelection::Index(0)")
        })?;

        let bytes = read_source(path, limits)?;
        let mut info = inspect_bytes(&bytes, path, limits)?;
        let header = jpeg_header::parse(&bytes)?;
        let mut notes = Vec::new();

        if header.sof.is_arithmetic() {
            return Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                "this JPEG is arithmetic-coded; the bundled libjpeg decodes Huffman streams only",
            )
            .with_detail(header.variant())
            .with_suggestion("Re-save the file as a Huffman-coded JPEG with a tool that supports arithmetic coding"));
        }
        if header.sof.is_lossless_process() {
            return Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                "this file uses the ISO 10918-1 lossless JPEG process, which no engine in this build decodes",
            )
            .with_detail(header.variant()));
        }
        if header.precision != 8 {
            return Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                format!(
                    "{}-bit JPEG samples are not decodable: the bundled libjpeg is an 8-bit build",
                    header.precision
                ),
            )
            .with_detail(header.variant()));
        }

        check_cancel(cancel)?;
        let vips = self.ctx.vips()?;
        // libvips loaders are lazy: `jpegload` validates the header, and the entropy stream
        // is only touched when the pixels are pulled. A failure at either point means the
        // file did not decode, so both are mapped the same way — while codes that carry
        // their own meaning (a limit, a cancellation, an undecodable variant) survive.
        let decode_failed = |e: DoError| -> DoError {
            match e.code {
                ErrorCode::LimitExceeded
                | ErrorCode::Canceled
                | ErrorCode::UnsupportedVariant
                | ErrorCode::UnsupportedByEngine => e,
                _ => DoError::new(
                    ErrorCode::MalformedInput,
                    format!("{} could not be decoded as a JPEG", path.display()),
                )
                .with_detail(match e.detail {
                    Some(d) => format!("{}: {d}", e.message),
                    None => e.message,
                })
                .with_suggestion(
                    "The file is truncated or corrupt; re-save it from the original source",
                ),
            }
        };
        // `autorotate=false`: the orientation is reported, never applied.
        // `fail_on=truncated`: a truncated entropy stream would otherwise be filled with
        // invented grey blocks and returned as if it were the image.
        let img = vips
            .call(
                "jpegload",
                &[("filename", Arg::Str(path.to_string_lossy().into_owned()))],
                "autorotate=false,fail_on=truncated",
                &["out"],
            )
            .and_then(|outs| {
                outs.into_iter()
                    .next()
                    .and_then(do_vips::Out::into_image)
                    .ok_or_else(|| DoError::internal("jpegload produced no image"))
            })
            .map_err(decode_failed)?;
        check_cancel(cancel)?;

        let raster: Raster = vips_util::image_to_raster(&img, None).map_err(decode_failed)?;
        if raster.width != header.width || raster.height != header.height {
            return Err(DoError::internal(format!(
                "libvips returned {}x{} for a frame header declaring {}x{}",
                raster.width, raster.height, header.width, header.height
            )));
        }

        // Colour model bookkeeping — every conversion the loader performed is stated.
        match (info.pixel_model, raster.model) {
            (PixelModel::Cmyk, PixelModel::Cmyk) => {
                notes.push(format!(
                    "CMYK JPEG kept as {} ink channels; no conversion to RGB was performed",
                    raster.channels
                ));
                if header.adobe_inverted_cmyk() {
                    // libvips' `jpeg2vips` undoes Adobe's inversion while reading (it is the
                    // same convention `jpegsave` writes back), so the samples handed on are
                    // ink coverage, not Photoshop's inverted values. The cross-check against
                    // the CMYK TIFF fixture in this module's tests is what keeps this claim
                    // honest.
                    notes.push(
                        "the Adobe APP14 marker declares inverted CMYK/YCCK samples; the loader \
                         un-inverted them, so these values are ink coverage (0 = no ink)"
                            .to_string(),
                    );
                }
            }
            (PixelModel::Cmyk, other) => {
                return Err(DoError::internal(format!(
                    "a 4-component CMYK JPEG decoded to {other:?}"
                )));
            }
            (PixelModel::Ycbcr, PixelModel::Rgb) => {
                notes.push(
                    "YCbCr samples were converted to RGB by the decoder (the standard JPEG \
                     display path); the stored subsampling is reported separately"
                        .to_string(),
                );
            }
            (PixelModel::Gray, PixelModel::Gray) => {
                notes.push("monochrome JPEG kept as a single channel".to_string());
            }
            _ => {}
        }
        if raster.source_precision != SamplePrecision::Int8 {
            notes.push(format!(
                "libvips returned {:?} samples for an 8-bit JPEG",
                raster.source_precision
            ));
        }

        // Orientation: reported here, never applied to the pixels.
        if let Some(o) = vips_util::orientation_of(&img) {
            info.orientation = Some(o);
            if o.0 != 1 {
                notes.push(format!(
                    "EXIF orientation {} reported, not applied: the stored {}x{} pixels are \
                     returned as they are{}",
                    o.0,
                    raster.width,
                    raster.height,
                    if o.swaps_dimensions() {
                        " (honouring it would swap width and height)"
                    } else {
                        ""
                    }
                ));
            }
        }
        for w in &header.warnings {
            notes.push(format!("JPEG structure: {w}"));
        }

        let metadata = blobs_of(&header);
        Ok(Decoded {
            sequence: pixels::single(raster),
            info,
            metadata,
            decoded_by: EngineId::Libvips,
            source_jpeg: Some(bytes),
            notes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::never_cancel;
    use do_raster::Samples;
    use do_types::inspect::ChromaSubsampling;
    use std::path::PathBuf;

    /// Directory holding the generated test corpus.
    fn fixtures() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("fixtures")
            .join("generated")
    }

    fn fixture(name: &str) -> PathBuf {
        let p = fixtures().join(name);
        assert!(p.is_file(), "missing fixture {}", p.display());
        p
    }

    fn decoder() -> JpegDecoder {
        JpegDecoder::new(&CodecContext::discover().expect("DO_NATIVE_DIR must be set for tests"))
    }

    fn limits() -> ResourceLimits {
        ResourceLimits::default()
    }

    #[test]
    fn probe_reports_the_bundled_mozjpeg() {
        let e = decoder().probe();
        assert_eq!(e.id, EngineId::Mozjpeg);
        assert_eq!(e.kind, EngineKind::InProcess);
        assert_eq!(e.license, "BSD-3-Clause AND IJG");
        assert!(e.available);
        assert!(e.version.contains("libjpeg API"), "{}", e.version);
    }

    #[test]
    fn inspect_reports_the_real_variant_chroma_and_progressive_flag() {
        let d = decoder();
        let l = limits();

        let baseline = d
            .inspect(&fixture("photo_synthetic_q92_420.jpg"), &l)
            .unwrap();
        assert_eq!(baseline.format, Format::Jpeg);
        assert_eq!((baseline.width, baseline.height), (1024, 768));
        assert_eq!(baseline.chroma, Some(ChromaSubsampling::Yuv420));
        assert!(!baseline.progressive);
        assert!(
            baseline.variant.contains("baseline"),
            "{}",
            baseline.variant
        );
        assert!(baseline.variant.contains("4:2:0"), "{}", baseline.variant);
        assert_eq!(baseline.channels, 3);
        assert_eq!(baseline.pixel_model, PixelModel::Ycbcr);
        assert_eq!(baseline.precision, SamplePrecision::Int8);
        assert!(baseline.jxl_reconstruction_eligible);
        assert_eq!(
            baseline.file_size,
            std::fs::metadata(fixture("photo_synthetic_q92_420.jpg"))
                .unwrap()
                .len()
        );
        assert_eq!(baseline.file_digest.len(), 64);
        assert_eq!(baseline.frames.len(), 1);
        assert!(!baseline.is_animation);

        let prog = d
            .inspect(&fixture("photo_synthetic_q85_444_progressive.jpg"), &l)
            .unwrap();
        assert_eq!(prog.chroma, Some(ChromaSubsampling::Yuv444));
        assert!(prog.progressive);
        assert!(prog.variant.contains("progressive"), "{}", prog.variant);
        assert!(prog.jxl_reconstruction_eligible);

        let gray = d.inspect(&fixture("gray_photo_q90.jpg"), &l).unwrap();
        assert_eq!(gray.chroma, Some(ChromaSubsampling::Mono));
        assert_eq!(gray.channels, 1);
        assert_eq!(gray.pixel_model, PixelModel::Gray);

        let cmyk = d.inspect(&fixture("cmyk_photo.jpg"), &l).unwrap();
        assert_eq!(cmyk.channels, 4);
        assert_eq!(cmyk.pixel_model, PixelModel::Cmyk);
        assert!(cmyk.variant.contains("4 components"), "{}", cmyk.variant);

        let tagged = d.inspect(&fixture("srgb_tagged.jpg"), &l).unwrap();
        let icc = tagged.icc.expect("srgb_tagged.jpg carries an ICC profile");
        assert!(icc.bytes > 100);
        assert_eq!(icc.digest.len(), 64);
        assert!(icc.parseable, "the profile should be structurally complete");
        assert_eq!(icc.color_space.as_deref(), Some("RGB "));
        assert!(tagged
            .metadata
            .iter()
            .any(|m| m.kind == MetadataKind::Icc && m.bytes == icc.bytes));
    }

    /// A header-only inspection reports the orientation the file states.
    ///
    /// This used to assert the opposite — `orientation: None` plus a warning saying the tag
    /// is only read on decode — which is what the running application showed for
    /// `orient_6.jpg`: an EXIF block of 26 bytes next to "Orientation — not tagged"
    /// (`docs/dev/handoffs.md` § "D2 → backend" 3). The tag is a single IFD0 SHORT and is
    /// now read by `exif_orientation`.
    #[test]
    fn inspect_reports_the_orientation_the_exif_block_states() {
        let d = decoder();
        let l = limits();
        for n in 1..=8u8 {
            let name = format!("orient_{n}.jpg");
            let info = d.inspect(&fixture(&name), &l).unwrap();
            assert_eq!(
                info.orientation,
                Some(do_types::geometry::Orientation(n)),
                "{name}: inspect did not report the stored orientation"
            );
            // fixtures/manifest.json records the *stored* size: 160x100 for orientations
            // 1–4, 100x160 for the four that swap the axes. An inspection never applies
            // the tag, so these must stay as stored.
            let stored = if n <= 4 { (160, 100) } else { (100, 160) };
            assert_eq!((info.width, info.height), stored, "{name}");
            // The stale "read when the file is decoded" warning must be gone.
            assert!(
                !info
                    .warnings
                    .iter()
                    .any(|w| w.contains("header-only inspection")),
                "{name}: {:?}",
                info.warnings
            );
        }

        // And a JPEG whose EXIF block states nothing readable reports nothing, and says so
        // rather than reporting the identity orientation.
        let none = inspect_bytes(
            &minimal_jpeg_with_exif(b"II\x2a\0\x08\0\0\0\0\0\0\0\0\0"),
            Path::new("synthetic.jpg"),
            &l,
        )
        .expect("a JPEG with an empty IFD0 still inspects");
        assert_eq!(none.orientation, None);
        assert!(
            none.warnings
                .iter()
                .any(|w| w.contains("no readable orientation")),
            "{:?}",
            none.warnings
        );
    }

    /// A structurally valid 33×17 grayscale JPEG carrying one APP1 `Exif\0\0` segment.
    /// Enough for the marker walk `inspect_bytes` performs; it is never decoded.
    fn minimal_jpeg_with_exif(tiff: &[u8]) -> Vec<u8> {
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(tiff);
        let mut v = vec![0xFFu8, 0xD8];
        v.extend_from_slice(&[0xFF, 0xE1]);
        v.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
        v.extend_from_slice(&app1);
        // SOF0: 8-bit, 17 high, 33 wide, one component.
        let sof: Vec<u8> = vec![8, 0, 17, 0, 33, 1, 1, 0x11, 0];
        v.extend_from_slice(&[0xFF, 0xC0]);
        v.extend_from_slice(&((sof.len() + 2) as u16).to_be_bytes());
        v.extend_from_slice(&sof);
        let sos: Vec<u8> = vec![1, 1, 0x00, 0, 63, 0];
        v.extend_from_slice(&[0xFF, 0xDA]);
        v.extend_from_slice(&((sos.len() + 2) as u16).to_be_bytes());
        v.extend_from_slice(&sos);
        v.extend_from_slice(&[0x12, 0xFF, 0x00, 0x34, 0xFF, 0xD9]);
        v
    }

    #[test]
    fn decode_reports_orientation_and_does_not_apply_it() {
        let d = decoder();
        let l = limits();
        let never = never_cancel();

        for n in 1..=8u8 {
            let name = format!("orient_{n}.jpg");
            // fixtures/manifest.json records the *stored* size of each fixture: 160x100 for
            // orientations 1–4, 100x160 for the four that swap the axes. Applying the tag
            // would make every one of them 160x100 (orient_canonical.png), so returning the
            // stored size is the proof that the pixels were left alone.
            let stored = if n <= 4 { (160, 100) } else { (100, 160) };
            let out = d
                .decode(&fixture(&name), FrameSelection::All, &l, &never)
                .unwrap();
            let r = out.first().unwrap();
            assert_eq!(
                out.info.orientation,
                Some(do_types::geometry::Orientation(n)),
                "{name}"
            );
            assert_eq!((r.width, r.height), stored, "{name} was rotated");
            assert_eq!(
                (out.info.width, out.info.height),
                (r.width, r.height),
                "{name}"
            );
            if n != 1 {
                assert!(
                    out.notes.iter().any(|s| s.contains("not applied")),
                    "{name}: {:?}",
                    out.notes
                );
            }
        }
    }

    #[test]
    fn grayscale_stays_one_channel() {
        let out = decoder()
            .decode(
                &fixture("gray_photo_q90.jpg"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        let r = out.first().unwrap();
        assert_eq!(r.channels, 1);
        assert_eq!(r.model, PixelModel::Gray);
        assert_eq!(r.alpha, AlphaMode::None);
        assert_eq!(out.decoded_by, EngineId::Libvips);
        assert!(matches!(r.samples, Samples::U8(_)));
    }

    #[test]
    fn cmyk_stays_four_channel_cmyk_and_is_not_adobe_inverted() {
        let out = decoder()
            .decode(
                &fixture("cmyk_photo.jpg"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        let r = out.first().unwrap();
        assert_eq!(r.channels, 4);
        assert_eq!(r.model, PixelModel::Cmyk);
        assert_eq!(r.alpha, AlphaMode::None);
        assert!(
            out.notes.iter().any(|n| n.contains("CMYK")),
            "{:?}",
            out.notes
        );

        // Cross-check the ink polarity against the *same image* stored as an uncompressed
        // CMYK TIFF. If the Adobe inversion were mishandled the two would be near-inverses
        // of each other (mean difference around 255), not near-equal.
        let vips = CodecContext::discover().unwrap().vips().unwrap();
        let tif = vips
            .image_from_file(&fixture("cmyk_photo.tif"), "")
            .unwrap();
        let reference = vips_util::image_to_raster(&tif, None).unwrap();
        assert_eq!(reference.model, PixelModel::Cmyk);
        assert_eq!((reference.width, reference.height), (r.width, r.height));
        let n = r.samples.len().min(reference.samples.len());
        let mean = (0..n)
            .map(|i| (r.samples.get_f64(i) - reference.samples.get_f64(i)).abs())
            .sum::<f64>()
            / n as f64;
        assert!(
            mean < 20.0,
            "mean |JPEG - TIFF| ink difference is {mean}, which means the samples are inverted"
        );
    }

    #[test]
    fn decoded_output_carries_the_source_bytes_and_metadata() {
        let path = fixture("srgb_tagged.jpg");
        let out = decoder()
            .decode(&path, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        let src = out.source_jpeg.as_ref().expect("source bytes are carried");
        assert_eq!(src, &std::fs::read(&path).unwrap());
        assert!(
            out.metadata.icc.is_some(),
            "the ICC profile travels with the decode"
        );
        assert_eq!(
            out.metadata.icc.as_ref().map(|v| v.len() as u32),
            out.info.icc.as_ref().map(|s| s.bytes)
        );
        assert!(out.info.jxl_reconstruction_eligible);
    }

    #[test]
    fn multi_frame_selections_are_refused() {
        let d = decoder();
        let l = limits();
        let never = never_cancel();
        let p = fixture("photo_synthetic_q92_420.jpg");
        assert!(d.decode(&p, FrameSelection::Index(0), &l, &never).is_ok());
        for sel in [
            FrameSelection::Index(1),
            FrameSelection::Range { start: 0, end: 2 },
            FrameSelection::Range { start: 1, end: 2 },
        ] {
            let e = d.decode(&p, sel, &l, &never).unwrap_err();
            assert_eq!(e.code, ErrorCode::IncompatibleParameters, "{sel:?}");
        }
    }

    #[test]
    fn malformed_inputs_return_structured_errors_and_never_panic() {
        let d = decoder();
        let l = limits();
        let never = never_cancel();

        // Empty file: not a JPEG at all.
        let e = d.inspect(&fixture("malformed_empty.jpg"), &l).unwrap_err();
        assert_eq!(e.code, ErrorCode::UnrecognizedInput);

        // PNG wearing a .jpg extension: content decides.
        let e = d
            .inspect(&fixture("mislabeled_png_as_jpg.jpg"), &l)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::UnrecognizedInput);
        assert!(e.message.contains("PNG"), "{}", e.message);
        let e = d
            .decode(
                &fixture("mislabeled_png_as_jpg.jpg"),
                FrameSelection::All,
                &l,
                &never,
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::UnrecognizedInput);

        // Truncated JPEG: the header still parses (with a warning), but decoding it would
        // invent the missing blocks, so the decode fails loudly.
        let info = d.inspect(&fixture("malformed_truncated.jpg"), &l).unwrap();
        assert!(
            info.warnings.iter().any(|w| w.contains("truncated")),
            "{:?}",
            info.warnings
        );
        let e = d
            .decode(
                &fixture("malformed_truncated.jpg"),
                FrameSelection::All,
                &l,
                &never,
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::MalformedInput);
        assert!(e.detail.is_some());

        // A missing file is an I/O error, not a panic.
        let e = d
            .inspect(&fixtures().join("definitely-absent.jpg"), &l)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Io);
    }

    #[test]
    fn limits_are_enforced_before_any_pixel_buffer_exists() {
        let d = decoder();
        let p = fixture("photo_synthetic_q92_420.jpg");
        let never = never_cancel();

        let tight_dim = ResourceLimits {
            max_dimension: 512,
            ..Default::default()
        };
        assert_eq!(
            d.inspect(&p, &tight_dim).unwrap_err().code,
            ErrorCode::LimitExceeded
        );
        assert_eq!(
            d.decode(&p, FrameSelection::All, &tight_dim, &never)
                .unwrap_err()
                .code,
            ErrorCode::LimitExceeded
        );

        let tight_samples = ResourceLimits {
            max_samples: 1000,
            ..Default::default()
        };
        assert_eq!(
            d.inspect(&p, &tight_samples).unwrap_err().code,
            ErrorCode::LimitExceeded
        );

        let tight_bytes = ResourceLimits {
            max_decompressed_bytes: 4096,
            ..Default::default()
        };
        assert_eq!(
            d.inspect(&p, &tight_bytes).unwrap_err().code,
            ErrorCode::LimitExceeded
        );

        let tight_meta = ResourceLimits {
            max_metadata_bytes: 8,
            ..Default::default()
        };
        assert_eq!(
            d.inspect(&fixture("srgb_tagged.jpg"), &tight_meta)
                .unwrap_err()
                .code,
            ErrorCode::LimitExceeded
        );
    }

    #[test]
    fn cancellation_is_honoured() {
        let always = || true;
        let e = decoder()
            .decode(
                &fixture("photo_synthetic_q92_420.jpg"),
                FrameSelection::All,
                &limits(),
                &always,
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }

    #[test]
    fn density_and_icc_summaries_are_read_not_invented() {
        // JFIF unit 0 means "aspect ratio", which is not a physical density.
        let h = jpeg_header::parse(&std::fs::read(fixture("photo_synthetic_q92_420.jpg")).unwrap())
            .unwrap();
        match h.jfif_density {
            Some((1, x, y)) => {
                let d = jfif_density(&h).unwrap();
                assert_eq!(d.unit, DensityUnit::PerInch);
                assert_eq!((d.x, d.y), (x as f64, y as f64));
            }
            Some((0, _, _)) => assert_eq!(jfif_density(&h).unwrap().unit, DensityUnit::NoUnit),
            _ => {}
        }
        // A profile that is not an ICC profile at all is reported unparseable, not guessed.
        let junk = summarize_icc(b"not a profile");
        assert!(!junk.parseable);
        assert_eq!(junk.bytes, 13);
        assert_eq!(junk.description, None);
    }
}
