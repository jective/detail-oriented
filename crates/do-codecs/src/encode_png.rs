//! PNG and APNG encoding.
//!
//! Two adapters live here because PNG and APNG are different *destinations* even though
//! they share a container:
//!
//! * [`PngEncoder`] writes a single image. The `png` crate produces a valid PNG at the
//!   source precision ([`png_io::write`]) and **OxiPNG** then re-optimises those bytes
//!   losslessly. When [`PngParams::palette`] is set, **libimagequant** runs first as an
//!   explicitly lossy step and the result is written as an indexed PNG.
//! * [`ApngEncoder`] writes an animation through [`png_io::write_animated`].
//!
//! # OxiPNG is never applied to APNG
//!
//! OxiPNG 10 optimises a single still image: it rewrites `IHDR`/`IDAT` and drops the
//! `acTL`/`fcTL`/`fdAT` chunks that carry the animation, so running it over an APNG stream
//! would silently turn a 4-frame animation into a still. [`ApngEncoder`] therefore does not
//! call it, says so in [`Encoded::notes`], and rejects the parameters that only OxiPNG can
//! honour (Zopfli deflate, the OxiPNG filter heuristics, palette quantisation) instead of
//! pretending they were applied.
//!
//! # Single-frame APNG
//!
//! [`ApngEncoder`] accepts a one-frame sequence and writes a genuine one-frame animation
//! (`acTL` with `num_frames = 1` plus one `fcTL`). That is a deliberate choice — the caller
//! asked for the APNG destination — and it is recorded in the notes. It is *not* a way to
//! smuggle a still through the animated encoder: the bytes really are an animation, and a
//! caller who wants a plain PNG must select [`PngEncoder`].
//!
//! # Interlacing
//!
//! Adam7 interlacing is produced by **OxiPNG**, not by the `png` crate: `png` 0.18.1's
//! encoder writes the interlace flag into `IHDR` (`encoder.rs`, `data[12] =
//! info.interlaced as u8`) without interlacing the image data, which yields a stream no
//! decoder can read. [`PngEncoder`] therefore always writes a progressive intermediate and
//! lets OxiPNG do the real Adam7 conversion. [`ApngEncoder`] has no OxiPNG stage, so it
//! **rejects** `interlace = true` with the named constraint instead of emitting a broken
//! file.
//!
//! # Lossless vs lossy
//!
//! Without `palette`, this path is sample-lossless by construction: the `png` crate stores
//! the samples verbatim and OxiPNG only changes the *representation*. With `palette`, the
//! output is **lossy** — libimagequant maps every pixel onto at most `max_colors` entries —
//! and the notes say so in those words. Quality 100 in the quantiser is still lossy.
//!
//! # RGB under fully transparent pixels
//!
//! [`TransparentPixelPolicy::Preserve`] is honoured by leaving OxiPNG's `optimize_alpha`
//! off, which is the option that permits altering colour samples where alpha is zero. No
//! other stage of this path touches hidden RGB, so `Preserve` is a real guarantee here and
//! `hidden_rgb_under_alpha_zero_survives_oxipng` verifies it numerically against the
//! fixture corpus. Palette quantisation is the one exception, and it is reported.

use crate::api::{
    check_cancel, incompatible, out_of_range, wrong_params, EncodeInput, Encoded, Encoder,
};
use crate::context::CodecContext;
use crate::pixels;
use crate::png_io::{self, ApngFrame, PngWriteOptions};
use do_raster::{Raster, Samples};
use do_types::capability::{EngineInfo, EngineKind, MetadataKind, PixelModel, SamplePrecision};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::params::{
    ApngParams, EncodeParams, PaletteQuantization, PngDeflate, PngFilter, PngParams,
    TransparentPixelPolicy,
};
use oxipng::{Deflater, FilterStrategy, IndexSet, Options, RowFilter, StripChunks};
use std::num::NonZeroU64;

pub use crate::decode_png::{PNG_CRATE_LICENSE, PNG_CRATE_VERSION};

/// Version of the `oxipng` crate this adapter is built against (checked against the
/// workspace's exact pin by `engine_versions_match_the_workspace_pins`).
pub const OXIPNG_VERSION: &str = "10.2.1";
/// SPDX expression for OxiPNG as vendored.
pub const OXIPNG_LICENSE: &str = "MIT";
/// Version of the `imagequant` crate this adapter is built against.
pub const IMAGEQUANT_VERSION: &str = "4.4.1";
/// SPDX expression for libimagequant as vendored (the GPL option; see ADR 0002).
pub const IMAGEQUANT_LICENSE: &str = "GPL-3.0-or-later";

/// Still-PNG encoder: `png` crate write → OxiPNG optimise, with an optional
/// libimagequant palette step.
#[derive(Debug, Clone)]
pub struct PngEncoder {
    context: CodecContext,
}

/// APNG encoder built on [`png_io::write_animated`].
#[derive(Debug, Clone)]
pub struct ApngEncoder {
    context: CodecContext,
}

impl PngEncoder {
    /// Build an encoder bound to an installation.
    pub fn new(ctx: &CodecContext) -> Self {
        Self {
            context: ctx.clone(),
        }
    }
    /// The context this encoder was built from.
    pub fn context(&self) -> &CodecContext {
        &self.context
    }
}

impl ApngEncoder {
    /// Build an encoder bound to an installation.
    pub fn new(ctx: &CodecContext) -> Self {
        Self {
            context: ctx.clone(),
        }
    }
    /// The context this encoder was built from.
    pub fn context(&self) -> &CodecContext {
        &self.context
    }
}

// ---------------------------------------------------------------------------------------
// Shared parameter handling
// ---------------------------------------------------------------------------------------

/// Reject parameter values the engines cannot accept, before any work is done.
fn validate_png_params(p: &PngParams) -> DoResult<()> {
    if p.level > 6 {
        return Err(out_of_range("level", p.level, "0..=6 (OxiPNG presets)"));
    }
    match &p.deflate {
        PngDeflate::Libdeflate { compression } => {
            if !(1..=12).contains(compression) {
                return Err(out_of_range("deflate.compression", compression, "1..=12"));
            }
        }
        PngDeflate::Zopfli { iterations } => {
            if *iterations == 0 {
                return Err(out_of_range(
                    "deflate.iterations",
                    iterations,
                    "1..=255 (Zopfli iteration count must be non-zero)",
                ));
            }
        }
    }
    if let Some(d) = p.bit_depth {
        if d != 8 && d != 16 {
            return Err(out_of_range(
                "bit_depth",
                d,
                "8 or 16 (PNG truecolour/grayscale sample depths this build writes)",
            ));
        }
    }
    if let Some(q) = &p.palette {
        validate_palette(q)?;
    }
    Ok(())
}

fn validate_palette(q: &PaletteQuantization) -> DoResult<()> {
    if !(2..=256).contains(&q.max_colors) {
        return Err(out_of_range("palette.max_colors", q.max_colors, "2..=256"));
    }
    if q.quality_min > 100 || q.quality_max > 100 {
        return Err(out_of_range(
            "palette.quality_min/quality_max",
            format!("{}/{}", q.quality_min, q.quality_max),
            "0..=100",
        ));
    }
    if q.quality_min > q.quality_max {
        return Err(incompatible(format!(
            "palette.quality_min ({}) is above palette.quality_max ({})",
            q.quality_min, q.quality_max
        ))
        .with_suggestion("libimagequant takes a (minimum, target) pair; swap the values"));
    }
    if !(1..=10).contains(&q.speed) {
        return Err(out_of_range(
            "palette.speed",
            q.speed,
            "1..=10 (1 slowest/best, 10 fastest)",
        ));
    }
    if !(0.0..=1.0).contains(&q.dithering) {
        return Err(out_of_range("palette.dithering", q.dithering, "0.0..=1.0"));
    }
    if q.posterize_bits > 4 {
        return Err(out_of_range(
            "palette.posterize_bits",
            q.posterize_bits,
            "0..=4 (libimagequant set_min_posterization)",
        ));
    }
    Ok(())
}

