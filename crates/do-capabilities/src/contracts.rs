//! Per-format contracts.
//!
//! A contract answers, for one format and one direction: which engines implement it here,
//! which pixel models and precisions survive, what happens to alpha, animation, pages and
//! layers, which metadata classes are carried, whether ICC and HDR signalling are kept,
//! whether a sample-lossless result is achievable *and verifiable*, and what the honest
//! limitations are.
//!
//! **Availability is always probed.** The engine list comes from
//! [`do_codecs::registry`], which reports the adapters this build really has, and every
//! statement that depends on a helper being present is downgraded to [`Support::Gated`]
//! with the missing helper named. What is *not* probed is the shape of the format itself —
//! that PNG stores 16-bit samples, that GIF is limited to a 256-colour palette with
//! one-bit transparency — and each of those statements is exercised by a test in
//! `do-codecs`, so it cannot quietly become false.

use crate::note_gated;
use do_codecs::context::{helpers, CodecContext};
use do_codecs::registry;
use do_types::capability::{
    FormatCapability, MetadataKind, PixelModel, SamplePrecision, SideContract, SupportNote,
};
use do_types::format::{EngineId, Format};

use MetadataKind::*;
use PixelModel::*;
use SamplePrecision::*;

/// Build the contract for `format` in this installation.
///
/// Returns `None` only for formats this build neither reads nor writes, so the caller can
/// leave them out of the snapshot entirely rather than listing an empty entry.
pub fn format_capability(
    ctx: &CodecContext,
    format: Format,
    available: &[EngineId],
) -> Option<FormatCapability> {
    let decode_engines = registry::decode_engines(ctx, format);
    let encode_engines = registry::encode_engines(ctx, format);
    let encode_gate = encode_gate(ctx, format, available);
    // A format this build can neither read nor write is left out of the snapshot —
    // *unless* something is gating it, in which case the entry exists precisely to carry
    // the named constraint. Dropping HEIC silently when its helpers are missing would
    // leave the user asking why their iPhone photos will not open, with nothing in the
    // capability view to answer them.
    if decode_engines.is_empty() && encode_engines.is_empty() && encode_gate.is_none() {
        return None;
    }

    let decode = (!decode_engines.is_empty()).then(|| decode_contract(ctx, format, decode_engines));
    let encode = (!encode_engines.is_empty()).then(|| encode_contract(ctx, format, encode_engines));

    Some(FormatCapability {
        format,
        decode,
        encode,
        unsupported_variants: unsupported_variants(format),
        encode_gate,
    })
}

/// The named constraint that stops this build encoding `format`, if any.
fn encode_gate(ctx: &CodecContext, format: Format, available: &[EngineId]) -> Option<String> {
    let missing_helper = |stem: &str| -> Option<String> {
        ctx.helper(stem).is_none().then(|| {
            format!(
                "the '{stem}' helper is not present in this installation (looked for {})",
                ctx.helper_path(stem).display()
            )
        })
    };
    // Every helper an engine needs, so the gate names all of what is absent rather than
    // the first one and leaves the user to discover the rest by trying again.
    let missing_helpers = |stems: &[&str]| -> Option<String> {
        let missing: Vec<String> = stems
            .iter()
            .filter(|s| ctx.helper(s).is_none())
            .map(|s| format!("'{s}'"))
            .collect();
        (!missing.is_empty()).then(|| {
            format!(
                "the {} helper(s) are not present in this installation (looked in {})",
                missing.join(", "),
                ctx.native_bin_dir.display()
            )
        })
    };
    match format {
        Format::Avif => missing_helper(helpers::AVIFENC),
        Format::Heif => missing_helpers(&[helpers::HEIF_ENC, helpers::HEIF_DEC]),
        Format::Jxl => {
            if available.contains(&EngineId::Libjxl) {
                None
            } else {
                Some(
                    "libjxl could not be loaded from the native bundle, so JPEG XL cannot be \
                     written in this installation"
                        .to_string(),
                )
            }
        }
        Format::Tiff | Format::Gif => (!available.contains(&EngineId::Libvips)).then(|| {
            "libvips could not be loaded from the native bundle, which provides the TIFF and \
             GIF writers"
                .to_string()
        }),
        _ => None,
    }
}

/// Variants of a format this build will refuse rather than mis-decode.
fn unsupported_variants(format: Format) -> Vec<String> {
    match format {
        Format::Jpeg => vec![
            "arithmetic-coded JPEG (not interoperable; libjpeg is built without it)".into(),
            "12-bit and lossless-process JPEG (SOF3/SOF11)".into(),
            "JPEG with more than four components".into(),
        ],
        Format::Png => vec!["PNG with an unparseable iCCP stream is decoded, but the profile is reported as unusable rather than applied".into()],
        Format::Webp => vec!["images larger than 16383x16383 (a hard bitstream limit)".into()],
        Format::Avif => vec![
            "AVIF image sequences with per-frame timing are reported, not silently reduced to one frame".into(),
            "gain-map auxiliary images are reported but not applied".into(),
        ],
        Format::Heif => vec![
            "HEIF image sequences and bursts: only the primary item is decoded, and that is stated".into(),
            "depth and alpha auxiliary items are reported but not applied".into(),
        ],
        Format::Jxl => vec![
            "JPEG XL with more than four channels (spot colours) is reported, not flattened".into(),
        ],
        Format::Tiff => vec![
            "JPEG-in-TIFF with a nonstandard photometric interpretation".into(),
            "tiled floating-point TIFF with a predictor other than 3".into(),
        ],
        Format::Psd => vec![
            "individual layers: only the flattened composite is read".into(),
            "PSD without a stored composite (saved with 'maximise compatibility' off)".into(),
        ],
        Format::Svg => vec![
            "external references (network URLs, file references) are refused, not fetched".into(),
            "scripts and animation are not executed".into(),
        ],
        Format::CameraRaw => vec!["camera RAW development is excluded from this build".into()],
        _ => Vec::new(),
    }
}

