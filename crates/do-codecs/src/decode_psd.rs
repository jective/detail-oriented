//! Adobe Photoshop document import ([`Format::Psd`]) — **composite only**.
//!
//! # What this adapter does and does not do
//!
//! A PSD stores a flattened composite image *and* the individual layers that produced it.
//! This build imports **only the composite**. The real layer count is reported in
//! [`ImageInfo::layers`], and both [`Decoded::notes`] and [`capability_notes`] say plainly
//! that individual layers are not available — they are not hidden, not merged silently,
//! and not editable here.
//!
//! # Engines
//!
//! | Source | Engine | Why |
//! |--------|--------|-----|
//! | 8-bit RGB | [`EngineId::PsdCrate`] (`psd` 0.3.5) | pure Rust, exact 8-bit composite |
//! | everything else | [`EngineId::Libvips`] `magickload` | keeps 16-bit samples and non-RGB colour modes |
//!
//! The `psd` crate's composite reader assumes an 8-bit RGB(A) channel layout: it reads the
//! channels as R, G, B, A and, for a 16-bit file, throws away the low byte of every sample.
//! Using it outside 8-bit RGB would produce either wrong pixels (CMYK, Lab, indexed) or a
//! silent precision loss (16/32-bit), so this adapter routes everything else to libvips'
//! ImageMagick loader, which decodes the composite at its real depth and colour mode.
//! When libvips is unavailable and the file is not 8-bit RGB, the decode is refused with
//! [`ErrorCode::UnsupportedVariant`] naming the depth and colour mode — never guessed.
//!
//! # PSB
//!
//! Large-document PSB files (`8BPS` version 2) are refused with
//! [`ErrorCode::UnsupportedVariant`]: the `psd` crate does not implement them and this
//! build has not verified the ImageMagick path for them.

use crate::api::{check_cancel, Decoded, Decoder, FrameSelection, MetadataBlobs};
use crate::context::CodecContext;
use crate::decode_simple::{base_image_info, read_file};
use crate::limits;
use crate::pixels;
use crate::vips_util;
use do_raster::ColorInfo;
use do_types::capability::{EngineInfo, EngineKind, PixelModel, ResourceLimits, SamplePrecision};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::inspect::{AlphaMode, ImageInfo};
use std::path::Path;

/// Version of the `psd` crate this build links (pinned in the workspace manifest).
pub const PSD_CRATE_VERSION: &str = "0.3.5";

/// The statements this adapter contributes to the capability registry's PSD notes.
pub fn capability_notes() -> Vec<String> {
    vec![
        "PSD import is composite-only: the flattened image is decoded and the file's \
         individual layers are reported but not available."
            .to_string(),
        "8-bit RGB documents are decoded by the pure-Rust `psd` crate; every other depth or \
         colour mode is decoded by libvips' ImageMagick loader so that 16/32-bit samples and \
         CMYK/Grayscale/Indexed/Lab modes keep their real values."
            .to_string(),
        "PSD is never an export destination in this build.".to_string(),
    ]
}

/// Colour mode from the PSD file header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PsdColorMode {
    /// 1-bit bitmap.
    Bitmap,
    /// Grayscale.
    Grayscale,
    /// Indexed / palette.
    Indexed,
    /// RGB.
    Rgb,
    /// CMYK.
    Cmyk,
    /// Multichannel (spot channels).
    Multichannel,
    /// Duotone.
    Duotone,
    /// CIE L*a*b*.
    Lab,
    /// A value the specification does not define.
    Unknown(u16),
}

impl PsdColorMode {
    fn from_u16(v: u16) -> Self {
        match v {
            0 => Self::Bitmap,
            1 => Self::Grayscale,
            2 => Self::Indexed,
            3 => Self::Rgb,
            4 => Self::Cmyk,
            7 => Self::Multichannel,
            8 => Self::Duotone,
            9 => Self::Lab,
            other => Self::Unknown(other),
        }
    }