/// Apply an explicit output precision request.
///
/// * `Some(8)` on 16-bit samples is a **lossy** reduction and is recorded as such.
/// * `Some(16)` on 8-bit samples multiplies by 257, which is the exact PNG up-scaling and
///   is perfectly reversible.
fn apply_bit_depth(r: &Raster, want: Option<u8>, notes: &mut Vec<String>) -> DoResult<Raster> {
    if matches!(r.samples, Samples::F32(_)) {
        return Err(DoError::new(
            ErrorCode::UnsupportedByFormat,
            "PNG has no floating-point sample format",
        )
        .with_suggestion("Choose JPEG XL, TIFF or OpenEXR to keep float samples"));
    }
    match (want, &r.samples) {
        (None, _) => Ok(r.clone()),
        (Some(8), Samples::U8(_)) => {
            notes.push("bit_depth=8 requested; the source is already 8-bit".to_string());
            Ok(r.clone())
        }
        (Some(8), Samples::U16(_)) => {
            notes.push(
                "bit_depth=8 requested: 16-bit samples were reduced to 8-bit by rounding. \
                 This is a LOSSY precision change, not a representation reduction."
                    .to_string(),
            );
            Ok(r.quantize_u8())
        }
        (Some(16), Samples::U16(_)) => {
            notes.push("bit_depth=16 requested; the source is already 16-bit".to_string());
            Ok(r.clone())
        }
        (Some(16), Samples::U8(v)) => {
            notes.push(
                "bit_depth=16 requested: 8-bit samples were expanded to 16-bit by the exact \
                 PNG scaling (v * 257), which is fully reversible"
                    .to_string(),
            );
            let widened: Vec<u16> = v.iter().map(|&x| x as u16 * 257).collect();
            let mut out = r.clone();
            out.samples = Samples::U16(widened);
            out.source_precision = SamplePrecision::Int16;
            Ok(out)
        }
        (Some(d), _) => Err(out_of_range("bit_depth", d, "8 or 16")),
    }
}

/// Build the `png` crate write options, embedding the metadata the container can carry.
///
/// `strip` drops every ancillary block; the caller records the refusal.
fn write_options(
    input: &EncodeInput,
    r: &Raster,
    interlace: bool,
    compression: png::Compression,
    filter: png::Filter,
    strip: bool,
) -> PngWriteOptions {
    let md = input.metadata;
    PngWriteOptions {
        interlace,
        compression,
        filter,
        density: input.density,
        icc: if strip { None } else { md.icc.clone() },
        exif: if strip { None } else { md.exif.clone() },
        cicp: if strip { None } else { r.color.cicp },
        text: if strip {
            Vec::new()
        } else {
            md.native_text.clone()
        },
        xmp: if strip { None } else { md.xmp.clone() },
        palette: None,
    }
}

/// Report which metadata kinds actually survived into the finished container, and why the
/// rest did not. Reading the real output means a stripping optimiser can never leave a
/// false "embedded" claim behind.
fn report_metadata(out: &mut Encoded, input: &EncodeInput, bytes: &[u8], strip: bool) {
    let md = input.metadata;
    let header = png_io::read_header(bytes, &do_types::capability::ResourceLimits::default()).ok();
    let present = |kind: MetadataKind| -> bool {
        let Some(h) = &header else { return false };
        match kind {
            MetadataKind::Icc => h.icc.is_some(),
            MetadataKind::Exif => h.exif.is_some(),
            MetadataKind::Xmp => h.text.iter().any(|(k, _)| k == "XML:com.adobe.xmp"),
            MetadataKind::NativeText => h.text.iter().any(|(k, _)| k != "XML:com.adobe.xmp"),
            MetadataKind::Cicp => h.cicp.is_some(),
            _ => false,
        }
    };
    let stripped_reason =
        "strip_safe_chunks removed every ancillary chunk that does not affect display";
    for (kind, wanted) in [
        (MetadataKind::Icc, md.icc.is_some()),
        (MetadataKind::Exif, md.exif.is_some()),
        (MetadataKind::Xmp, md.xmp.is_some()),
        (MetadataKind::NativeText, !md.native_text.is_empty()),
    ] {
        if !wanted {
            continue;
        }
        if present(kind) {
            out.wrote(kind);
        } else if strip {
            out.refused(kind, stripped_reason);
        } else {
            out.refused(
                kind,
                "the chunk was requested but is not present in the finished PNG",
            );
        }
    }
    if md.iptc.is_some() {
        out.refused(
            MetadataKind::Iptc,
            "PNG has no standard IPTC-IIM chunk; carry IPTC inside the XMP packet instead",
        );
    }
    if present(MetadataKind::Cicp) {
        out.wrote(MetadataKind::Cicp);
    }
}

// ---------------------------------------------------------------------------------------
// OxiPNG
// ---------------------------------------------------------------------------------------

fn row_filter(f: PngFilter) -> Option<RowFilter> {
    Some(match f {
        PngFilter::None => RowFilter::None,
        PngFilter::Sub => RowFilter::Sub,
        PngFilter::Up => RowFilter::Up,
        PngFilter::Average => RowFilter::Average,
        PngFilter::Paeth => RowFilter::Paeth,
        _ => return None,
    })
}

/// Map one [`PngFilter`] onto an OxiPNG [`FilterStrategy`].
///
/// `brute` carries the `num_lines`/`level` the chosen preset already uses, exactly as the
/// OxiPNG CLI does when `--filters` overrides a preset; the CLI's own fallback is
/// `num_lines = 3, level = 1`.
fn filter_strategy(f: PngFilter, brute: (usize, u8)) -> FilterStrategy {
    match f {
        PngFilter::MinSum => FilterStrategy::MinSum,
        PngFilter::Entropy => FilterStrategy::Entropy,
        PngFilter::Bigrams => FilterStrategy::Bigrams,
        PngFilter::BigEnt => FilterStrategy::BigEnt,
        PngFilter::Brute => FilterStrategy::Brute {
            num_lines: brute.0,
            level: brute.1,
        },
        basic => FilterStrategy::Basic(
            row_filter(basic).expect("every non-heuristic PngFilter maps to a RowFilter"),
        ),
    }
}

/// Build OxiPNG options from [`PngParams`].
fn oxipng_options(p: &PngParams) -> DoResult<Options> {
    let mut o = Options::from_preset(p.level);

    // Preserve the preset's Brute tuning if it has one, else use the CLI defaults.
    let brute = o
        .filters
        .iter()
        .find_map(|f| match f {
            FilterStrategy::Brute { num_lines, level } => Some((*num_lines, *level)),
            _ => None,
        })
        .unwrap_or((3, 1));

    if !p.filters.is_empty() {
        let mut set: IndexSet<FilterStrategy> = IndexSet::new();
        for f in &p.filters {
            set.insert(filter_strategy(*f, brute));
        }
        o.filters = set;
    }

    o.deflater = match &p.deflate {
        PngDeflate::Libdeflate { compression } => Deflater::Libdeflater {
            compression: *compression,
        },
        PngDeflate::Zopfli { iterations } => {
            let n = NonZeroU64::new(*iterations as u64)
                .ok_or_else(|| out_of_range("deflate.iterations", iterations, "1..=255"))?;
            Deflater::Zopfli(oxipng::ZopfliOptions {
                iteration_count: n,
                ..Default::default()
            })
        }
    };

    o.interlace = Some(p.interlace);

    // The one option that lets the optimiser rewrite colour samples where alpha is zero.
    o.optimize_alpha = matches!(p.transparent_pixels, TransparentPixelPolicy::AllowAlter);

    // "Representation reduction" is OxiPNG's set of lossless re-encodings.
    o.bit_depth_reduction = p.reduce_representation;
    o.color_type_reduction = p.reduce_representation;
    o.palette_reduction = p.reduce_representation;
    o.grayscale_reduction = p.reduce_representation;

    // `scale_16` is OxiPNG's *lossy* 16→8 rescale. Precision changes are this adapter's
    // decision (`bit_depth`), never a side effect of the optimiser.
    o.scale_16 = false;

    o.strip = if p.strip_safe_chunks {
        StripChunks::Safe
    } else {
        StripChunks::None
    };

    Ok(o)
}

fn map_oxipng_err(e: oxipng::PngError) -> DoError {
    use oxipng::PngError as E;
    let code = match &e {
        E::NotPNG | E::InvalidData | E::TruncatedData | E::CRCMismatch(_) => {
            ErrorCode::MalformedInput
        }
        E::InvalidDepthForType(..) => ErrorCode::UnsupportedVariant,
        _ => ErrorCode::Internal,
    };
    DoError::new(code, format!("OxiPNG: {e}"))
}