fn max_dim(ctx: &CodecContext, engine_limit: u32) -> u32 {
    engine_limit.min(ctx.limits.max_dimension)
}

#[allow(clippy::too_many_lines)] // one arm per format; splitting it would hide the table
fn decode_contract(ctx: &CodecContext, format: Format, engines: Vec<EngineId>) -> SideContract {
    let app = ctx.limits.max_dimension;
    match format {
        Format::Jpeg => SideContract {
            engines,
            pixel_models: vec![Gray, Ycbcr, Rgb, Cmyk],
            precisions: vec![Int8],
            alpha: SupportNote::not_in_format("JPEG has no alpha channel"),
            premultiplied_alpha: SupportNote::not_in_format("no alpha channel"),
            animation: SupportNote::not_in_format("JPEG stores one image"),
            pages: SupportNote::not_in_format("JPEG stores one image"),
            layers: SupportNote::not_in_format("JPEG has no layer model"),
            metadata: vec![Exif, Xmp, Iptc, Icc, NativeText, Thumbnail],
            icc: SupportNote::yes(),
            hdr: SupportNote::not_in_format(
                "8-bit JPEG carries no HDR transfer function; a PQ/HLG ICC profile is preserved but not interpreted",
            ),
            lossless: SupportNote::yes_note(
                "decoding is deterministic; re-encoding is not lossless, but the coefficient transforms are",
            ),
            max_dimension: max_dim(ctx, 65_535),
            limitations: vec![
                "EXIF orientation is reported, never applied by the decoder".into(),
                "Adobe-inverted CMYK is detected and inverted; the inversion is reported".into(),
            ],
        },
        Format::Png | Format::Apng => {
            let animated = format == Format::Apng;
            SideContract {
                engines,
                pixel_models: vec![Gray, GrayAlpha, Rgb, Rgba, Indexed],
                precisions: vec![Int1, Int2, Int4, Int8, Int16],
                alpha: SupportNote::yes(),
                premultiplied_alpha: SupportNote::not_in_format("PNG alpha is always straight"),
                animation: if animated {
                    SupportNote::yes_note("acTL/fcTL/fdAT frames with per-frame delay, disposal and blend")
                } else {
                    SupportNote::not_in_format("a still PNG has no animation chunks")
                },
                pages: SupportNote::not_in_format("PNG stores one image"),
                layers: SupportNote::not_in_format("PNG has no layer model"),
                metadata: vec![Exif, Xmp, Icc, Cicp, NativeText],
                icc: SupportNote::yes(),
                hdr: SupportNote::yes_note("cICP code points are read; there is no gain-map support"),
                lossless: SupportNote::yes(),
                max_dimension: app,
                limitations: vec![
                    "indexed PNG is expanded to RGB(A) on decode; the stored palette size is reported".into(),
                    "sub-byte depths are expanded to 8-bit and the stored depth is reported".into(),
                ],
            }
        }
        Format::Webp => SideContract {
            engines,
            pixel_models: vec![Rgb, Rgba, Ycbcr],
            precisions: vec![Int8],
            alpha: SupportNote::yes(),
            premultiplied_alpha: SupportNote::not_in_format("WebP alpha is straight"),
            animation: SupportNote::yes_note("ANMF frames with per-frame timing, blend and disposal"),
            pages: SupportNote::not_in_format("WebP has no page model"),
            layers: SupportNote::not_in_format("no layer model"),
            metadata: vec![Exif, Xmp, Icc],
            icc: SupportNote::yes(),
            hdr: SupportNote::not_in_format("WebP is 8-bit with no HDR transfer signalling"),
            lossless: SupportNote::yes_note("VP8L decodes exactly; VP8 is lossy by construction"),
            max_dimension: max_dim(ctx, 16_383),
            limitations: vec!["lossy WebP is always 4:2:0".into()],
        },
        Format::Avif => SideContract {
            engines,
            pixel_models: vec![Gray, Rgb, Rgba, Ycbcr],
            precisions: vec![Int8, Int10, Int12],
            alpha: SupportNote::yes(),
            premultiplied_alpha: SupportNote::yes_note("the `prem` association is read and reported"),
            animation: SupportNote::yes_note("AVIF image sequences are reported; every frame is decoded"),
            pages: SupportNote::not_in_format("HEIF items are not pages"),
            layers: SupportNote::not_in_format("no layer model"),
            metadata: vec![Exif, Xmp, Icc, Cicp],
            icc: SupportNote::yes(),
            hdr: SupportNote::yes_note("CICP primaries/transfer/matrix and full-range flag are read"),
            lossless: SupportNote::yes_note("lossless AVIF decodes exactly for 8-bit identity-matrix files"),
            max_dimension: app,
            limitations: vec![
                "10- and 12-bit samples are carried in 16-bit buffers; the stored depth is reported separately".into(),
                "gain maps are reported but not applied".into(),
            ],
        },
        Format::Heif => SideContract {
            engines,
            pixel_models: vec![Gray, Rgb, Rgba, Ycbcr],
            precisions: vec![Int8, Int10, Int12],
            alpha: SupportNote::yes(),
            premultiplied_alpha: SupportNote::yes_note("read from the item's association"),
            animation: SupportNote::not_in_engine(
                "the bundled helper decodes still images; sequences are reported, not decoded",
            ),
            pages: SupportNote::not_in_format("HEIF items are not pages"),
            layers: SupportNote::not_in_format("no layer model"),
            metadata: vec![Exif, Xmp, Icc, Cicp],
            icc: SupportNote::yes(),
            hdr: SupportNote::yes_note("CICP is read from the item properties"),
            lossless: SupportNote::yes_note("x265 lossless mode decodes exactly at 4:4:4"),
            max_dimension: app,
            limitations: vec!["only the primary item is decoded, and that is stated in the notes".into()],
        },
        Format::Jxl => SideContract {
            engines,
            pixel_models: vec![Gray, GrayAlpha, Rgb, Rgba],
            precisions: vec![Int8, Int16, Float16, Float32],
            alpha: SupportNote::yes(),
            premultiplied_alpha: SupportNote::yes_note("`alpha_premultiplied` is read and honoured"),
            animation: SupportNote::yes_note("frames with tick-based timing"),
            pages: SupportNote::not_in_format("JPEG XL has frames, not pages"),
            layers: SupportNote::not_in_format("no layer model"),
            metadata: vec![Exif, Xmp, Icc, Cicp],
            icc: SupportNote::yes(),
            hdr: SupportNote::yes_note("float samples and PQ/HLG colour encodings are preserved"),
            lossless: SupportNote::yes(),
            max_dimension: app,
            limitations: vec![
                "recovering the original JPEG from a reconstructible JXL uses the `djxl` helper; see the engine note on libjxl".into(),
            ],
        },
        Format::Tiff => SideContract {
            engines,
            pixel_models: vec![Gray, GrayAlpha, Rgb, Rgba, Cmyk, Indexed],
            precisions: vec![Int1, Int2, Int4, Int8, Int16, Int32, Float32],
            alpha: SupportNote::yes(),
            premultiplied_alpha: SupportNote::yes_note("ExtraSamples=1 (associated) is read and reported"),
            animation: SupportNote::not_in_format("TIFF pages are not timed frames"),
            pages: SupportNote::yes_note("every IFD is decoded; pages are never truncated silently"),
            layers: SupportNote::not_in_format("no layer model"),
            metadata: vec![Exif, Xmp, Iptc, Icc, NativeText],
            icc: SupportNote::yes(),
            hdr: SupportNote::yes_note("32-bit float samples are preserved at full precision"),
            lossless: SupportNote::yes_note("except for JPEG- and lossy-WebP-compressed TIFF"),
            max_dimension: app,
            limitations: vec!["CMYK stays four-channel; it is never converted to RGB on import".into()],
        },
        Format::Gif => SideContract {
            engines,
            pixel_models: vec![Indexed, Rgba],
            precisions: vec![Int8],
            alpha: SupportNote::yes_note("one palette index may be fully transparent; there is no partial alpha"),
            premultiplied_alpha: SupportNote::not_in_format("GIF has no alpha channel to associate"),
            animation: SupportNote::yes_note("per-frame delay in 1/100 s, disposal and sub-rectangles"),
            pages: SupportNote::not_in_format("GIF frames are timed, not paged"),
            layers: SupportNote::not_in_format("no layer model"),
            metadata: vec![NativeText],
            icc: SupportNote::not_in_format("GIF carries no ICC profile"),
            hdr: SupportNote::not_in_format("8-bit palette only"),
            lossless: SupportNote::yes_note("decoding is exact; encoding to GIF quantises"),
            max_dimension: app,
            limitations: vec!["frames are composited onto the canvas honouring disposal; the first frame is never used alone".into()],
        },
        Format::Bmp => simple_decode(engines, app, "BMP", vec![Gray, Rgb, Rgba, Indexed], vec![Int1, Int4, Int8, Int16]),
        Format::Ico => SideContract {
            engines,
            pixel_models: vec![Rgba, Indexed],
            precisions: vec![Int1, Int4, Int8],
            alpha: SupportNote::yes(),
            premultiplied_alpha: SupportNote::not_in_format("ICO alpha is straight"),
            animation: SupportNote::not_in_format("ICO entries are sizes, not frames"),
            pages: SupportNote::yes_note("every entry is listed and can be selected by index"),
            layers: SupportNote::not_in_format("no layer model"),
            metadata: Vec::new(),
            icc: SupportNote::not_in_format("ICO carries no ICC profile"),
            hdr: SupportNote::not_in_format("8-bit only"),
            lossless: SupportNote::yes(),
            max_dimension: max_dim(ctx, 256),
            limitations: vec!["entries are at most 256 px; the largest entry is never chosen implicitly".into()],
        },
        Format::Qoi => simple_decode(engines, app, "QOI", vec![Rgb, Rgba], vec![Int8]),
        Format::Pnm => SideContract {
            engines,
            pixel_models: vec![Gray, Rgb],
            precisions: vec![Int1, Int8, Int16, Float32],
            alpha: SupportNote::not_in_format("PBM/PGM/PPM have no alpha; PAM does and is read when present"),
            premultiplied_alpha: SupportNote::not_in_format("no association is stored"),
            animation: SupportNote::not_in_format("one image per file"),
            pages: SupportNote::not_in_format("one image per file"),
            layers: SupportNote::not_in_format("no layer model"),
            metadata: Vec::new(),
            icc: SupportNote::not_in_format("PNM carries no ICC profile"),
            hdr: SupportNote::yes_note("PFM stores 32-bit float samples, preserved as float"),
            lossless: SupportNote::yes(),
            max_dimension: app,
            limitations: vec!["the stored maxval is reported; samples are not rescaled".into()],
        },
        Format::Tga => simple_decode(engines, app, "TGA", vec![Gray, Rgb, Rgba, Indexed], vec![Int8]),
        Format::Svg => SideContract {
            engines,
            pixel_models: vec![Rgba],
            precisions: vec![Int8],
            alpha: SupportNote::yes(),
            premultiplied_alpha: SupportNote::yes_note("the rasteriser composites in premultiplied alpha and returns straight alpha"),
            animation: SupportNote::not_in_engine("SMIL animation is not evaluated"),
            pages: SupportNote::not_in_format("SVG has one root document"),
            layers: SupportNote::not_in_engine("groups are flattened by rasterisation"),
            metadata: vec![NativeText],
            icc: SupportNote::not_in_format("SVG has no embedded ICC profile; output is sRGB"),
            hdr: SupportNote::not_in_format("rasterised to 8-bit sRGB"),
            lossless: SupportNote::not_in_format("rasterisation of a vector document is a resampling, not a lossless copy"),
            max_dimension: app,
            limitations: vec![
                "no network access and no external file reads; only embedded `data:` references resolve".into(),
                "the rasterisation size and DPI are an explicit decision and are reported".into(),
            ],
        },
        Format::Psd => SideContract {
            engines,
            pixel_models: vec![Gray, Rgb, Rgba, Cmyk, Indexed],
            precisions: vec![Int8, Int16, Float32],
            alpha: SupportNote::yes(),
            premultiplied_alpha: SupportNote::not_in_engine("the composite is read as straight alpha"),
            animation: SupportNote::not_in_format("PSD has no animation"),
            pages: SupportNote::not_in_format("PSD has one canvas"),
            layers: SupportNote::not_in_engine("the layer count is reported; only the flattened composite is decoded"),
            metadata: vec![Exif, Xmp, Iptc, Icc],
            icc: SupportNote::yes(),
            hdr: SupportNote::yes_note("32-bit float documents are read at full precision"),
            lossless: SupportNote::yes_note("the composite is decoded exactly; it is not the layered original"),
            max_dimension: app,
            limitations: vec!["a PSD saved without a composite cannot be read at all, and says so".into()],
        },
        // Every statement here matches what `do_codecs::decode_vips_optional` actually
        // does, including the two facts that are easy to assume wrongly: `openexrload`
        // hands back four bands whatever the file's channel list, and it reads through
        // the IlmImf **C** interface, whose pixel type is four `half` values.
        Format::Exr => SideContract {
            engines,
            // `openexrload` always returns four bands, so RGBA is the only model that is
            // ever produced — a one-channel EXR still arrives as four bands.
            pixel_models: vec![Rgba],
            // Half, not float: measured. A FLOAT-channel EXR carrying 1/7 comes back as
            // 0.14282227, the nearest 16-bit float. The samples sit in an f32 buffer, but
            // calling the result Float32 would overstate the decode.
            precisions: vec![Float16],
            alpha: SupportNote::gated(
                "openexrload returns four bands and does not expose the file's channel \
                 list, so alpha *presence* cannot be established; it is reported as \
                 'association unknown' with a warning rather than asserted",
            ),
            premultiplied_alpha: SupportNote::not_in_engine(
                "OpenEXR alpha is associated by convention, but libvips reports no \
                 association for it, so nothing is claimed here",
            ),
            animation: SupportNote::not_in_format("one image per part"),
            pages: SupportNote::not_in_engine("multi-part EXR is not split into pages here"),
            layers: SupportNote::not_in_engine("named channel layers are not exposed"),
            metadata: vec![],
            icc: SupportNote::not_in_format("EXR uses chromaticity attributes, not ICC"),
            hdr: SupportNote::yes_note(
                "linear scene-referred float samples are preserved (at half precision), \
                 but no transfer function or mastering peak is reported, so nothing is \
                 signalled as HDR",
            ),
            lossless: SupportNote::not_in_engine(
                "the container's compressions are lossless, but libvips' half-based \
                 OpenEXR reader rounds FLOAT samples on load, so a decode of a 32-bit EXR \
                 is not sample-exact here",
            ),
            max_dimension: app,
            limitations: vec![
                "optional coverage: decode only".into(),
                "libvips reads OpenEXR through the IlmImf C interface (`ImfRgba`, four \
                 `half` values), so a FLOAT-channel EXR is rounded to 16-bit float on load \
                 and a HALF file is indistinguishable from a FLOAT one"
                    .into(),
                "the corpus has no .exr fixture and nothing in this installation can write \
                 one (no exrsave; ImageMagick reports NoEncodeDelegateForThisImageFormat), \
                 so the decode tests build a minimal uncompressed scanline EXR from the \
                 file-format specification"
                    .into(),
            ],
        },
        Format::Jp2 => SideContract {
            engines,
            pixel_models: vec![Gray, GrayAlpha, Rgb, Rgba, Cmyk],
            precisions: vec![Int8, Int10, Int12, Int16],
            alpha: SupportNote::yes(),
            premultiplied_alpha: SupportNote::not_in_engine("association is not read"),
            animation: SupportNote::not_in_format("one image per codestream"),
            pages: SupportNote::not_in_engine("JPX composition is not exposed"),
            layers: SupportNote::not_in_engine("quality layers are not exposed"),
            metadata: vec![Xmp, Icc],
            icc: SupportNote::yes(),
            hdr: SupportNote::not_in_engine("high-bit-depth JP2 is read as 16-bit integer"),
            lossless: SupportNote::yes_note("5/3 reversible wavelet files decode exactly"),
            max_dimension: app,
            limitations: vec![
                "optional coverage: decode only".into(),
                "libvips reports a JPEG 2000 codestream's *resolution levels* through \
                 `n-pages` (six for the 320x240 corpus fixture, `[page=1]` loading it at \
                 160x120). They are not separate images, so one frame is reported and any \
                 frame index above 0 is out of range"
                    .into(),
                "the declared `bits-per-sample` is reported as the precision, so a 12-bit \
                 codestream is not described as 16-bit even though libvips widens it into \
                 a ushort buffer"
                    .into(),
            ],
        },
        Format::CameraRaw => SideContract {
            engines,
            pixel_models: vec![Rgb],
            precisions: vec![Int16],
            alpha: SupportNote::not_in_format("RAW has no alpha"),
            premultiplied_alpha: SupportNote::not_in_format("no alpha"),
            animation: SupportNote::not_in_format("one image per file"),
            pages: SupportNote::not_in_format("one image per file"),
            layers: SupportNote::not_in_format("no layer model"),
            metadata: vec![Exif, Xmp, Icc],
            icc: SupportNote::not_in_engine("RAW development is excluded from this build"),
            hdr: SupportNote::not_in_engine("RAW development is excluded from this build"),
            lossless: SupportNote::not_in_engine("RAW development is excluded from this build"),
            max_dimension: app,
            limitations: vec!["camera RAW is excluded; see docs/user/capability-matrix.md".into()],
        },
    }
}