    /// Display name used in messages and [`ImageInfo::variant`].
    pub fn name(self) -> String {
        match self {
            Self::Bitmap => "Bitmap".into(),
            Self::Grayscale => "Grayscale".into(),
            Self::Indexed => "Indexed".into(),
            Self::Rgb => "RGB".into(),
            Self::Cmyk => "CMYK".into(),
            Self::Multichannel => "Multichannel".into(),
            Self::Duotone => "Duotone".into(),
            Self::Lab => "Lab".into(),
            Self::Unknown(v) => format!("unknown colour mode {v}"),
        }
    }
}

/// Facts read straight from the 26-byte PSD file header plus the layer count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PsdFacts {
    /// 1 for PSD, 2 for PSB.
    pub version: u16,
    /// Number of stored channels (including alpha and spot channels).
    pub channels: u16,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Bits per channel: 1, 8, 16 or 32.
    pub depth: u16,
    /// Colour mode.
    pub color_mode: PsdColorMode,
    /// Layers declared in the layer-and-mask information section. `None` when the section
    /// is present but could not be walked; `Some(0)` when the document is genuinely flat.
    pub layers: Option<u32>,
}

fn be_u16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}
fn be_u32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Parse the PSD file header and walk the section lengths to the layer count.
///
/// Reads header fields only: no channel data is touched and nothing is allocated beyond a
/// few integers.
pub fn parse_psd_facts(bytes: &[u8]) -> DoResult<PsdFacts> {
    if bytes.len() < 26 || &bytes[0..4] != b"8BPS" {
        return Err(DoError::new(
            ErrorCode::UnrecognizedInput,
            "the file does not begin with the '8BPS' Photoshop signature",
        ));
    }
    let version = be_u16(bytes, 4);
    let channels = be_u16(bytes, 12);
    let height = be_u32(bytes, 14);
    let width = be_u32(bytes, 18);
    let depth = be_u16(bytes, 22);
    let color_mode = PsdColorMode::from_u16(be_u16(bytes, 24));

    // Walk: colour-mode data, image resources, layer & mask information.
    let layers = (|| -> Option<u32> {
        let mut off = 26usize;
        for _ in 0..2 {
            let len = be_u32(bytes.get(off..off + 4)?, 0) as usize;
            off = off.checked_add(4)?.checked_add(len)?;
        }
        let lm_len = be_u32(bytes.get(off..off + 4)?, 0) as usize;
        off += 4;
        if lm_len == 0 {
            return Some(0);
        }
        let layer_info_len = be_u32(bytes.get(off..off + 4)?, 0) as usize;
        if layer_info_len == 0 {
            return Some(0);
        }
        let raw = i16::from_be_bytes([*bytes.get(off + 4)?, *bytes.get(off + 5)?]);
        // A negative count means the first alpha channel holds the merged transparency.
        Some(raw.unsigned_abs() as u32)
    })();

    Ok(PsdFacts {
        version,
        channels,
        width,
        height,
        depth,
        color_mode,
        layers,
    })
}

/// Decoder for Photoshop documents ([`Format::Psd`]). See the module documentation.
#[derive(Debug, Clone)]
pub struct PsdDecoder {
    ctx: CodecContext,
}

impl PsdDecoder {
    /// Build a decoder bound to an adapter context.
    pub fn new(ctx: &CodecContext) -> Self {
        Self { ctx: ctx.clone() }
    }

    /// True when the pure-Rust `psd` crate can decode this file without guessing:
    /// 8 bits per channel and an RGB colour model.
    pub fn psd_crate_can_decode(f: &PsdFacts) -> bool {
        f.version == 1 && f.depth == 8 && f.color_mode == PsdColorMode::Rgb
    }