// ---------------------------------------------------------------------------------------
// libimagequant palette path
// ---------------------------------------------------------------------------------------

/// Quantised palette output: 8-bit indices plus PLTE and (optionally) tRNS bytes.
struct Quantized {
    indices: Vec<u8>,
    plte: Vec<u8>,
    trns: Option<Vec<u8>>,
    colors: usize,
    /// Quality libimagequant reports for the result, 0–100, or `None` if it did not
    /// produce one. Never invented.
    quality: Option<u8>,
}

/// Run libimagequant over an 8-bit RGBA view of `r`.
///
/// Every [`PaletteQuantization`] field maps to a real libimagequant call:
/// `max_colors` → `Attributes::set_max_colors`, `quality_min`/`quality_max` →
/// `set_quality`, `speed` → `set_speed`, `posterize_bits` → `set_min_posterization`,
/// `last_index_transparent` → `set_last_index_transparent`, `dithering` →
/// `QuantizationResult::set_dithering_level`.
fn quantize(r: &Raster, q: &PaletteQuantization) -> DoResult<Quantized> {
    let rgba8 = pixels::to_rgba8(r)?;
    let pixels_rgba: Vec<imagequant::RGBA> = rgba8
        .chunks_exact(4)
        .map(|c| imagequant::RGBA {
            r: c[0],
            g: c[1],
            b: c[2],
            a: c[3],
        })
        .collect();

    let liq_err = |what: &str, e: imagequant::Error| {
        DoError::new(
            ErrorCode::IncompatibleParameters,
            format!("libimagequant {what}: {e}"),
        )
    };

    let mut attr = imagequant::new();
    attr.set_max_colors(q.max_colors as u32)
        .map_err(|e| liq_err("set_max_colors", e))?;
    attr.set_quality(q.quality_min, q.quality_max)
        .map_err(|e| liq_err("set_quality", e))?;
    attr.set_speed(q.speed as i32)
        .map_err(|e| liq_err("set_speed", e))?;
    attr.set_min_posterization(q.posterize_bits)
        .map_err(|e| liq_err("set_min_posterization", e))?;
    attr.set_last_index_transparent(q.last_index_transparent);

    let mut img = attr
        .new_image_borrowed(&pixels_rgba, r.width as usize, r.height as usize, 0.0)
        .map_err(|e| liq_err("new_image", e))?;
    let mut res = attr.quantize(&mut img).map_err(|e| {
        DoError::new(
            ErrorCode::IncompatibleParameters,
            format!("libimagequant could not reach the requested quality: {e}"),
        )
        .with_suggestion(
            "Lower palette.quality_min, raise palette.max_colors, or clear the palette option \
             to keep truecolour output",
        )
    })?;
    res.set_dithering_level(q.dithering)
        .map_err(|e| liq_err("set_dithering_level", e))?;

    let quality = res.quantization_quality();
    let (palette, indices) = res.remapped(&mut img).map_err(|e| liq_err("remap", e))?;

    let mut plte = Vec::with_capacity(palette.len() * 3);
    let mut trns = Vec::with_capacity(palette.len());
    for c in &palette {
        plte.push(c.r);
        plte.push(c.g);
        plte.push(c.b);
        trns.push(c.a);
    }
    // tRNS is only written when at least one entry is not fully opaque.
    let needs_trns = trns.iter().any(|&a| a != 255);
    Ok(Quantized {
        indices,
        colors: palette.len(),
        plte,
        trns: needs_trns.then_some(trns),
        quality,
    })
}

// ---------------------------------------------------------------------------------------
// PngEncoder
// ---------------------------------------------------------------------------------------

impl Encoder for PngEncoder {
    fn probe(&self) -> EngineInfo {
        EngineInfo {
            id: EngineId::Oxipng,
            name: "OxiPNG".to_string(),
            version: OXIPNG_VERSION.to_string(),
            kind: EngineKind::InProcess,
            license: OXIPNG_LICENSE.to_string(),
            available: true,
            unavailable_reason: None,
            path: None,
        }
    }

    fn encode(
        &self,
        input: &EncodeInput,
        params: &EncodeParams,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Encoded> {
        let EncodeParams::Png(p) = params else {
            return Err(wrong_params(Format::Png));
        };
        check_cancel(cancel)?;
        validate_png_params(p)?;

        let frames = input.sequence.frames.len();
        if frames != 1 {
            return Err(incompatible(format!(
                "PNG stores a single image but {frames} frames/pages were supplied"
            ))
            .with_suggestion(
                "Choose APNG to keep the animation, export separate PNG files, or select one \
                 frame index",
            ));
        }
        let src = input.single()?;
        let mut notes = Vec::new();
        let mut engines: Vec<(EngineId, String)> = Vec::new();

        let prepared = apply_bit_depth(src, p.bit_depth, &mut notes)?;

        // --- stage 1: a valid PNG at the chosen precision ---------------------------
        let mut opts = write_options(
            input,
            &prepared,
            // Always progressive here: `png` 0.18.1 sets the IHDR interlace flag without
            // interlacing the data, so Adam7 is left to OxiPNG (see the module docs).
            false,
            // OxiPNG re-deflates in stage 2, so the intermediate uses the fast setting.
            png::Compression::Fast,
            png::Filter::Adaptive,
            p.strip_safe_chunks,
        );

        let mut quant_note: Option<String> = None;
        let to_write = if let Some(q) = &p.palette {
            check_cancel(cancel)?;
            if matches!(prepared.samples, Samples::U16(_)) {
                notes.push(
                    "palette quantisation works on 8-bit RGBA: the 16-bit samples were reduced \
                     to 8 bits before quantising (an additional LOSSY step)"
                        .to_string(),
                );
            }
            let quantized = quantize(&prepared, q)?;
            engines.push((EngineId::Imagequant, IMAGEQUANT_VERSION.to_string()));
            quant_note = Some(format!(
                "LOSSY: libimagequant mapped the image onto {} palette entries \
                 (max_colors={}, quality={}..{}, speed={}, dithering={}, \
                 min_posterization={}, last_index_transparent={}){}. This output is NOT \
                 sample-lossless.",
                quantized.colors,
                q.max_colors,
                q.quality_min,
                q.quality_max,
                q.speed,
                q.dithering,
                q.posterize_bits,
                q.last_index_transparent,
                match quantized.quality {
                    Some(v) => format!("; libimagequant reports quality {v}/100"),
                    None => String::new(),
                }
            ));
            if matches!(p.transparent_pixels, TransparentPixelPolicy::Preserve) {
                notes.push(
                    "TransparentPixelPolicy::Preserve constrains the OxiPNG stage only; \
                     palette quantisation replaces the colour of every pixel, including RGB \
                     under fully transparent pixels"
                        .to_string(),
                );
            }
            opts.palette = Some((quantized.plte.clone(), quantized.trns.clone()));
            pixels::raster_u8(
                prepared.width,
                prepared.height,
                1,
                quantized.indices,
                prepared.color.clone(),
            )?
        } else {
            prepared.clone()
        };

        let raw = png_io::write(&to_write, &opts)?;
        engines.push((EngineId::PngCrate, PNG_CRATE_VERSION.to_string()));

        // --- stage 2: lossless OxiPNG optimisation ----------------------------------
        check_cancel(cancel)?;
        let ox = oxipng_options(p)?;
        let (bytes, optimised) = match oxipng::optimize_from_memory(&raw, &ox) {
            Ok(v) => (v, true),
            Err(e @ oxipng::PngError::ChunkPreventsChanges(_))
            | Err(e @ oxipng::PngError::C2PAMetadataPreventsChanges) => {
                notes.push(format!(
                    "OxiPNG declined to optimise this image ({e}); the unoptimised but valid \
                     PNG produced by the png crate is returned unchanged"
                ));
                (raw, false)
            }
            Err(e) => return Err(map_oxipng_err(e)),
        };
        if optimised {
            engines.push((EngineId::Oxipng, OXIPNG_VERSION.to_string()));
        }

        let mut out = Encoded {
            bytes,
            engines,
            notes: Vec::new(),
            embedded: Vec::new(),
            not_embedded: Vec::new(),
        };

        // --- honest reporting --------------------------------------------------------
        if let Some(n) = quant_note {
            out.note(n);
        } else {
            out.note(
                "sample-lossless: the png crate stored the samples verbatim and OxiPNG only \
                 changed the representation",
            );
        }
        for n in notes {
            out.note(n);
        }
        out.note(format!(
            "OxiPNG level {} with {} filter strateg{}, {}, interlace={}, \
             representation reduction {}, strip={}",
            p.level,
            ox.filters.len(),
            if ox.filters.len() == 1 { "y" } else { "ies" },
            match &p.deflate {
                PngDeflate::Libdeflate { compression } => format!("libdeflate level {compression}"),
                PngDeflate::Zopfli { iterations } => format!("Zopfli {iterations} iterations"),
            },
            p.interlace,
            if p.reduce_representation { "on" } else { "off" },
            if p.strip_safe_chunks { "safe" } else { "none" },
        ));
        if p.interlace {
            out.note(
                "Adam7 interlacing was produced by OxiPNG: the png crate's encoder writes the                  IHDR interlace flag without interlacing the data",
            );
        }
        out.note(match p.transparent_pixels {
            TransparentPixelPolicy::Preserve => {
                "TransparentPixelPolicy::Preserve: OxiPNG's optimize_alpha is off, so RGB under \
                 fully transparent pixels is unchanged"
            }
            TransparentPixelPolicy::AllowAlter => {
                "TransparentPixelPolicy::AllowAlter: OxiPNG's optimize_alpha is on and may \
                 rewrite RGB under fully transparent pixels (appearance-preserving, not \
                 sample-preserving)"
            }
        });
        if let Some(o) = input.orientation {
            if o.0 != 1 {
                out.note(format!(
                    "PNG has no orientation tag of its own; orientation {} was not written into \
                     the container (it belongs in the eXIf block)",
                    o.0
                ));
            }
        }
        let finished = out.bytes.clone();
        report_metadata(&mut out, input, &finished, p.strip_safe_chunks);
        Ok(out)
    }
}

// ---------------------------------------------------------------------------------------
// ApngEncoder
// ---------------------------------------------------------------------------------------

/// Map a libdeflate level onto the `png` crate's own compression setting.
///
/// The `png` crate exposes a coarse enum rather than a numeric level; this is the
/// documented bucketing used for APNG, where OxiPNG cannot run.
fn png_crate_compression(level: u8) -> png::Compression {
    match level {
        0..=4 => png::Compression::Fast,
        5..=8 => png::Compression::Balanced,
        _ => png::Compression::High,
    }
}

impl Encoder for ApngEncoder {
    fn probe(&self) -> EngineInfo {
        EngineInfo {
            id: EngineId::PngCrate,
            name: "png (image-rs), animated encoder".to_string(),
            version: PNG_CRATE_VERSION.to_string(),
            kind: EngineKind::InProcess,
            license: PNG_CRATE_LICENSE.to_string(),
            available: true,
            unavailable_reason: None,
            path: None,
        }
    }