fn simple_decode(
    engines: Vec<EngineId>,
    max_dimension: u32,
    name: &str,
    pixel_models: Vec<PixelModel>,
    precisions: Vec<SamplePrecision>,
) -> SideContract {
    let has_alpha = pixel_models.contains(&Rgba);
    SideContract {
        engines,
        pixel_models,
        precisions,
        alpha: if has_alpha {
            SupportNote::yes()
        } else {
            SupportNote::not_in_format(format!("{name} stores no alpha channel"))
        },
        premultiplied_alpha: SupportNote::not_in_format(format!("{name} alpha is straight")),
        animation: SupportNote::not_in_format(format!("{name} stores one image")),
        pages: SupportNote::not_in_format(format!("{name} stores one image")),
        layers: SupportNote::not_in_format(format!("{name} has no layer model")),
        metadata: Vec::new(),
        icc: SupportNote::not_in_format(format!("{name} carries no ICC profile")),
        hdr: SupportNote::not_in_format(format!("{name} is 8-bit with no HDR signalling")),
        lossless: SupportNote::yes(),
        max_dimension,
        limitations: Vec::new(),
    }
}

#[allow(clippy::too_many_lines)] // one arm per format; splitting it would hide the table
fn encode_contract(ctx: &CodecContext, format: Format, engines: Vec<EngineId>) -> SideContract {
    let app = ctx.limits.max_dimension;
    let helper_present = |stem: &str| ctx.helper(stem).is_some();
    match format {
        Format::Jpeg => {
            let jpegli = helper_present(helpers::CJPEGLI);
            SideContract {
                engines,
                pixel_models: vec![Gray, Ycbcr],
                precisions: vec![Int8],
                alpha: SupportNote::not_in_format("JPEG has no alpha channel; flattening must be explicit"),
                premultiplied_alpha: SupportNote::not_in_format("no alpha channel"),
                animation: SupportNote::not_in_format("JPEG stores one image"),
                pages: SupportNote::not_in_format("JPEG stores one image"),
                layers: SupportNote::not_in_format("no layer model"),
                metadata: vec![Exif, Xmp, Icc, NativeText],
                icc: SupportNote::yes_note("written as an APP2 chunk sequence by jpeg_write_icc_profile"),
                hdr: SupportNote::not_in_format("8-bit JPEG has no HDR transfer signalling"),
                lossless: SupportNote::yes_note(
                    "only through the coefficient transforms (rotate/flip/crop/optimise); a re-encode is never lossless, at any quality",
                ),
                max_dimension: max_dim(ctx, 65_535),
                limitations: {
                    let mut v = vec![
                        "quality 100 is not lossless".into(),
                        "an XMP packet over 65533 bytes cannot be written (ExtendedXMP is not implemented) and is reported".into(),
                    ];
                    if !jpegli {
                        v.push(format!(
                            "the Jpegli engine is unavailable: '{}' is not present in this installation",
                            helpers::CJPEGLI
                        ));
                    }
                    v
                },
            }
        }
        Format::Png => SideContract {
            engines,
            pixel_models: vec![Gray, GrayAlpha, Rgb, Rgba, Indexed],
            precisions: vec![Int8, Int16],
            alpha: SupportNote::yes(),
            premultiplied_alpha: SupportNote::not_in_format("PNG alpha is always straight"),
            animation: SupportNote::not_in_format("use APNG for an animated PNG"),
            pages: SupportNote::not_in_format("PNG stores one image"),
            layers: SupportNote::not_in_format("no layer model"),
            metadata: vec![Exif, Xmp, Icc, Cicp, NativeText],
            icc: SupportNote::yes(),
            hdr: SupportNote::yes_note("cICP code points are written when the source carries them"),
            lossless: SupportNote::yes_note(
                "always, unless palette quantisation is explicitly enabled — which is labelled lossy",
            ),
            max_dimension: app,
            limitations: vec![
                "palette quantisation (libimagequant) is a lossy step and is never applied implicitly".into(),
                "RGB under fully transparent pixels is preserved unless the caller asks otherwise".into(),
            ],
        },
        Format::Apng => SideContract {
            engines,
            pixel_models: vec![Gray, GrayAlpha, Rgb, Rgba],
            precisions: vec![Int8, Int16],
            alpha: SupportNote::yes(),
            premultiplied_alpha: SupportNote::not_in_format("PNG alpha is always straight"),
            animation: SupportNote::yes_note("per-frame delay, disposal, blend and sub-rectangle"),
            pages: SupportNote::not_in_format("APNG frames are timed, not paged"),
            layers: SupportNote::not_in_format("no layer model"),
            metadata: vec![Exif, Xmp, Icc, Cicp, NativeText],
            icc: SupportNote::yes(),
            hdr: SupportNote::yes_note("cICP is written when present"),
            lossless: SupportNote::yes(),
            max_dimension: app,
            limitations: vec![
                "OxiPNG is not applied to an APNG stream: its optimiser does not preserve the animation chunks".into(),
                "frame delays are written as exact rationals, so a 40 ms frame round-trips as 1/25 s".into(),
            ],
        },
        Format::Webp => SideContract {
            engines,
            pixel_models: vec![Rgb, Rgba, Ycbcr],
            precisions: vec![Int8],
            alpha: SupportNote::yes(),
            premultiplied_alpha: SupportNote::not_in_format("WebP alpha is straight"),
            animation: SupportNote::yes_note("ANMF frames with per-frame timing"),
            pages: SupportNote::not_in_format("WebP has no page model"),
            layers: SupportNote::not_in_format("no layer model"),
            metadata: vec![Exif, Xmp, Icc],
            icc: SupportNote::yes(),
            hdr: SupportNote::not_in_format("WebP is 8-bit with no HDR transfer signalling"),
            lossless: SupportNote::yes_note(
                "requires lossless = true, near_lossless = 100 and exact = true together",
            ),
            max_dimension: max_dim(ctx, 16_383),
            limitations: vec![
                "16-bit input must be reduced to 8-bit, which is a real precision loss and is reported".into(),
                "without `exact`, the colour under fully transparent pixels may change".into(),
            ],
        },
        Format::Avif => SideContract {
            engines,
            pixel_models: vec![Gray, Rgb, Rgba, Ycbcr],
            precisions: vec![Int8, Int10, Int12],
            alpha: SupportNote::yes(),
            premultiplied_alpha: SupportNote::not_in_engine("the encoder writes unassociated alpha"),
            animation: SupportNote::not_in_engine("this build writes still AVIF only"),
            pages: SupportNote::not_in_format("HEIF items are not pages"),
            layers: SupportNote::not_in_format("no layer model"),
            metadata: vec![Exif, Xmp, Icc, Cicp],
            icc: SupportNote::yes(),
            hdr: SupportNote::yes_note("CICP primaries/transfer/matrix and range are written explicitly"),
            lossless: if helper_present(helpers::AVIFENC) {
                SupportNote::yes_note("8-bit RGB(A) with --lossless (identity matrix, 4:4:4, full range); verified sample-exact")
            } else {
                note_gated(format!(
                    "requires the '{}' helper, which is not present in this installation",
                    helpers::AVIFENC
                ))
            },
            max_dimension: app,
            limitations: vec![
                "quality 100 is not lossless; --lossless is a distinct mode".into(),
                "4:2:0 and 4:2:2 cannot be lossless, whatever the quality".into(),
            ],
        },
        Format::Heif => SideContract {
            engines,
            pixel_models: vec![Gray, Rgb, Rgba, Ycbcr],
            precisions: vec![Int8, Int10, Int12],
            alpha: SupportNote::yes(),
            premultiplied_alpha: SupportNote::not_in_engine("the helper writes unassociated alpha"),
            animation: SupportNote::not_in_engine("still images only"),
            pages: SupportNote::not_in_format("HEIF items are not pages"),
            layers: SupportNote::not_in_format("no layer model"),
            metadata: vec![Exif, Xmp, Icc, Cicp],
            icc: SupportNote::yes(),
            hdr: SupportNote::yes_note("CICP is written from the source signalling"),
            lossless: if helper_present(helpers::HEIF_ENC) {
                SupportNote::yes_note("x265 lossless mode, which requires 4:4:4")
            } else {
                note_gated(format!(
                    "requires the '{}' helper, which is not present in this installation",
                    helpers::HEIF_ENC
                ))
            },
            max_dimension: app,
            limitations: vec![
                "only the settings the compiled x265 plugin accepts are exposed; `heif-enc -e x265 -P` lists quality [0;100], lossless, preset, tune, tu-intra-depth [1;4], complexity [0;100] and chroma {420,422,444}, and the last two are deliberately not surfaced (see docs/user/parameter-mappings.md)".into(),
                "libvips' own heifsave is AV1-only in this bundle, so HEVC goes through the helper".into(),
                "sharp-YUV chroma downsampling is not available: the helper is built WITH_LIBSHARPYUV=OFF, so no sharp-yuv control is offered for HEIC at all (it exists for WebP and AVIF, whose engines have it). Standard downsampling is used. See docs/user/heic.md".into(),
                "every heif-enc option must precede the input filename and the input format is chosen by extension only; the adapter writes a PNG scratch file and passes it last".into(),
            ],
        },
        Format::Jxl => SideContract {
            engines,
            pixel_models: vec![Gray, GrayAlpha, Rgb, Rgba],
            precisions: vec![Int8, Int16, Float32],
            alpha: SupportNote::yes(),
            premultiplied_alpha: SupportNote::yes_note("`alpha_premultiplied` is written when requested"),
            animation: SupportNote::yes_note("frames with tick-based timing"),
            pages: SupportNote::not_in_format("JPEG XL has frames, not pages"),
            layers: SupportNote::not_in_format("no layer model"),
            metadata: vec![Exif, Xmp, Icc, Cicp],
            icc: SupportNote::yes(),
            hdr: SupportNote::yes_note("float samples and PQ/HLG encodings are written"),
            lossless: SupportNote::yes_note("modular lossless mode; distance 0 in VarDCT is not the same thing"),
            max_dimension: app,
            limitations: {
                let mut v = vec!["effort 10 requires expert options to be enabled".into()];
                if !do_codecs::ffi_jxl::supports_jpeg_reconstruction() {
                    v.push(if helper_present(helpers::CJXL) {
                        format!(
                            "the bundled libjxl is built without JPEG transcoding, so reversible JPEG->JXL runs through the '{}' helper",
                            helpers::CJXL
                        )
                    } else {
                        format!(
                            "reversible JPEG->JXL is unavailable: the bundled libjxl is built without JPEG transcoding and the '{}' helper is not present",
                            helpers::CJXL
                        )
                    });
                }
                v
            },
        },
        Format::Tiff => SideContract {
            engines,
            pixel_models: vec![Gray, GrayAlpha, Rgb, Rgba, Cmyk],
            precisions: vec![Int1, Int2, Int4, Int8, Int16, Float32],
            alpha: SupportNote::yes(),
            premultiplied_alpha: SupportNote::yes_note("`premultiply` writes ExtraSamples=1"),
            animation: SupportNote::not_in_format("TIFF pages are not timed"),
            pages: SupportNote::yes_note("multi-page output through page-height; the page count round-trips"),
            layers: SupportNote::not_in_format("no layer model"),
            metadata: vec![Exif, Xmp, Iptc, Icc, NativeText],
            icc: SupportNote::yes(),
            hdr: SupportNote::yes_note("32-bit float samples are written unchanged"),
            lossless: SupportNote::yes_note("none/LZW/Deflate/PackBits/ZSTD are verified sample-exact; JPEG and lossy WebP are not"),
            max_dimension: app,
            limitations: vec!["CCITT Group 4 applies to 1-bit images only".into()],
        },
        Format::Gif => SideContract {
            engines,
            pixel_models: vec![Indexed],
            precisions: vec![Int8],
            alpha: SupportNote::yes_note("one transparent palette index; partial alpha is thresholded, and that is reported"),
            premultiplied_alpha: SupportNote::not_in_format("GIF has no alpha channel"),
            animation: SupportNote::yes_note("per-frame delay, disposal and loop count"),
            pages: SupportNote::not_in_format("GIF frames are timed"),
            layers: SupportNote::not_in_format("no layer model"),
            metadata: vec![NativeText],
            icc: SupportNote::not_in_format("GIF carries no ICC profile"),
            hdr: SupportNote::not_in_format("8-bit palette only"),
            lossless: SupportNote::not_in_format("GIF encoding quantises to at most 256 colours"),
            max_dimension: app,
            limitations: vec!["palette quantisation is always a lossy step and is always labelled so".into()],
        },
        Format::Bmp => simple_encode(engines, app, "BMP", vec![Rgb, Rgba], vec![Int8]),
        Format::Ico => SideContract {
            engines,
            pixel_models: vec![Rgba],
            precisions: vec![Int8],
            alpha: SupportNote::yes(),
            premultiplied_alpha: SupportNote::not_in_format("ICO alpha is straight"),
            animation: SupportNote::not_in_format("ICO entries are sizes, not frames"),
            pages: SupportNote::yes_note("one entry per requested size"),
            layers: SupportNote::not_in_format("no layer model"),
            metadata: Vec::new(),
            icc: SupportNote::not_in_format("ICO carries no ICC profile"),
            hdr: SupportNote::not_in_format("8-bit only"),
            lossless: SupportNote::yes_note("at the source size; generated smaller entries are resampled"),
            max_dimension: max_dim(ctx, 256),
            limitations: vec!["entries larger than 256 px are rejected, not silently shrunk".into()],
        },
        Format::Qoi => simple_encode(engines, app, "QOI", vec![Rgb, Rgba], vec![Int8]),
        Format::Pnm => SideContract {
            engines,
            pixel_models: vec![Gray, Rgb],
            precisions: vec![Int1, Int8, Int16],
            alpha: SupportNote::not_in_format("PBM/PGM/PPM store no alpha"),
            premultiplied_alpha: SupportNote::not_in_format("no alpha"),
            animation: SupportNote::not_in_format("one image per file"),
            pages: SupportNote::not_in_format("one image per file"),
            layers: SupportNote::not_in_format("no layer model"),
            metadata: Vec::new(),
            icc: SupportNote::not_in_format("PNM carries no ICC profile"),
            hdr: SupportNote::not_in_format("integer samples only on the encode side"),
            lossless: SupportNote::yes(),
            max_dimension: app,
            limitations: vec!["optional coverage".into()],
        },
        // Import-only formats have no encode side; `format_capability` never asks.
        Format::Svg | Format::Psd | Format::Exr | Format::Jp2 | Format::Tga | Format::CameraRaw => {
            simple_encode(engines, app, format.display_name(), vec![Rgb], vec![Int8])
        }
    }
}