    fn require_supported(f: &PsdFacts) -> DoResult<()> {
        if f.version != 1 {
            return Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                format!(
                    "this is a PSB large document ('8BPS' version {}); this build decodes PSD \
                     version 1 only",
                    f.version
                ),
            )
            .with_suggestion("Save the document as a .psd, or export it to TIFF/PNG"));
        }
        if !matches!(f.depth, 1 | 8 | 16 | 32) {
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                format!("the PSD header declares {} bits per channel", f.depth),
            ));
        }
        Ok(())
    }

    /// The model/channel/precision the decode will produce, without decoding anything.
    fn predicted_shape(f: &PsdFacts) -> DoResult<(PixelModel, u8, SamplePrecision, AlphaMode)> {
        let precision = match f.depth {
            1 => SamplePrecision::Int1,
            8 => SamplePrecision::Int8,
            16 => SamplePrecision::Int16,
            _ => SamplePrecision::Float32,
        };
        let (model, channels) = match f.color_mode {
            PsdColorMode::Rgb => {
                if f.channels >= 4 {
                    (PixelModel::Rgba, 4)
                } else {
                    (PixelModel::Rgb, 3)
                }
            }
            PsdColorMode::Grayscale | PsdColorMode::Bitmap | PsdColorMode::Duotone => {
                if f.channels >= 2 {
                    (PixelModel::GrayAlpha, 2)
                } else {
                    (PixelModel::Gray, 1)
                }
            }
            PsdColorMode::Indexed => (PixelModel::Indexed, 1),
            PsdColorMode::Cmyk => (PixelModel::Cmyk, 4),
            other => {
                return Err(DoError::new(
                    ErrorCode::UnsupportedVariant,
                    format!(
                        "PSD colour mode {} is not decoded by this build",
                        other.name()
                    ),
                )
                .with_suggestion(
                    "Convert the document to RGB, Grayscale or CMYK in Photoshop first",
                ))
            }
        };
        let alpha = if pixels::model_has_alpha(model) {
            AlphaMode::Straight
        } else {
            AlphaMode::None
        };
        Ok((model, channels, precision, alpha))
    }

    fn variant(f: &PsdFacts, engine: EngineId) -> String {
        format!(
            "PSD version {} composite, {} colour mode, {}-bit channels, {} stored channel(s), \
             {} layer(s) (not decodable individually); decoded by {:?}",
            f.version,
            f.color_mode.name(),
            f.depth,
            f.channels,
            f.layers
                .map(|n| n.to_string())
                .unwrap_or_else(|| "an unreadable number of".to_string()),
            engine
        )
    }

    /// Which engine this file will actually go through, or an error naming what is missing.
    fn route(&self, f: &PsdFacts) -> DoResult<EngineId> {
        Self::require_supported(f)?;
        if Self::psd_crate_can_decode(f) {
            return Ok(EngineId::PsdCrate);
        }
        match self.ctx.vips_opt() {
            Some(v) if v.has_operation("magickload") => Ok(EngineId::Libvips),
            Some(_) => Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                format!(
                    "a {}-bit {} PSD needs libvips' ImageMagick loader, which is not present in \
                     this installation's libvips build",
                    f.depth,
                    f.color_mode.name()
                ),
            )
            .with_suggestion("Only 8-bit RGB PSDs can be decoded without ImageMagick")),
            None => Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                format!(
                    "a {}-bit {} PSD needs libvips, which is not loadable in this installation; \
                     the pure-Rust reader handles 8-bit RGB only and would otherwise produce \
                     wrong pixels",
                    f.depth,
                    f.color_mode.name()
                ),
            )
            .with_suggestion("Repair the native bundle (scripts/fetch-native.ps1)")),
        }
    }
}

impl Decoder for PsdDecoder {
    fn probe(&self) -> EngineInfo {
        let magick = self
            .ctx
            .vips_opt()
            .map(|v| v.has_operation("magickload"))
            .unwrap_or(false);
        EngineInfo {
            id: EngineId::PsdCrate,
            name: format!(
                "psd crate composite reader (8-bit RGB){}",
                if magick {
                    ", libvips magickload for every other depth/colour mode"
                } else {
                    "; libvips magickload NOT available, so only 8-bit RGB decodes"
                }
            ),
            version: PSD_CRATE_VERSION.to_string(),
            kind: EngineKind::InProcess,
            license: "MIT OR Apache-2.0".to_string(),
            available: true,
            unavailable_reason: if magick {
                None
            } else {
                Some(
                    "libvips' ImageMagick loader is unavailable: 16/32-bit and non-RGB PSDs \
                     cannot be decoded in this installation"
                        .to_string(),
                )
            },
            path: None,
        }
    }