    fn encode(
        &self,
        input: &EncodeInput,
        params: &EncodeParams,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Encoded> {
        let EncodeParams::Apng(p) = params else {
            return Err(wrong_params(Format::Apng));
        };
        check_cancel(cancel)?;
        validate_png_params(&p.png)?;
        let a: &ApngParams = p;

        if input.sequence.frames.is_empty() {
            return Err(incompatible("APNG output needs at least one frame"));
        }

        // Parameters only OxiPNG can honour are rejected, not quietly dropped.
        if let PngDeflate::Zopfli { .. } = a.png.deflate {
            return Err(incompatible(
                "Zopfli deflate is only reachable through OxiPNG, and OxiPNG cannot be applied \
                 to an APNG stream without dropping its acTL/fcTL/fdAT animation chunks",
            )
            .with_suggestion(
                "Use PngDeflate::Libdeflate for APNG, or export a still PNG to use Zopfli",
            ));
        }
        if a.png.interlace {
            return Err(DoError::new(
                ErrorCode::UnsupportedByEngine,
                "interlaced APNG cannot be produced in this build: the png crate (0.18.1)                  writes the IHDR interlace flag without interlacing the image data, and OxiPNG                  - which does perform a correct Adam7 conversion - cannot run on an APNG                  stream without dropping its animation chunks",
            )
            .with_suggestion(
                "Leave interlace off for APNG, or export a still PNG if interlacing is required",
            ));
        }
        if a.png.palette.is_some() {
            return Err(incompatible(
                "indexed APNG output is not implemented: every frame would have to share one \
                 palette, which needs a whole-animation quantiser this build does not have",
            )
            .with_suggestion("Export GIF for palette animation, or clear the palette option"));
        }
        let filter =
            match a.png.filters.as_slice() {
                [] => png::Filter::Adaptive,
                [one] => match row_filter(*one) {
                    Some(RowFilter::None) => png::Filter::NoFilter,
                    Some(RowFilter::Sub) => png::Filter::Sub,
                    Some(RowFilter::Up) => png::Filter::Up,
                    Some(RowFilter::Average) => png::Filter::Avg,
                    Some(RowFilter::Paeth) => png::Filter::Paeth,
                    None => return Err(incompatible(format!(
                        "{one:?} is an OxiPNG filter heuristic, and OxiPNG cannot run on an APNG \
                         stream; the png crate writer accepts a single row filter"
                    ))
                    .with_suggestion(
                        "Choose one of None/Sub/Up/Average/Paeth, or leave filters empty for the \
                         png crate's adaptive filter",
                    )),
                },
                many => {
                    return Err(incompatible(format!(
                        "{} filters were requested; the png crate's animated writer takes one row \
                     filter (or its adaptive mode) and OxiPNG's multi-strategy search cannot run \
                     on an APNG stream",
                        many.len()
                    ))
                    .with_suggestion("Supply at most one filter, or leave the list empty"))
                }
            };

        let compression = match a.png.deflate {
            PngDeflate::Libdeflate { compression } => png_crate_compression(compression),
            PngDeflate::Zopfli { .. } => unreachable!("rejected above"),
        };

        let mut notes = Vec::new();
        // Precision is normalised once for the whole animation.
        let prepared: Vec<Raster> = {
            let mut v = Vec::with_capacity(input.sequence.frames.len());
            let mut depth_notes = Vec::new();
            for f in &input.sequence.frames {
                v.push(apply_bit_depth(f, a.png.bit_depth, &mut depth_notes)?);
            }
            // The same note would repeat once per frame; report it once.
            depth_notes.dedup();
            notes.extend(depth_notes);
            v
        };

        let canvas_w = if input.sequence.canvas_width > 0 {
            input.sequence.canvas_width
        } else {
            prepared[0].width
        };
        let canvas_h = if input.sequence.canvas_height > 0 {
            input.sequence.canvas_height
        } else {
            prepared[0].height
        };

        let mut untimed = 0usize;
        let frames: Vec<ApngFrame<'_>> = prepared
            .iter()
            .map(|r| match &r.timing {
                Some(t) => ApngFrame {
                    raster: r,
                    x: t.x,
                    y: t.y,
                    duration_ms: t.duration_ms,
                    disposal: t.disposal.clone(),
                    blend: t.blend.clone(),
                },
                None => {
                    untimed += 1;
                    ApngFrame {
                        raster: r,
                        x: 0,
                        y: 0,
                        // APNG delay 0/den means "show as fast as the viewer can"; it is a
                        // real spec value, not an invented duration.
                        duration_ms: 0.0,
                        disposal: "none".to_string(),
                        blend: "source".to_string(),
                    }
                }
            })
            .collect();
        if untimed > 0 {
            notes.push(format!(
                "{untimed} frame(s) carried no timing; they were written with the APNG delay 0 \
                 (\"as fast as possible\"), disposal=none and blend=source. No duration was \
                 invented."
            ));
        }
        if frames.len() == 1 {
            notes.push(
                "a single frame was supplied: the output is a genuine one-frame APNG (acTL with \
                 num_frames=1). Select the PNG destination for a still image."
                    .to_string(),
            );
        }
        if input.sequence.is_animation && input.sequence.loop_count != a.loop_count {
            notes.push(format!(
                "the source loops {} time(s) but ApngParams::loop_count = {} was requested; the \
                 parameter wins",
                input.sequence.loop_count, a.loop_count
            ));
        }

        check_cancel(cancel)?;
        let opts = write_options(
            input,
            &prepared[0],
            false,
            compression,
            filter,
            a.png.strip_safe_chunks,
        );
        let bytes = png_io::write_animated(
            canvas_w,
            canvas_h,
            &frames,
            a.loop_count,
            a.separate_default_image,
            &opts,
        )?;

        let mut out = Encoded::new(bytes, EngineId::PngCrate, PNG_CRATE_VERSION);
        out.note(format!(
            "APNG: {} frame(s) on a {canvas_w}x{canvas_h} canvas, loop_count={}, \
             separate_default_image={}, per-frame delay/disposal/blend preserved exactly",
            frames.len(),
            a.loop_count,
            a.separate_default_image
        ));
        out.note(
            "OxiPNG is NOT applied to APNG output: it optimises a single still image and would \
             drop the acTL/fcTL/fdAT chunks, turning the animation into a still",
        );
        out.note(format!(
            "png crate compression={compression:?} (from deflate level), filter={filter:?}, \
             interlace={}",
            a.png.interlace
        ));
        if a.png.reduce_representation {
            out.note(
                "PngParams::reduce_representation was NOT applied: lossless bit-depth/colour-type \
                 reduction is an OxiPNG feature and OxiPNG cannot run on an APNG stream",
            );
        }
        if a.png.level != PngParams::default().level {
            out.note(format!(
                "PngParams::level ({}) was NOT applied: it selects an OxiPNG preset and OxiPNG \
                 cannot run on an APNG stream",
                a.png.level
            ));
        }
        out.note(match a.png.transparent_pixels {
            TransparentPixelPolicy::Preserve => {
                "TransparentPixelPolicy::Preserve: no optimiser runs on this path, so RGB under \
                 fully transparent pixels is written exactly as supplied"
            }
            TransparentPixelPolicy::AllowAlter => {
                "TransparentPixelPolicy::AllowAlter has no effect here: no optimiser runs on the \
                 APNG path, so hidden RGB is written unchanged"
            }
        });
        for n in notes {
            out.note(n);
        }
        let stripped = a.png.strip_safe_chunks;
        let finished = out.bytes.clone();
        report_metadata(&mut out, input, &finished, stripped);
        Ok(out)
    }
}

/// Pixel models this encoder can store directly (an indexed destination is produced by the
/// palette step, not accepted as input).
pub fn supported_models() -> Vec<PixelModel> {
    vec![
        PixelModel::Gray,
        PixelModel::GrayAlpha,
        PixelModel::Rgb,
        PixelModel::Rgba,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{never_cancel, MetadataBlobs};
    use crate::decode_png::PngDecoder;
    use crate::{Decoder, FrameSelection};
    use do_raster::{ColorInfo, FrameTiming, RasterSequence};
    use do_types::capability::ResourceLimits;
    use std::path::PathBuf;

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("fixtures")
            .join("generated")
            .join(name)
    }

    fn ctx() -> CodecContext {
        CodecContext::discover_or_empty()
    }

    fn decode_fixture(name: &str) -> Raster {
        PngDecoder::new(&ctx())
            .decode(
                &fixture(name),
                FrameSelection::All,
                &ResourceLimits::default(),
                &never_cancel(),
            )
            .unwrap()
            .first()
            .unwrap()
            .clone()
    }

    fn decode_bytes(bytes: &[u8]) -> Raster {
        PngDecoder::new(&ctx())
            .decode_bytes(
                bytes,
                FrameSelection::All,
                &ResourceLimits::default(),
                &never_cancel(),
            )
            .unwrap()
            .first()
            .unwrap()
            .clone()
    }

    fn seq(frames: Vec<Raster>) -> RasterSequence {
        let (w, h) = (frames[0].width, frames[0].height);
        RasterSequence {
            canvas_width: w,
            canvas_height: h,
            frames,
            is_animation: false,
            loop_count: 0,
        }
    }

    fn encode(r: &Raster, p: PngParams) -> Encoded {
        let s = seq(vec![r.clone()]);
        let md = MetadataBlobs::default();
        PngEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Png(p),
                &never_cancel(),
            )
            .unwrap()
    }