fn simple_encode(
    engines: Vec<EngineId>,
    max_dimension: u32,
    name: &str,
    pixel_models: Vec<PixelModel>,
    precisions: Vec<SamplePrecision>,
) -> SideContract {
    let has_alpha = pixel_models.contains(&Rgba);
    SideContract {
        engines,
        pixel_models,
        precisions,
        alpha: if has_alpha {
            SupportNote::yes()
        } else {
            SupportNote::not_in_format(format!("{name} stores no alpha channel"))
        },
        premultiplied_alpha: SupportNote::not_in_format(format!("{name} alpha is straight")),
        animation: SupportNote::not_in_format(format!("{name} stores one image")),
        pages: SupportNote::not_in_format(format!("{name} stores one image")),
        layers: SupportNote::not_in_format(format!("{name} has no layer model")),
        metadata: Vec::new(),
        icc: SupportNote::not_in_format(format!("{name} carries no ICC profile")),
        hdr: SupportNote::not_in_format(format!("{name} has no HDR signalling")),
        lossless: SupportNote::yes(),
        max_dimension,
        limitations: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use do_types::capability::Support;

    use super::*;

    fn ctx() -> CodecContext {
        CodecContext::discover().expect("DO_NATIVE_DIR is set by .cargo/config.toml")
    }

    #[test]
    fn no_contract_claims_lossless_jpeg_re_encoding() {
        let c = ctx();
        let cap = format_capability(&c, Format::Jpeg, &[]).expect("JPEG is supported");
        let enc = cap.encode.expect("JPEG can be written");
        let note = enc.lossless.note.unwrap();
        assert!(note.contains("transform"), "{note}");
        assert!(
            enc.limitations.iter().any(|l| l.contains("quality 100")),
            "{:?}",
            enc.limitations
        );
    }

    #[test]
    fn gif_encoding_is_never_described_as_lossless() {
        let cap = format_capability(&ctx(), Format::Gif, &[]).expect("GIF is supported");
        let enc = cap.encode.expect("GIF can be written");
        assert_eq!(enc.lossless.support, Support::NotInFormat);
    }

    #[test]
    fn a_missing_helper_gates_the_format_with_the_searched_path() {
        let empty = CodecContext::new(std::path::PathBuf::from("Z:/no/such/bundle"));
        for (f, stem) in [(Format::Avif, "avifenc"), (Format::Heif, "heif-enc")] {
            let Some(cap) = format_capability(&empty, f, &[]) else {
                continue;
            };
            let gate = cap.encode_gate.unwrap_or_default();
            assert!(gate.contains(stem), "{f:?}: {gate}");
        }
    }

    #[test]
    fn every_contract_states_what_happens_to_pages_and_layers() {
        let c = ctx();
        for f in Format::ALL {
            let Some(cap) = format_capability(&c, f, &[]) else {
                continue;
            };
            for side in [cap.decode.as_ref(), cap.encode.as_ref()]
                .into_iter()
                .flatten()
            {
                for (what, n) in [("pages", &side.pages), ("layers", &side.layers)] {
                    if n.support != Support::Supported {
                        assert!(n.note.is_some(), "{f:?}: {what} unexplained");
                    }
                }
            }
        }
    }
}