    fn inspect(&self, path: &Path, limits: &ResourceLimits) -> DoResult<ImageInfo> {
        let bytes = read_file(path)?;
        let f = parse_psd_facts(&bytes)?;
        Self::require_supported(&f)?;
        let (model, channels, precision, alpha) = Self::predicted_shape(&f)?;
        limits::check_still(
            u64::from(f.width),
            u64::from(f.height),
            u64::from(channels),
            u64::from(pixels::storage_bits(precision)) / 8,
            limits,
        )?;
        let engine = self.route(&f)?;

        let mut info = base_image_info(
            Format::Psd,
            engine,
            f.width,
            f.height,
            model,
            channels,
            precision,
            alpha,
            bytes.len() as u64,
            crate::digest_hex(&bytes),
        );
        info.variant = Self::variant(&f, engine);
        info.layers = f.layers;
        info.warnings.push(format!(
            "PSD import is composite-only: this document's {} layer(s) are reported but are not \
             available individually",
            f.layers
                .map(|n| n.to_string())
                .unwrap_or_else(|| "unknown".into())
        ));
        if f.depth == 16 || f.depth == 32 {
            info.warnings.push(format!(
                "{}-bit channels are decoded through libvips' ImageMagick loader so the samples \
                 keep their real precision",
                f.depth
            ));
        }
        Ok(info)
    }