    #[test]
    fn engine_versions_match_the_workspace_pins() {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("Cargo.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        for (name, want) in [
            ("oxipng", OXIPNG_VERSION),
            ("imagequant", IMAGEQUANT_VERSION),
        ] {
            let line = text
                .lines()
                .find(|l| l.trim_start().starts_with(&format!("{name} = ")))
                .unwrap_or_else(|| panic!("no `{name} = ` pin in the workspace manifest"));
            assert!(
                line.contains(want),
                "{name}: pin `{line}` vs constant {want}"
            );
        }
    }

    #[test]
    fn probes_report_the_right_engines() {
        assert_eq!(PngEncoder::new(&ctx()).probe().id, EngineId::Oxipng);
        assert_eq!(ApngEncoder::new(&ctx()).probe().id, EngineId::PngCrate);
        assert!(PngEncoder::new(&ctx()).probe().available);
        assert!(supported_models().contains(&PixelModel::Rgba));
    }

    #[test]
    fn eight_bit_round_trip_is_sample_exact() {
        for name in [
            "gradient_gray8_256x32.png",
            "rgba_alpha_gradient_256.png",
            "odd_257x255_rgba.png",
            "text_screenshot_800x600.png",
        ] {
            let src = decode_fixture(name);
            let out = encode(&src, PngParams::default());
            let back = decode_bytes(&out.bytes);
            assert_eq!(
                back.compare_exact(&src).unwrap(),
                (0, 0.0),
                "{name} was not sample-exact"
            );
            assert!(out.notes.iter().any(|n| n.contains("sample-lossless")));
            assert!(out.engines.iter().any(|(e, _)| *e == EngineId::Oxipng));
        }
    }

    #[test]
    fn sixteen_bit_round_trip_is_sample_exact() {
        for name in ["gradient_gray16_1024x64.png", "gradient_rgb16_1024x64.png"] {
            let src = decode_fixture(name);
            assert!(matches!(src.samples, Samples::U16(_)));
            let out = encode(&src, PngParams::default());
            let back = decode_bytes(&out.bytes);
            assert_eq!(back.source_precision, SamplePrecision::Int16, "{name}");
            assert_eq!(back.compare_exact(&src).unwrap(), (0, 0.0), "{name}");
        }
    }

    #[test]
    fn hidden_rgb_under_alpha_zero_survives_oxipng() {
        let src = decode_fixture("rgba_hidden_rgb_under_alpha0_128.png");
        // Preserve is the default, and it must be a real guarantee at every level.
        for level in [0u8, 3, 6] {
            let out = encode(
                &src,
                PngParams {
                    level,
                    transparent_pixels: TransparentPixelPolicy::Preserve,
                    ..Default::default()
                },
            );
            let back = decode_bytes(&out.bytes);
            assert_eq!(
                back.compare_exact(&src).unwrap(),
                (0, 0.0),
                "level {level} altered samples under Preserve"
            );
            let Samples::U8(v) = &back.samples else {
                panic!()
            };
            let px = |x: usize, y: usize| {
                let o = (y * back.width as usize + x) * 4;
                [v[o], v[o + 1], v[o + 2], v[o + 3]]
            };
            assert_eq!(px(35, 35), [200, 30, 90, 0], "hidden RGB was rewritten");
            assert_eq!(px(45, 45), [7, 250, 120, 0], "hidden RGB was rewritten");
            assert!(out
                .notes
                .iter()
                .any(|n| n.contains("optimize_alpha is off")));
        }
    }

    #[test]
    fn allow_alter_is_reported_as_appearance_only() {
        let src = decode_fixture("rgba_hidden_rgb_under_alpha0_128.png");
        let out = encode(
            &src,
            PngParams {
                level: 6,
                transparent_pixels: TransparentPixelPolicy::AllowAlter,
                ..Default::default()
            },
        );
        assert!(out.notes.iter().any(|n| n.contains("optimize_alpha is on")));
        // Alpha itself is never changed, whatever the policy.
        let back = decode_bytes(&out.bytes);
        let (Samples::U8(a), Samples::U8(b)) = (&src.samples, &back.samples) else {
            panic!()
        };
        for i in (3..a.len()).step_by(4) {
            assert_eq!(a[i], b[i], "alpha changed at sample {i}");
        }
    }