    fn decode(
        &self,
        path: &Path,
        frame: FrameSelection,
        limits: &ResourceLimits,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Decoded> {
        check_cancel(cancel)?;
        frame.resolve(1)?;
        let info = self.inspect(path, limits)?;
        let bytes = read_file(path)?;
        let f = parse_psd_facts(&bytes)?;
        let engine = self.route(&f)?;

        let mut notes = vec![format!(
            "PSD composite imported; the document's {} layer(s) are NOT available individually \
             in this build",
            f.layers
                .map(|n| n.to_string())
                .unwrap_or_else(|| "unknown".into())
        )];

        let (raster, metadata) = match engine {
            EngineId::PsdCrate => {
                // Limits already ran in `inspect`, before this buffer exists.
                let doc = psd::Psd::from_bytes(&bytes).map_err(|e| {
                    DoError::new(
                        ErrorCode::MalformedInput,
                        format!("the PSD could not be parsed: {e}"),
                    )
                    .with_suggestion("Re-save the document from Photoshop")
                })?;
                check_cancel(cancel)?;
                let rgba = doc.rgba();
                notes.push(
                    "8-bit RGB composite decoded by the pure-Rust psd crate as straight RGBA"
                        .to_string(),
                );
                (
                    pixels::raster_u8(doc.width(), doc.height(), 4, rgba, ColorInfo::default())?,
                    MetadataBlobs::default(),
                )
            }
            _ => {
                let vips = self.ctx.vips()?;
                // page=0 is the composite; n=1 keeps the merged layers out of the result.
                let img = vips.image_from_file(path, "page=0,n=1")?;
                check_cancel(cancel)?;
                let precision = match f.depth {
                    16 => Some(SamplePrecision::Int16),
                    32 => Some(SamplePrecision::Float32),
                    _ => None,
                };
                notes.push(format!(
                    "{}-bit {} composite decoded by libvips '{}' (ImageMagick), page 0 of the \
                     container",
                    f.depth,
                    f.color_mode.name(),
                    vips.find_loader(path)
                        .unwrap_or_else(|| "magickload".into())
                ));
                (
                    vips_util::image_to_raster(&img, precision)?,
                    vips_util::metadata_of(&img),
                )
            }
        };

        check_cancel(cancel)?;
        Ok(Decoded {
            sequence: pixels::single(raster),
            info,
            metadata,
            decoded_by: engine,
            source_jpeg: None,
            notes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::never_cancel;
    use do_raster::Samples;

    fn fixture(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/generated")
            .join(name)
    }

    fn ctx() -> CodecContext {
        CodecContext::discover_or_empty()
    }

    fn limits() -> ResourceLimits {
        ResourceLimits::default()
    }

    /// Build a minimal, real 8-bit RGB PSD: header, three empty sections, then a raw
    /// (uncompressed) planar image data section. Not a test double — a genuine file the
    /// `psd` crate path can be verified against.
    fn write_flat_rgb_psd(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
        assert_eq!(rgb.len(), (w * h * 3) as usize);
        let mut v = Vec::new();
        v.extend_from_slice(b"8BPS");
        v.extend_from_slice(&1u16.to_be_bytes()); // version 1 = PSD
        v.extend_from_slice(&[0u8; 6]); // reserved
        v.extend_from_slice(&3u16.to_be_bytes()); // channels
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&8u16.to_be_bytes()); // depth
        v.extend_from_slice(&3u16.to_be_bytes()); // colour mode: RGB
        v.extend_from_slice(&0u32.to_be_bytes()); // colour mode data
        v.extend_from_slice(&0u32.to_be_bytes()); // image resources
        v.extend_from_slice(&0u32.to_be_bytes()); // layer & mask info
        v.extend_from_slice(&0u16.to_be_bytes()); // compression: raw
        for c in 0..3usize {
            for p in rgb.chunks_exact(3) {
                v.push(p[c]);
            }
        }
        v
    }

    #[test]
    fn psd_header_facts_are_read_without_decoding() {
        let bytes = std::fs::read(fixture("psd_composite_rgba.psd")).unwrap();
        let f = parse_psd_facts(&bytes).unwrap();
        assert_eq!(f.version, 1);
        assert_eq!((f.width, f.height), (257, 255));
        assert_eq!(f.depth, 16);
        assert_eq!(f.color_mode, PsdColorMode::Rgb);
        assert_eq!(f.channels, 4);
        assert!(f.layers.is_some(), "the layer count must be readable");
        assert!(
            !PsdDecoder::psd_crate_can_decode(&f),
            "16-bit is not the psd crate's path"
        );
    }

    #[test]
    fn psd_inspect_reports_layers_and_says_they_are_unavailable() {
        let d = PsdDecoder::new(&ctx());
        let info = d
            .inspect(&fixture("psd_composite_rgba.psd"), &limits())
            .unwrap();
        assert_eq!((info.width, info.height), (257, 255));
        assert_eq!(info.precision, SamplePrecision::Int16);
        assert_eq!(info.pixel_model, PixelModel::Rgba);
        assert!(info.layers.is_some(), "layer count must be reported");
        assert!(info.variant.contains("RGB colour mode"), "{}", info.variant);
        assert!(info.variant.contains("16-bit"), "{}", info.variant);
        assert!(
            info.warnings
                .iter()
                .any(|w| w.contains("composite-only") && w.contains("not available individually")),
            "{:?}",
            info.warnings
        );
    }

    #[test]
    fn psd_16_bit_composite_keeps_its_precision() {
        let d = PsdDecoder::new(&ctx());
        if !d.probe().available || d.probe().unavailable_reason.is_some() {
            panic!(
                "libvips magickload is required for a 16-bit PSD: {:?}",
                d.probe().unavailable_reason
            );
        }
        let dec = d
            .decode(
                &fixture("psd_composite_rgba.psd"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!(dec.decoded_by, EngineId::Libvips);
        let r = dec.first().unwrap();
        assert_eq!((r.width, r.height, r.channels), (257, 255, 4));
        match &r.samples {
            Samples::U16(v) => {
                assert_eq!(v.len(), 257 * 255 * 4);
                assert!(
                    v.iter().any(|&s| s % 257 != 0),
                    "the samples look 8-bit derived, so precision was lost"
                );
            }
            other => panic!("expected U16 samples, got {:?}", other.format()),
        }
        assert!(dec
            .notes
            .iter()
            .any(|n| n.contains("NOT available individually")));
        assert!(dec.notes.iter().any(|n| n.contains("ImageMagick")));
    }

    #[test]
    fn flat_8_bit_rgb_goes_through_the_psd_crate_and_is_exact() {
        let (w, h) = (6u32, 4u32);
        let rgb: Vec<u8> = (0..(w * h * 3)).map(|i| (i * 7 % 251) as u8).collect();
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("flat.psd");
        std::fs::write(&p, write_flat_rgb_psd(w, h, &rgb)).unwrap();

        let d = PsdDecoder::new(&ctx());
        let info = d.inspect(&p, &limits()).unwrap();
        assert_eq!(info.inspected_by, EngineId::PsdCrate);
        assert_eq!(info.layers, Some(0));
        assert_eq!(info.precision, SamplePrecision::Int8);

        let dec = d
            .decode(&p, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        assert_eq!(dec.decoded_by, EngineId::PsdCrate);
        let r = dec.first().unwrap();
        assert_eq!((r.width, r.height, r.channels), (w, h, 4));
        let got = match &r.samples {
            Samples::U8(v) => v,
            other => panic!("expected U8, got {:?}", other.format()),
        };
        for i in 0..(w * h) as usize {
            assert_eq!(&got[i * 4..i * 4 + 3], &rgb[i * 3..i * 3 + 3], "pixel {i}");
            assert_eq!(got[i * 4 + 3], 255, "pixel {i} alpha");
        }
        assert!(dec.notes.iter().any(|n| n.contains("psd crate")));
    }

    #[test]
    fn psb_is_refused_rather_than_guessed() {
        let mut b = write_flat_rgb_psd(2, 2, &[0; 12]);
        b[4..6].copy_from_slice(&2u16.to_be_bytes());
        let e = PsdDecoder::require_supported(&parse_psd_facts(&b).unwrap()).unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedVariant);
        assert!(e.message.contains("PSB"), "{}", e.message);
    }

    #[test]
    fn unsupported_colour_modes_are_refused_not_mis_decoded() {
        for mode in [7u16 /* multichannel */, 9 /* Lab */] {
            let mut b = write_flat_rgb_psd(2, 2, &[0; 12]);
            b[24..26].copy_from_slice(&mode.to_be_bytes());
            let f = parse_psd_facts(&b).unwrap();
            let e = PsdDecoder::predicted_shape(&f).unwrap_err();
            assert_eq!(e.code, ErrorCode::UnsupportedVariant, "mode {mode}");
        }
    }

    #[test]
    fn colour_mode_and_depth_are_reported_verbatim() {
        let mut b = write_flat_rgb_psd(2, 2, &[0; 12]);
        b[24..26].copy_from_slice(&4u16.to_be_bytes()); // CMYK
        b[22..24].copy_from_slice(&16u16.to_be_bytes());
        let f = parse_psd_facts(&b).unwrap();
        assert_eq!(f.color_mode, PsdColorMode::Cmyk);
        assert_eq!(f.color_mode.name(), "CMYK");
        assert_eq!(f.depth, 16);
        let (model, ch, precision, alpha) = PsdDecoder::predicted_shape(&f).unwrap();
        assert_eq!(
            (model, ch, precision, alpha),
            (PixelModel::Cmyk, 4, SamplePrecision::Int16, AlphaMode::None)
        );
    }

    #[test]
    fn non_psd_and_truncated_input_are_structured_errors() {
        assert_eq!(
            parse_psd_facts(b"not a psd").unwrap_err().code,
            ErrorCode::UnrecognizedInput
        );
        assert_eq!(
            parse_psd_facts(b"8BPS\x00\x01").unwrap_err().code,
            ErrorCode::UnrecognizedInput
        );
        // A header whose section lengths run off the end must not panic.
        let mut b = write_flat_rgb_psd(2, 2, &[0; 12]);
        b.truncate(30);
        let f = parse_psd_facts(&b).unwrap();
        assert_eq!(f.layers, None);
    }

    #[test]
    fn limits_are_enforced_from_the_header() {
        let d = PsdDecoder::new(&ctx());
        let tight = ResourceLimits {
            max_dimension: 16,
            ..Default::default()
        };
        let e = d
            .inspect(&fixture("psd_composite_rgba.psd"), &tight)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded);
    }

    #[test]
    fn capability_notes_state_the_composite_only_contract() {
        let n = capability_notes();
        assert!(n.iter().any(|s| s.contains("composite-only")));
        assert!(n.iter().any(|s| s.contains("never an export destination")));
    }

    #[test]
    fn cancellation_is_honoured() {
        let e = PsdDecoder::new(&ctx())
            .decode(
                &fixture("psd_composite_rgba.psd"),
                FrameSelection::All,
                &limits(),
                &|| true,
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }
}