    #[test]
    fn palette_quantisation_is_labelled_lossy_and_honours_max_colors() {
        let src = decode_fixture("photo_synthetic_1024x768.png");
        let out = encode(
            &src,
            PngParams {
                palette: Some(PaletteQuantization {
                    max_colors: 32,
                    ..Default::default()
                }),
                // Keep the exact indexed representation so the palette can be counted.
                reduce_representation: false,
                ..Default::default()
            },
        );
        assert!(
            out.notes.iter().any(|n| n.contains("LOSSY")),
            "the palette path must be labelled lossy: {:?}",
            out.notes
        );
        assert!(!out.notes.iter().any(|n| n.starts_with("sample-lossless")));
        assert!(out.engines.iter().any(|(e, _)| *e == EngineId::Imagequant));

        let header = png_io::read_header(&out.bytes, &ResourceLimits::default()).unwrap();
        assert_eq!(header.color_type, png::ColorType::Indexed);
        let entries = header.palette.as_ref().unwrap().len() / 3;
        assert!(
            entries <= 32,
            "{entries} palette entries exceed max_colors=32"
        );
        // And the pixels really did change: this is not a mislabelled lossless path.
        let back = decode_bytes(&out.bytes);
        assert!(
            back.compare_exact(&src).unwrap().0 > 0,
            "quantisation to 32 colours must change samples"
        );
    }

    #[test]
    fn palette_max_colors_actually_changes_the_output() {
        let src = decode_fixture("photo_synthetic_1024x768.png");
        let mut sizes = Vec::new();
        for max in [4u16, 64, 256] {
            let out = encode(
                &src,
                PngParams {
                    palette: Some(PaletteQuantization {
                        max_colors: max,
                        ..Default::default()
                    }),
                    reduce_representation: false,
                    ..Default::default()
                },
            );
            let h = png_io::read_header(&out.bytes, &ResourceLimits::default()).unwrap();
            let entries = h.palette.as_ref().unwrap().len() / 3;
            assert!(entries <= max as usize);
            sizes.push(entries);
        }
        assert!(sizes[0] < sizes[1] && sizes[1] < sizes[2], "{sizes:?}");
    }

    #[test]
    fn palette_dithering_and_speed_change_the_output() {
        let src = decode_fixture("photo_synthetic_1024x768.png");
        let with = encode(
            &src,
            PngParams {
                palette: Some(PaletteQuantization {
                    max_colors: 16,
                    dithering: 1.0,
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        let without = encode(
            &src,
            PngParams {
                palette: Some(PaletteQuantization {
                    max_colors: 16,
                    dithering: 0.0,
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        assert!(
            with.bytes != without.bytes,
            "dithering must reach the engine"
        );
        let fast = encode(
            &src,
            PngParams {
                palette: Some(PaletteQuantization {
                    max_colors: 16,
                    speed: 10,
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        let slow = encode(
            &src,
            PngParams {
                palette: Some(PaletteQuantization {
                    max_colors: 16,
                    speed: 1,
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        assert!(fast.bytes != slow.bytes, "speed must reach the engine");
    }

    #[test]
    fn last_index_transparent_puts_transparency_last() {
        let src = decode_fixture("rgba_hidden_rgb_under_alpha0_128.png");
        let out = encode(
            &src,
            PngParams {
                palette: Some(PaletteQuantization {
                    max_colors: 16,
                    last_index_transparent: true,
                    ..Default::default()
                }),
                reduce_representation: false,
                ..Default::default()
            },
        );
        let h = png_io::read_header(&out.bytes, &ResourceLimits::default()).unwrap();
        let trns = h.trns.as_ref().expect("a transparent entry must exist");
        assert_eq!(
            *trns.last().unwrap(),
            0,
            "last_index_transparent must leave the final entry fully transparent: {trns:?}"
        );
    }

    #[test]
    fn every_advertised_still_parameter_changes_the_output() {
        let src = decode_fixture("text_screenshot_800x600.png");
        let base = encode(&src, PngParams::default());

        let interlaced = encode(
            &src,
            PngParams {
                interlace: true,
                ..Default::default()
            },
        );
        assert!(
            base.bytes != interlaced.bytes,
            "interlace did not change the output ({} vs {} bytes)",
            base.bytes.len(),
            interlaced.bytes.len()
        );
        let h = png_io::read_header(&interlaced.bytes, &ResourceLimits::default()).unwrap();
        assert!(
            h.interlaced,
            "OxiPNG must have produced a real Adam7 stream"
        );
        // A genuinely interlaced file still decodes to the identical samples.
        assert_eq!(
            decode_bytes(&interlaced.bytes).compare_exact(&src).unwrap(),
            (0, 0.0)
        );

        // Two explicit, different filter strategies must produce different bytes.
        let no_filter = encode(
            &src,
            PngParams {
                filters: vec![PngFilter::None],
                ..Default::default()
            },
        );
        let paeth = encode(
            &src,
            PngParams {
                filters: vec![PngFilter::Paeth],
                ..Default::default()
            },
        );
        assert!(
            no_filter.bytes != paeth.bytes,
            "filters did not reach OxiPNG (None {} bytes, Paeth {} bytes)",
            no_filter.bytes.len(),
            paeth.bytes.len()
        );
        let filtered = paeth;

        let deflated = encode(
            &src,
            PngParams {
                deflate: PngDeflate::Libdeflate { compression: 1 },
                ..Default::default()
            },
        );
        assert!(
            base.bytes != deflated.bytes,
            "deflate level did not change the output ({} vs {} bytes)",
            base.bytes.len(),
            deflated.bytes.len()
        );

        let zopfli = encode(
            &src,
            PngParams {
                deflate: PngDeflate::Zopfli { iterations: 1 },
                ..Default::default()
            },
        );
        assert!(
            base.bytes != zopfli.bytes,
            "zopfli did not change the output ({} vs {} bytes)",
            base.bytes.len(),
            zopfli.bytes.len()
        );
        assert!(zopfli.notes.iter().any(|n| n.contains("Zopfli")));

        // `level` selects an OxiPNG preset, i.e. the set of filter strategies searched (the
        // preset's deflate setting is always overridden by `deflate`). Two presets that
        // search different strategies can legitimately converge on identical bytes for an
        // easy image, so the parameter is proved to reach the engine by the options it
        // produces, and the encode is checked to stay lossless.
        let l0 = oxipng_options(&PngParams {
            level: 0,
            ..Default::default()
        })
        .unwrap();
        let l6 = oxipng_options(&PngParams {
            level: 6,
            ..Default::default()
        })
        .unwrap();
        assert_ne!(
            l0.filters, l6.filters,
            "level must change the filter search"
        );
        assert!(!l6.fast_evaluation && l0.fast_evaluation);
        let level0 = encode(
            &src,
            PngParams {
                level: 0,
                ..Default::default()
            },
        );

        let depth16 = encode(
            &src,
            PngParams {
                bit_depth: Some(16),
                // The optimiser would losslessly fold 16-bit back to 8-bit.
                reduce_representation: false,
                ..Default::default()
            },
        );
        let h = png_io::read_header(&depth16.bytes, &ResourceLimits::default()).unwrap();
        assert_eq!(h.bit_depth, png::BitDepth::Sixteen);
        assert!(depth16.notes.iter().any(|n| n.contains("bit_depth=16")));

        // Every one of these outputs is still sample-exact.
        for e in [&interlaced, &filtered, &deflated, &zopfli, &level0] {
            assert_eq!(
                decode_bytes(&e.bytes).compare_exact(&src).unwrap(),
                (0, 0.0)
            );
        }
    }

    #[test]
    fn explicit_bit_depth_reduction_is_recorded_as_lossy() {
        let src = decode_fixture("gradient_rgb16_1024x64.png");
        let out = encode(
            &src,
            PngParams {
                bit_depth: Some(8),
                ..Default::default()
            },
        );
        assert!(
            out.notes
                .iter()
                .any(|n| n.contains("LOSSY precision change")),
            "{:?}",
            out.notes
        );
        let back = decode_bytes(&out.bytes);
        assert_eq!(back.source_precision, SamplePrecision::Int8);
        // And the 16-bit up-scale is exactly reversible.
        let up = encode(
            &back,
            PngParams {
                bit_depth: Some(16),
                reduce_representation: false,
                ..Default::default()
            },
        );
        let up_back = decode_bytes(&up.bytes);
        assert_eq!(
            up_back.quantize_u8().compare_exact(&back).unwrap(),
            (0, 0.0)
        );
    }

    #[test]
    fn metadata_is_embedded_and_iptc_is_refused() {
        let src = decode_fixture("gradient_gray8_256x32.png");
        let md = MetadataBlobs {
            icc: Some(b"pretend-icc".to_vec()),
            exif: Some(b"II*\0\x08\0\0\0".to_vec()),
            xmp: Some(b"<x:xmpmeta/>".to_vec()),
            iptc: Some(b"\x1c\x02\x00".to_vec()),
            native_text: vec![("Author".into(), "tests".into())],
        };
        let s = seq(vec![src]);
        let out = PngEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Png(PngParams::default()),
                &never_cancel(),
            )
            .unwrap();
        assert!(out.embedded.contains(&MetadataKind::Icc));
        assert!(out.embedded.contains(&MetadataKind::Exif));
        assert!(out.embedded.contains(&MetadataKind::Xmp));
        assert!(out.embedded.contains(&MetadataKind::NativeText));
        assert!(out
            .not_embedded
            .iter()
            .any(|(k, why)| *k == MetadataKind::Iptc && why.contains("IPTC")));
    }

    #[test]
    fn strip_safe_chunks_reports_what_it_removed() {
        let src = decode_fixture("gradient_gray8_256x32.png");
        let md = MetadataBlobs {
            icc: Some(b"pretend-icc".to_vec()),
            exif: Some(b"II*\0\x08\0\0\0".to_vec()),
            ..Default::default()
        };
        let s = seq(vec![src]);
        let out = PngEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Png(PngParams {
                    strip_safe_chunks: true,
                    ..Default::default()
                }),
                &never_cancel(),
            )
            .unwrap();
        let h = png_io::read_header(&out.bytes, &ResourceLimits::default()).unwrap();
        assert!(h.icc.is_none() && h.exif.is_none());
        assert!(out.embedded.is_empty(), "{:?}", out.embedded);
        assert!(out
            .not_embedded
            .iter()
            .all(|(_, why)| why.contains("strip_safe_chunks")));
    }

    #[test]
    fn multi_frame_input_is_refused_with_an_apng_suggestion() {
        let r = decode_fixture("odd_1x1_rgb.png");
        let s = RasterSequence {
            canvas_width: r.width,
            canvas_height: r.height,
            frames: vec![r.clone(), r],
            is_animation: true,
            loop_count: 0,
        };
        let md = MetadataBlobs::default();
        let e = PngEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Png(PngParams::default()),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.suggestion.unwrap().contains("APNG"));
    }

    #[test]
    fn out_of_range_parameters_are_rejected_before_any_work() {
        let src = decode_fixture("odd_1x1_rgb.png");
        let s = seq(vec![src]);
        let md = MetadataBlobs::default();
        let enc = PngEncoder::new(&ctx());
        let bad = [
            PngParams {
                level: 9,
                ..Default::default()
            },
            PngParams {
                deflate: PngDeflate::Libdeflate { compression: 13 },
                ..Default::default()
            },
            PngParams {
                deflate: PngDeflate::Zopfli { iterations: 0 },
                ..Default::default()
            },
            PngParams {
                bit_depth: Some(12),
                ..Default::default()
            },
            PngParams {
                palette: Some(PaletteQuantization {
                    max_colors: 1,
                    ..Default::default()
                }),
                ..Default::default()
            },
            PngParams {
                palette: Some(PaletteQuantization {
                    speed: 0,
                    ..Default::default()
                }),
                ..Default::default()
            },
            PngParams {
                palette: Some(PaletteQuantization {
                    dithering: 2.0,
                    ..Default::default()
                }),
                ..Default::default()
            },
        ];
        for p in bad {
            let e = enc
                .encode(
                    &EncodeInput::new(&s, &md),
                    &EncodeParams::Png(p.clone()),
                    &never_cancel(),
                )
                .unwrap_err();
            assert_eq!(e.code, ErrorCode::ParameterOutOfRange, "{p:?}");
        }
        // quality_min above quality_max is a combination error, not a range error.
        let e = enc
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Png(PngParams {
                    palette: Some(PaletteQuantization {
                        quality_min: 90,
                        quality_max: 10,
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
    }

    #[test]
    fn wrong_params_variant_is_an_internal_error() {
        let src = decode_fixture("odd_1x1_rgb.png");
        let s = seq(vec![src]);
        let md = MetadataBlobs::default();
        let e = PngEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Gif(Default::default()),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Internal);
    }

    #[test]
    fn float_samples_are_refused_not_quantised() {
        let mut r = decode_fixture("odd_1x1_rgb.png").to_f32();
        r.source_precision = SamplePrecision::Float32;
        let s = seq(vec![r]);
        let md = MetadataBlobs::default();
        let e = PngEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Png(PngParams::default()),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedByFormat);
    }

    #[test]
    fn cancellation_is_honoured() {
        let src = decode_fixture("odd_1x1_rgb.png");
        let s = seq(vec![src]);
        let md = MetadataBlobs::default();
        let e = PngEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Png(PngParams::default()),
                &|| true,
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }

    // --- APNG -------------------------------------------------------------------------

    fn timed(r: &Raster, ms: f64, disposal: &str, blend: &str, x: u32, y: u32) -> Raster {
        let mut c = r.clone();
        c.timing = Some(FrameTiming {
            duration_ms: ms,
            disposal: disposal.to_string(),
            blend: blend.to_string(),
            x,
            y,
        });
        c
    }

    fn apng_encode(s: &RasterSequence, p: ApngParams) -> Encoded {
        let md = MetadataBlobs::default();
        ApngEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(s, &md),
                &EncodeParams::Apng(p),
                &never_cancel(),
            )
            .unwrap()
    }

    #[test]
    fn apng_timing_disposal_blend_and_rectangles_round_trip_exactly() {
        let base = pixels::raster_u8(4, 4, 4, vec![200; 64], ColorInfo::default()).unwrap();
        let small = pixels::raster_u8(
            2,
            1,
            4,
            vec![1, 2, 3, 255, 5, 6, 7, 255],
            ColorInfo::default(),
        )
        .unwrap();
        let s = RasterSequence {
            canvas_width: 4,
            canvas_height: 4,
            frames: vec![
                timed(&base, 40.0, "none", "source", 0, 0),
                timed(&small, 250.0, "background", "over", 2, 3),
                timed(&small, 33.0, "previous", "source", 0, 0),
            ],
            is_animation: true,
            loop_count: 0,
        };
        let out = apng_encode(
            &s,
            ApngParams {
                loop_count: 5,
                ..Default::default()
            },
        );
        let info = PngDecoder::new(&ctx())
            .inspect_bytes(&out.bytes, &ResourceLimits::default())
            .unwrap();
        assert_eq!(info.format, Format::Apng);
        assert_eq!(info.loop_count, Some(5));
        assert_eq!(info.frames.len(), 3);
        assert_eq!(
            info.frames
                .iter()
                .map(|f| f.duration_ms)
                .collect::<Vec<_>>(),
            vec![Some(40.0), Some(250.0), Some(33.0)]
        );
        assert_eq!(
            info.frames
                .iter()
                .map(|f| f.disposal.clone().unwrap())
                .collect::<Vec<_>>(),
            vec!["none", "background", "previous"]
        );
        assert_eq!(
            info.frames
                .iter()
                .map(|f| f.blend.clone().unwrap())
                .collect::<Vec<_>>(),
            vec!["source", "over", "source"]
        );
        assert_eq!(
            (
                info.frames[1].width,
                info.frames[1].height,
                info.frames[1].x,
                info.frames[1].y
            ),
            (2, 1, 2, 3)
        );
        assert!(out
            .notes
            .iter()
            .any(|n| n.contains("OxiPNG is NOT applied")));
        assert!(!out.engines.iter().any(|(e, _)| *e == EngineId::Oxipng));
    }

    #[test]
    fn apng_frame_samples_survive_exactly() {
        let a = decode_fixture("rgba_hidden_rgb_under_alpha0_128.png");
        let s = RasterSequence {
            canvas_width: a.width,
            canvas_height: a.height,
            frames: vec![
                timed(&a, 100.0, "none", "source", 0, 0),
                timed(&a, 100.0, "none", "source", 0, 0),
            ],
            is_animation: true,
            loop_count: 0,
        };
        let out = apng_encode(&s, ApngParams::default());
        let dec = PngDecoder::new(&ctx())
            .decode_bytes(
                &out.bytes,
                FrameSelection::All,
                &ResourceLimits::default(),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!(dec.sequence.frames.len(), 2);
        for f in &dec.sequence.frames {
            assert_eq!(f.compare_exact(&a).unwrap(), (0, 0.0));
        }
    }

    #[test]
    fn apng_accepts_a_single_frame_and_says_so() {
        let r = decode_fixture("odd_257x255_rgba.png");
        let s = seq(vec![timed(&r, 100.0, "none", "source", 0, 0)]);
        let out = apng_encode(&s, ApngParams::default());
        assert!(out.notes.iter().any(|n| n.contains("one-frame APNG")));
        let info = PngDecoder::new(&ctx())
            .inspect_bytes(&out.bytes, &ResourceLimits::default())
            .unwrap();
        assert_eq!(info.format, Format::Apng);
        assert!(info.is_animation);
        assert_eq!(info.frames.len(), 1);
    }

    #[test]
    fn apng_without_timing_uses_the_spec_zero_delay_and_reports_it() {
        let r = decode_fixture("odd_1x1_rgb.png");
        let s = seq(vec![r.clone(), r]);
        let out = apng_encode(&s, ApngParams::default());
        assert!(
            out.notes
                .iter()
                .any(|n| n.contains("No duration was invented")),
            "{:?}",
            out.notes
        );
        let info = PngDecoder::new(&ctx())
            .inspect_bytes(&out.bytes, &ResourceLimits::default())
            .unwrap();
        assert_eq!(info.frames[0].duration_ms, Some(0.0));
    }

    #[test]
    fn apng_separate_default_image_is_written_and_read_back() {
        let a = pixels::raster_u8(2, 2, 4, vec![10; 16], ColorInfo::default()).unwrap();
        let b = pixels::raster_u8(2, 2, 4, vec![20; 16], ColorInfo::default()).unwrap();
        let s = RasterSequence {
            canvas_width: 2,
            canvas_height: 2,
            frames: vec![
                timed(&a, 0.0, "none", "source", 0, 0),
                timed(&b, 100.0, "none", "source", 0, 0),
            ],
            is_animation: true,
            loop_count: 0,
        };
        let out = apng_encode(
            &s,
            ApngParams {
                separate_default_image: true,
                ..Default::default()
            },
        );
        let info = PngDecoder::new(&ctx())
            .inspect_bytes(&out.bytes, &ResourceLimits::default())
            .unwrap();
        assert!(info.variant.contains("default image outside the animation"));
        assert_eq!(info.frames.len(), 2);
    }

    #[test]
    fn apng_rejects_the_parameters_only_oxipng_could_honour() {
        let r = decode_fixture("odd_1x1_rgb.png");
        let s = seq(vec![timed(&r, 10.0, "none", "source", 0, 0)]);
        let md = MetadataBlobs::default();
        let enc = ApngEncoder::new(&ctx());
        for (p, needle) in [
            (
                ApngParams {
                    png: PngParams {
                        deflate: PngDeflate::Zopfli { iterations: 5 },
                        ..Default::default()
                    },
                    ..Default::default()
                },
                "Zopfli",
            ),
            (
                ApngParams {
                    png: PngParams {
                        filters: vec![PngFilter::Brute],
                        ..Default::default()
                    },
                    ..Default::default()
                },
                "heuristic",
            ),
            (
                ApngParams {
                    png: PngParams {
                        filters: vec![PngFilter::Sub, PngFilter::Up],
                        ..Default::default()
                    },
                    ..Default::default()
                },
                "one row filter",
            ),
            (
                ApngParams {
                    png: PngParams {
                        palette: Some(PaletteQuantization::default()),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                "share one palette",
            ),
        ] {
            let e = enc
                .encode(
                    &EncodeInput::new(&s, &md),
                    &EncodeParams::Apng(p),
                    &never_cancel(),
                )
                .unwrap_err();
            assert_eq!(e.code, ErrorCode::IncompatibleParameters);
            assert!(e.message.contains(needle), "{}", e.message);
            assert!(e.suggestion.is_some());
        }
    }

    #[test]
    fn apng_refuses_interlacing_with_the_named_constraint() {
        let r = decode_fixture("odd_1x1_rgb.png");
        let s = seq(vec![timed(&r, 10.0, "none", "source", 0, 0)]);
        let md = MetadataBlobs::default();
        let e = ApngEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Apng(ApngParams {
                    png: PngParams {
                        interlace: true,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedByEngine);
        assert!(e.message.contains("png crate"), "{}", e.message);
        assert!(e.suggestion.is_some());
    }

    #[test]
    fn apng_reports_the_options_it_could_not_apply() {
        let r = decode_fixture("odd_1x1_rgb.png");
        let s = seq(vec![timed(&r, 10.0, "none", "source", 0, 0)]);
        let out = apng_encode(
            &s,
            ApngParams {
                png: PngParams {
                    level: 6,
                    reduce_representation: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        assert!(out
            .notes
            .iter()
            .any(|n| n.contains("reduce_representation was NOT applied")));
        assert!(out
            .notes
            .iter()
            .any(|n| n.contains("level (6) was NOT applied")));
    }

    #[test]
    fn apng_parameters_that_do_apply_change_the_output() {
        let r = decode_fixture("text_screenshot_800x600.png");
        let s = seq(vec![timed(&r, 40.0, "none", "source", 0, 0)]);
        let base = apng_encode(&s, ApngParams::default());
        let filtered = apng_encode(
            &s,
            ApngParams {
                png: PngParams {
                    filters: vec![PngFilter::None],
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        assert!(
            base.bytes != filtered.bytes,
            "filter did not change the APNG output"
        );
        let fast = apng_encode(
            &s,
            ApngParams {
                png: PngParams {
                    deflate: PngDeflate::Libdeflate { compression: 1 },
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        let slow = apng_encode(
            &s,
            ApngParams {
                png: PngParams {
                    deflate: PngDeflate::Libdeflate { compression: 12 },
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        assert!(
            fast.bytes != slow.bytes,
            "deflate level did not change the APNG output"
        );
        let looped = apng_encode(
            &s,
            ApngParams {
                loop_count: 3,
                ..Default::default()
            },
        );
        assert!(
            base.bytes != looped.bytes,
            "loop_count did not change the APNG output"
        );
    }

    #[test]
    fn apng_16_bit_frames_keep_their_precision() {
        let a = pixels::raster_u16(
            2,
            1,
            4,
            vec![65535, 0, 0, 65535, 0, 65535, 0, 65535],
            SamplePrecision::Int16,
            ColorInfo::default(),
        )
        .unwrap();
        let s = seq(vec![
            timed(&a, 50.0, "none", "source", 0, 0),
            timed(&a, 50.0, "none", "source", 0, 0),
        ]);
        let out = apng_encode(&s, ApngParams::default());
        let dec = PngDecoder::new(&ctx())
            .decode_bytes(
                &out.bytes,
                FrameSelection::All,
                &ResourceLimits::default(),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!(dec.sequence.frames.len(), 2);
        for f in &dec.sequence.frames {
            assert_eq!(f.source_precision, SamplePrecision::Int16);
            assert_eq!(f.compare_exact(&a).unwrap(), (0, 0.0));
        }
    }

    #[test]
    fn apng_rejects_an_empty_sequence_and_the_wrong_params_variant() {
        let md = MetadataBlobs::default();
        let empty = RasterSequence {
            canvas_width: 1,
            canvas_height: 1,
            frames: Vec::new(),
            is_animation: true,
            loop_count: 0,
        };
        let e = ApngEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&empty, &md),
                &EncodeParams::Apng(ApngParams::default()),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);

        let r = decode_fixture("odd_1x1_rgb.png");
        let s = seq(vec![r]);
        let e = ApngEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Png(PngParams::default()),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Internal);
    }
}
