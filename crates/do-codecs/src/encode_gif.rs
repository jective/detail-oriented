//! GIF encoding through libvips `gifsave_buffer` (cgif + libimagequant).
//!
//! # Why libvips
//!
//! The bundled libvips is built with **cgif** for the container and **libimagequant** for
//! the palette, which is the only GIF writer in this installation that produces a proper
//! animation: per-frame delays, a loop extension, inter-frame transparency optimisation and
//! palette reuse across frames. Frames reach it as a "toilet roll" — every page stacked
//! vertically in one image with `page-height`, `delay` and `loop` metadata — which is
//! exactly how `gifsave` reads a multi-page image.
//!
//! # Real option names
//!
//! Every option below is a real `gifsave` argument in this bundle, verified against the
//! operation's own argument list (`vips gifsave`) and re-validated at run time: libvips
//! rejects an unknown property name, so a typo becomes a
//! [`ErrorCode::ParameterOutOfRange`] error rather than a silently ignored setting.
//!
//! | [`GifParams`] field        | `gifsave` option        |
//! |----------------------------|-------------------------|
//! | `bit_depth`                | `bitdepth` (1–8)        |
//! | `interlace`                | `interlace`             |
//! | `interframe_max_error`     | `interframe-maxerror` (0–32)   |
//! | `interpalette_max_error`   | `interpalette-maxerror` (0–256)|
//! | `reuse_palette`            | `reuse`                 |
//! | `keep_duplicate_frames`    | `keep-duplicate-frames` |
//! | `palette.dithering`        | `dither` (0–1)          |
//! | `palette.speed`            | `effort` (1–10, inverted — see below) |
//! | `palette.max_colors`       | *no direct option*; the colour cap is `bitdepth`, so a
//! |                            | smaller `max_colors` lowers `bitdepth` to `ceil(log2 n)` |
//! | `alpha_threshold`          | applied by this adapter before the save |
//!
//! `effort` and `speed` are the same 1–10 axis in opposite directions — libimagequant's
//! `speed` is 1 = slowest/best, `gifsave`'s `effort` is 10 = most work — so this adapter
//! maps `effort = 11 - speed`. That is a documented mapping between two named scales, not a
//! claim about libvips' internals.
//!
//! The remaining [`PaletteQuantization`] fields have **no counterpart** in this bundle's
//! `gifsave` and are reported as [`Support::NotInEngine`] with the exact reason rather
//! than being pretended away: `quality_min`/`quality_max`, `posterize_bits` and
//! `last_index_transparent` are libimagequant attributes that `gifsave` does not expose.
//!
//! # GIF is always lossy here
//!
//! GIF stores at most 256 colours per frame and one fully transparent palette entry. Any
//! image with more colours, or with partial alpha, is changed by this encoder. The
//! quantisation and the alpha thresholding are both recorded in [`Encoded::notes`] as
//! lossy steps, and [`do_types::params::EncodeParams::claims_lossless`] already returns
//! `false` for GIF. Nothing on this path is ever described as lossless.

use crate::api::{
    check_cancel, incompatible, out_of_range, wrong_params, EncodeInput, Encoded, Encoder,
};
use crate::context::CodecContext;
use crate::decode_gif::GifDecoder;
use crate::vips_util;
use do_raster::{Raster, Samples};
use do_types::capability::{
    EngineInfo, EngineKind, MetadataKind, ResourceLimits, Support, SupportNote,
};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::inspect::AlphaMode;
use do_types::params::{EncodeParams, GifParams, PaletteQuantization};

/// libvips `gifsave` option names, spelled exactly as the operation declares them.
pub mod options {
    /// Bits per pixel, 1–8. Also the effective colour cap (`2^bitdepth`).
    pub const BITDEPTH: &str = "bitdepth";
    /// Interlaced (progressive) GIF.
    pub const INTERLACE: &str = "interlace";
    /// Maximum inter-frame error for transparency optimisation, 0–32.
    pub const INTERFRAME_MAXERROR: &str = "interframe-maxerror";
    /// Maximum inter-palette error for palette reuse, 0–256.
    pub const INTERPALETTE_MAXERROR: &str = "interpalette-maxerror";
    /// Reuse the palette carried by the input image.
    pub const REUSE: &str = "reuse";
    /// Keep duplicate frames instead of combining them.
    pub const KEEP_DUPLICATE_FRAMES: &str = "keep-duplicate-frames";
    /// Amount of dithering, 0–1.
    pub const DITHER: &str = "dither";
    /// Quantisation effort, 1–10.
    pub const EFFORT: &str = "effort";
}

/// GIF encoder.
#[derive(Debug, Clone)]
pub struct GifEncoder {
    context: CodecContext,
}

impl GifEncoder {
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

/// Support statements for the [`PaletteQuantization`] fields `gifsave` does not expose.
///
/// Returned to the capability registry so the UI can grey the controls out with a real
/// reason instead of showing a knob that does nothing.
pub fn palette_field_support() -> Vec<(&'static str, SupportNote)> {
    vec![
        (
            "palette.max_colors",
            SupportNote::yes_note(
                "libvips gifsave has no max-colours option; the colour cap is `bitdepth`, so \
                 max_colors is honoured by lowering bitdepth to ceil(log2(max_colors))",
            ),
        ),
        (
            "palette.dithering",
            SupportNote::yes_note("gifsave `dither` (0-1)"),
        ),
        (
            "palette.speed",
            SupportNote::yes_note(
                "mapped onto gifsave `effort` as 11 - speed: both are 1-10 scales, oriented \
                 in opposite directions",
            ),
        ),
        (
            "palette.quality_min",
            SupportNote::not_in_engine(
                "libvips gifsave does not expose libimagequant's quality range; it cannot be \
                 set through this operation",
            ),
        ),
        (
            "palette.quality_max",
            SupportNote::not_in_engine(
                "libvips gifsave does not expose libimagequant's quality range; it cannot be \
                 set through this operation",
            ),
        ),
        (
            "palette.posterize_bits",
            SupportNote::not_in_engine(
                "libvips gifsave does not expose libimagequant's min-posterization attribute",
            ),
        ),
        (
            "palette.last_index_transparent",
            SupportNote::not_in_engine(
                "libvips gifsave builds the palette itself and does not expose \
                 libimagequant's last-index-transparent attribute",
            ),
        ),
    ]
}

fn validate(p: &GifParams) -> DoResult<()> {
    if !(1..=8).contains(&p.bit_depth) {
        return Err(out_of_range(
            "bit_depth",
            p.bit_depth,
            "1..=8 (libvips gifsave `bitdepth`)",
        ));
    }
    if !(0.0..=32.0).contains(&p.interframe_max_error) {
        return Err(out_of_range(
            "interframe_max_error",
            p.interframe_max_error,
            "0..=32 (libvips gifsave `interframe-maxerror`)",
        ));
    }
    if !(0.0..=256.0).contains(&p.interpalette_max_error) {
        return Err(out_of_range(
            "interpalette_max_error",
            p.interpalette_max_error,
            "0..=256 (libvips gifsave `interpalette-maxerror`)",
        ));
    }
    let q: &PaletteQuantization = &p.palette;
    if !(2..=256).contains(&q.max_colors) {
        return Err(out_of_range("palette.max_colors", q.max_colors, "2..=256"));
    }
    if !(0.0..=1.0).contains(&q.dithering) {
        return Err(out_of_range(
            "palette.dithering",
            q.dithering,
            "0.0..=1.0 (libvips gifsave `dither`)",
        ));
    }
    if !(1..=10).contains(&q.speed) {
        return Err(out_of_range(
            "palette.speed",
            q.speed,
            "1..=10 (mapped onto gifsave `effort` as 11 - speed)",
        ));
    }
    Ok(())
}

/// libvips' `loop` value for a GIF that should repeat `loop_count` times.
///
/// These are two different quantities and getting them confused writes a file that plays
/// the wrong number of times.
///
/// * GIF stores the `NETSCAPE2.0` application extension's **repeat count**: the number of
///   times the animation replays *after* the first pass, with `0` meaning forever. That is
///   the number the `gif` crate reports as `Repeat::Finite(n)` and the number
///   [`do_raster::RasterSequence::loop_count`] carries (`0` = forever, matching GIF).
/// * libvips' `loop` metadatum is the **number of plays**, `0` meaning infinite.
///
/// Measured on `fixtures/generated/anim_gif_disposal_previous_loop3.gif`, whose stored
/// NETSCAPE repeat count is `3` (bytes `21 FF 0B "NETSCAPE2.0" 03 01 03 00`): `vipsheader
/// -a` reports `loop: 4`, and a `vips copy` round trip writes `3` back out. So a finite
/// count needs `loop = loop_count + 1`, while `0` stays `0`.
///
/// Without the `+ 1` the encoder writes one fewer replay than the source asked for, which
/// is exactly the silent alteration the brief forbids.
fn vips_loop_value(loop_count: u32) -> u32 {
    if loop_count == 0 {
        0
    } else {
        loop_count.saturating_add(1)
    }
}

/// Smallest `bitdepth` that can address `max_colors` entries.
fn bitdepth_for_colors(max_colors: u16) -> u8 {
    let mut b = 1u8;
    while (1u32 << b) < max_colors as u32 && b < 8 {
        b += 1;
    }
    b
}

/// Force alpha to GIF's 1-bit model: below the threshold a pixel becomes fully
/// transparent, at or above it fully opaque.
///
/// This is done here, explicitly, rather than left to the encoder, so the cut-off is the
/// caller's documented `alpha_threshold` and the change is reported.
fn apply_alpha_threshold(r: &Raster, threshold: u8) -> DoResult<(Raster, u64)> {
    if !r.has_alpha() {
        return Ok((r.clone(), 0));
    }
    let ch = r.channels as usize;
    let Samples::U8(v) = &r.samples else {
        return Err(DoError::internal(
            "alpha thresholding runs after the 8-bit conversion",
        ));
    };
    let mut out = v.clone();
    let mut changed = 0u64;
    for px in out.chunks_exact_mut(ch) {
        let a = px[ch - 1];
        let new = if a < threshold { 0u8 } else { 255 };
        if new != a {
            changed += 1;
        }
        px[ch - 1] = new;
    }
    let mut r2 = r.clone();
    r2.samples = Samples::U8(out);
    r2.alpha = AlphaMode::Straight;
    Ok((r2, changed))
}

/// Reduce to 8-bit if needed; GIF has no other sample depth.
fn to_eight_bit(r: &Raster, notes: &mut Vec<String>) -> Raster {
    match &r.samples {
        Samples::U8(_) => r.clone(),
        Samples::U16(_) => {
            notes.push(
                "LOSSY: GIF stores 8-bit palette entries, so 16-bit samples were reduced to \
                 8 bits before quantisation"
                    .to_string(),
            );
            r.quantize_u8()
        }
        Samples::F32(_) => {
            notes.push(
                "LOSSY: GIF stores 8-bit palette entries, so float samples were clamped to \
                 0..1 and quantised to 8 bits before palette conversion"
                    .to_string(),
            );
            r.quantize_u8()
        }
    }
}

impl Encoder for GifEncoder {
    fn probe(&self) -> EngineInfo {
        let (available, version, reason, path) = match self.context.vips_opt() {
            Some(v) => {
                if v.has_operation("gifsave_buffer") {
                    (
                        true,
                        v.version_string(),
                        None,
                        Some(v.library_path().display().to_string()),
                    )
                } else {
                    (
                        false,
                        v.version_string(),
                        Some(
                            "this libvips build has no gifsave_buffer operation (cgif was not \
                             compiled in)"
                                .to_string(),
                        ),
                        Some(v.library_path().display().to_string()),
                    )
                }
            }
            None => (
                false,
                String::new(),
                Some(format!(
                    "libvips could not be loaded from {}",
                    self.context.native_bin_dir.display()
                )),
                None,
            ),
        };
        EngineInfo {
            id: EngineId::Libvips,
            name: "libvips gifsave (cgif + libimagequant)".to_string(),
            version,
            kind: EngineKind::InProcess,
            license: "LGPL-2.1-or-later (libvips); cgif MIT; libimagequant GPL-3.0-or-later"
                .to_string(),
            available,
            unavailable_reason: reason,
            path,
        }
    }

    fn encode(
        &self,
        input: &EncodeInput,
        params: &EncodeParams,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Encoded> {
        let EncodeParams::Gif(p) = params else {
            return Err(wrong_params(Format::Gif));
        };
        check_cancel(cancel)?;
        validate(p)?;

        if input.sequence.frames.is_empty() {
            return Err(incompatible("GIF output needs at least one frame"));
        }
        let vips = self.context.vips()?;
        if !vips.has_operation("gifsave_buffer") {
            return Err(DoError::new(
                ErrorCode::UnsupportedByEngine,
                "this libvips build has no gifsave_buffer operation",
            )
            .with_detail(format!("libvips {}", vips.version_string()))
            .with_suggestion("Re-run scripts/fetch-native.ps1 to install a cgif-enabled bundle"));
        }

        let mut notes: Vec<String> = Vec::new();

        // --- sample preparation -------------------------------------------------------
        let mut prepared: Vec<Raster> = Vec::with_capacity(input.sequence.frames.len());
        let mut alpha_changed = 0u64;
        let mut had_alpha = false;
        let mut depth_notes: Vec<String> = Vec::new();
        for f in &input.sequence.frames {
            check_cancel(cancel)?;
            let eight = to_eight_bit(f, &mut depth_notes);
            had_alpha |= eight.has_alpha();
            let (thresholded, changed) = apply_alpha_threshold(&eight, p.alpha_threshold)?;
            alpha_changed += changed;
            prepared.push(thresholded);
        }
        depth_notes.dedup();
        notes.extend(depth_notes);
        if had_alpha {
            notes.push(format!(
                "LOSSY: GIF has 1-bit transparency. alpha_threshold={} was applied before the \
                 save: {alpha_changed} pixel(s) had their alpha snapped to fully transparent \
                 or fully opaque",
                p.alpha_threshold
            ));
        } else {
            notes.push(
                "alpha_threshold was not applicable: the source has no alpha channel".to_string(),
            );
        }

        // --- colour cap ----------------------------------------------------------------
        let from_max_colors = bitdepth_for_colors(p.palette.max_colors);
        let effective_bitdepth = p.bit_depth.min(from_max_colors);
        if effective_bitdepth != p.bit_depth {
            notes.push(format!(
                "palette.max_colors={} is smaller than 2^bit_depth={}: libvips gifsave has no \
                 max-colours option, so `bitdepth` was lowered from {} to {} (a {}-entry \
                 palette), which is the real colour cap",
                p.palette.max_colors,
                1u32 << p.bit_depth,
                p.bit_depth,
                effective_bitdepth,
                1u32 << effective_bitdepth
            ));
        }

        // --- build the libvips image ---------------------------------------------------
        check_cancel(cancel)?;
        let (mut img, page_height) = vips_util::sequence_to_toilet_roll(vips, &prepared)?;
        let is_animation = prepared.len() > 1;
        if is_animation {
            let delays: Vec<f64> = prepared
                .iter()
                .map(|r| r.timing.as_ref().map(|t| t.duration_ms).unwrap_or(0.0))
                .collect();
            if prepared.iter().any(|r| r.timing.is_none()) {
                notes.push(
                    "some frames carried no timing; they were written with a delay of 0, which \
                     GIF viewers clamp to their own minimum. No duration was invented."
                        .to_string(),
                );
            }
            vips_util::set_animation_metadata(
                &mut img,
                page_height,
                &delays,
                vips_loop_value(input.sequence.loop_count),
            )?;
            notes.push(format!(
                "{} frames written with per-frame delays and loop={} ({}); libvips was \
                 given loop={} because its `loop` metadatum counts plays, not replays",
                prepared.len(),
                input.sequence.loop_count,
                if input.sequence.loop_count == 0 {
                    "replays forever".to_string()
                } else {
                    format!(
                        "{} replay(s) after the first pass",
                        input.sequence.loop_count
                    )
                },
                vips_loop_value(input.sequence.loop_count),
            ));
        }

        // Metadata: libvips carries the blobs it knows and `gifsave` writes what GIF can
        // hold. What actually landed is verified by re-reading the output below.
        let attached = vips_util::attach_metadata(&mut img, input.metadata)?;
        if let Some(d) = &input.density {
            vips_util::set_density(&mut img, d)?;
        }

        // --- options -------------------------------------------------------------------
        let effort = 11i32 - p.palette.speed as i32;
        let opt_string = format!(
            "{bitdepth}={bd},{interlace}={il},{ife}={ifev},{ipe}={ipev},{reuse}={ru},\
             {kdf}={kdfv},{dither}={dth},{effort_k}={eff}",
            bitdepth = options::BITDEPTH,
            bd = effective_bitdepth,
            interlace = options::INTERLACE,
            il = p.interlace,
            ife = options::INTERFRAME_MAXERROR,
            ifev = p.interframe_max_error,
            ipe = options::INTERPALETTE_MAXERROR,
            ipev = p.interpalette_max_error,
            reuse = options::REUSE,
            ru = p.reuse_palette,
            kdf = options::KEEP_DUPLICATE_FRAMES,
            kdfv = p.keep_duplicate_frames,
            dither = options::DITHER,
            dth = p.palette.dithering,
            effort_k = options::EFFORT,
            eff = effort,
        );

        check_cancel(cancel)?;
        // libvips validates every option name and range; an unknown name is an error, so
        // no setting on this path can be silently dropped.
        let bytes = img.to_buffer(".gif", &opt_string)?;

        let mut out = Encoded::new(bytes, EngineId::Libvips, vips.version_string());
        out.engines
            .push((EngineId::Imagequant, "bundled with libvips".to_string()));

        out.note(format!(
            "LOSSY: GIF stores at most {} colours per frame. libvips gifsave quantised the \
             image with libimagequant (bitdepth={}, dither={}, effort={}). This output is NOT \
             sample-lossless.",
            1u32 << effective_bitdepth,
            effective_bitdepth,
            p.palette.dithering,
            effort
        ));
        out.note(format!(
            "gifsave options used: {}",
            opt_string.replace(',', ", ")
        ));
        out.note(
            "palette.speed was mapped onto gifsave `effort` as 11 - speed (both are 1-10 \
             scales, oriented in opposite directions)",
        );
        if p.reuse_palette && input.source_format != Some(Format::Gif) {
            out.note(
                "reuse=true was passed to gifsave, but the source is not a GIF, so there is no \
                 input palette to reuse and libvips builds a new one",
            );
        }
        for (field, note) in palette_field_support() {
            if note.support == Support::NotInEngine {
                out.note(format!(
                    "{field} is NotInEngine: {}",
                    note.note.unwrap_or_default()
                ));
            }
        }
        for n in notes {
            out.note(n);
        }
        if input.density.is_some() {
            out.note(
                "GIF has no pixel-density field; the requested density was not written into \
                 the container",
            );
        }
        if let Some(o) = input.orientation {
            if o.0 != 1 {
                out.note(format!(
                    "GIF has no orientation tag; orientation {} was not written",
                    o.0
                ));
            }
        }

        // --- verify what the container actually kept -----------------------------------
        let written = GifDecoder::new(&self.context)
            .inspect_bytes(&out.bytes, &ResourceLimits::default())
            .ok();
        let md = input.metadata;
        if md.icc.is_some() {
            if written.as_ref().map(|i| i.icc.is_some()).unwrap_or(false) {
                out.wrote(MetadataKind::Icc);
            } else {
                out.refused(
                    MetadataKind::Icc,
                    "libvips did not write an ICC profile into this GIF",
                );
            }
        }
        if md.xmp.is_some() {
            let kept = written
                .as_ref()
                .map(|i| i.metadata.iter().any(|m| m.kind == MetadataKind::Xmp))
                .unwrap_or(false);
            if kept {
                out.wrote(MetadataKind::Xmp);
            } else {
                out.refused(
                    MetadataKind::Xmp,
                    "libvips did not write an XMP application extension into this GIF",
                );
            }
        }
        if md.exif.is_some() {
            out.refused(
                MetadataKind::Exif,
                "GIF has no EXIF container; the block was offered to libvips and not written",
            );
        }
        if md.iptc.is_some() {
            out.refused(MetadataKind::Iptc, "GIF has no IPTC-IIM container");
        }
        if !md.native_text.is_empty() {
            out.refused(
                MetadataKind::NativeText,
                "GIF comment extensions are not written by libvips gifsave",
            );
        }
        if attached.contains(&MetadataKind::Icc) && !out.embedded.contains(&MetadataKind::Icc) {
            out.note(
                "an ICC profile was attached to the libvips image but did not survive into the \
                 GIF container",
            );
        }

        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{never_cancel, MetadataBlobs};
    use crate::{Decoder, FrameSelection};
    use do_raster::{FrameTiming, RasterSequence};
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

    fn limits() -> ResourceLimits {
        ResourceLimits::default()
    }

    fn gif_sequence(name: &str) -> RasterSequence {
        GifDecoder::new(&ctx())
            .decode(
                &fixture(name),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap()
            .sequence
    }

    fn png_sequence(name: &str) -> RasterSequence {
        crate::decode_png::PngDecoder::new(&ctx())
            .decode(
                &fixture(name),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap()
            .sequence
    }

    fn encode(s: &RasterSequence, p: GifParams) -> Encoded {
        let md = MetadataBlobs::default();
        GifEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(s, &md),
                &EncodeParams::Gif(p),
                &never_cancel(),
            )
            .unwrap()
    }

    #[test]
    fn probe_reports_a_real_libvips_version() {
        let p = GifEncoder::new(&ctx()).probe();
        assert_eq!(p.id, EngineId::Libvips);
        assert_eq!(p.kind, EngineKind::InProcess);
        assert!(
            p.available,
            "libvips gifsave must be available in this bundle: {:?}",
            p.unavailable_reason
        );
        // The version is read from the library at run time, never hard-coded.
        assert!(
            p.version.split('.').count() >= 2 && p.version.chars().next().unwrap().is_ascii_digit(),
            "version {:?}",
            p.version
        );
        assert!(p.path.is_some());
    }

    #[test]
    fn the_option_names_are_the_ones_gifsave_declares() {
        // libvips rejects an unknown property, so a bad name here fails the save. Encoding
        // with every option set proves each name exists in this bundle.
        let s = png_sequence("flat_shapes_rgba_640x480.png");
        let out = encode(
            &s,
            GifParams {
                bit_depth: 7,
                interlace: true,
                interframe_max_error: 2.0,
                interpalette_max_error: 5.0,
                reuse_palette: false,
                keep_duplicate_frames: true,
                alpha_threshold: 128,
                palette: PaletteQuantization {
                    max_colors: 128,
                    dithering: 0.5,
                    speed: 4,
                    ..Default::default()
                },
            },
        );
        assert!(!out.bytes.is_empty());
        for name in [
            options::BITDEPTH,
            options::INTERLACE,
            options::INTERFRAME_MAXERROR,
            options::INTERPALETTE_MAXERROR,
            options::REUSE,
            options::KEEP_DUPLICATE_FRAMES,
            options::DITHER,
            options::EFFORT,
        ] {
            assert!(
                out.notes.iter().any(|n| n.contains(name)),
                "{name} must appear in the recorded option string"
            );
        }
    }

    #[test]
    fn an_invalid_option_name_would_be_rejected_by_libvips() {
        // Guards the claim above: libvips really does refuse unknown properties, so a
        // mis-spelled option could never be silently ignored.
        let s = png_sequence("odd_1x1_rgb.png");
        let vips = ctx().vips().unwrap();
        let (img, _) = vips_util::sequence_to_toilet_roll(vips, &s.frames).unwrap();
        let e = img
            .to_buffer(".gif", "not_a_real_gifsave_option=3")
            .unwrap_err();
        assert!(
            matches!(
                e.code,
                ErrorCode::ParameterOutOfRange
                    | ErrorCode::Internal
                    | ErrorCode::UnsupportedByEngine
            ),
            "{e:?}"
        );
    }

    #[test]
    fn still_encode_round_trips_through_the_decoder() {
        let s = png_sequence("flat_shapes_rgba_640x480.png");
        let out = encode(&s, GifParams::default());
        let info = GifDecoder::new(&ctx())
            .inspect_bytes(&out.bytes, &limits())
            .unwrap();
        assert_eq!(info.format, Format::Gif);
        assert_eq!((info.width, info.height), (s.canvas_width, s.canvas_height));
        assert_eq!(info.frames.len(), 1);
        assert!(out.notes.iter().any(|n| n.starts_with("LOSSY")));
        assert!(!out.notes.iter().any(|n| n.contains("lossless")
            && !n.contains("NOT \nsample-lossless")
            && !n.contains("NOT sample-lossless")));
    }

    #[test]
    fn animation_frames_delays_and_loop_count_survive() {
        let src = gif_sequence("anim_gif_disposal_previous_loop3.gif");
        assert_eq!(src.frames.len(), 4);
        assert_eq!(src.loop_count, 3);
        let out = encode(&src, GifParams::default());
        let info = GifDecoder::new(&ctx())
            .inspect_bytes(&out.bytes, &limits())
            .unwrap();
        assert!(info.is_animation);
        assert_eq!(info.frames.len(), 4, "no frame may be dropped");
        assert_eq!(info.loop_count, Some(3));
        let want: Vec<f64> = src
            .frames
            .iter()
            .map(|f| f.timing.as_ref().unwrap().duration_ms)
            .collect();
        let got: Vec<f64> = info.frames.iter().map(|f| f.duration_ms.unwrap()).collect();
        assert_eq!(got, want, "per-frame delays must survive exactly");
        assert!(out.notes.iter().any(|n| n.contains("loop=3")));
    }

    #[test]
    fn keep_duplicate_frames_stops_identical_frames_being_merged() {
        // Four identical frames: with the default (merge) libvips may combine them; with
        // keep-duplicate-frames every frame must survive.
        let one = png_sequence("flat_shapes_rgba_640x480.png")
            .frames
            .remove(0);
        let mut frames = Vec::new();
        for _ in 0..4 {
            let mut f = one.clone();
            f.timing = Some(FrameTiming {
                duration_ms: 100.0,
                disposal: "none".into(),
                blend: "over".into(),
                x: 0,
                y: 0,
            });
            frames.push(f);
        }
        let s = RasterSequence {
            canvas_width: one.width,
            canvas_height: one.height,
            frames,
            is_animation: true,
            loop_count: 0,
        };
        let kept = encode(
            &s,
            GifParams {
                keep_duplicate_frames: true,
                ..Default::default()
            },
        );
        let merged = encode(
            &s,
            GifParams {
                keep_duplicate_frames: false,
                ..Default::default()
            },
        );
        assert!(
            kept.bytes != merged.bytes,
            "keep-duplicate-frames did not reach gifsave"
        );
        let info = GifDecoder::new(&ctx())
            .inspect_bytes(&kept.bytes, &limits())
            .unwrap();
        assert_eq!(info.frames.len(), 4);
    }

    #[test]
    fn bit_depth_and_max_colors_cap_the_palette() {
        let s = png_sequence("photo_synthetic_1024x768.png");
        for (bd, max, want_max_entries) in [(8u8, 256u16, 256usize), (4, 256, 16), (8, 8, 8)] {
            let out = encode(
                &s,
                GifParams {
                    bit_depth: bd,
                    palette: PaletteQuantization {
                        max_colors: max,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
            let pal = crate::decode_gif::first_frame_palette(&out.bytes, &limits())
                .unwrap()
                .expect("a GIF always has a colour table");
            assert!(
                pal.len() / 3 <= want_max_entries,
                "bitdepth {bd}, max_colors {max}: {} entries",
                pal.len() / 3
            );
        }
        // Lowering bit_depth because of max_colors must be reported, never silent.
        let out = encode(
            &s,
            GifParams {
                bit_depth: 8,
                palette: PaletteQuantization {
                    max_colors: 8,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        assert!(
            out.notes
                .iter()
                .any(|n| n.contains("`bitdepth` was lowered")),
            "{:?}",
            out.notes
        );
    }

    #[test]
    fn every_gifsave_parameter_changes_the_output() {
        let s = png_sequence("photo_synthetic_1024x768.png");
        let base = encode(&s, GifParams::default());

        let cases: Vec<(&str, GifParams)> = vec![
            (
                "bit_depth",
                GifParams {
                    bit_depth: 5,
                    ..Default::default()
                },
            ),
            (
                "interlace",
                GifParams {
                    interlace: true,
                    ..Default::default()
                },
            ),
            (
                "dither",
                GifParams {
                    palette: PaletteQuantization {
                        dithering: 0.0,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ),
            (
                "effort (from palette.speed)",
                GifParams {
                    palette: PaletteQuantization {
                        speed: 10,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ),
        ];
        for (what, p) in cases {
            let out = encode(&s, p);
            assert!(
                base.bytes != out.bytes,
                "{what} did not change the output ({} vs {} bytes)",
                base.bytes.len(),
                out.bytes.len()
            );
        }
    }

    #[test]
    fn interframe_and_interpalette_maxerror_reach_the_encoder() {
        let src = gif_sequence("anim_gif_disposal_background.gif");
        let base = encode(&src, GifParams::default());
        let lax = encode(
            &src,
            GifParams {
                interframe_max_error: 32.0,
                interpalette_max_error: 256.0,
                ..Default::default()
            },
        );
        assert!(
            base.bytes != lax.bytes,
            "the inter-frame/inter-palette error thresholds did not reach gifsave"
        );
        assert!(lax
            .notes
            .iter()
            .any(|n| n.contains("interframe-maxerror=32")));
        assert!(lax
            .notes
            .iter()
            .any(|n| n.contains("interpalette-maxerror=256")));
    }

    #[test]
    fn alpha_threshold_is_applied_explicitly_and_reported() {
        let s = png_sequence("rgba_alpha_gradient_256.png");
        let low = encode(
            &s,
            GifParams {
                alpha_threshold: 1,
                ..Default::default()
            },
        );
        let high = encode(
            &s,
            GifParams {
                alpha_threshold: 254,
                ..Default::default()
            },
        );
        assert!(
            low.bytes != high.bytes,
            "alpha_threshold did not change the output"
        );
        assert!(low
            .notes
            .iter()
            .any(|n| n.contains("alpha_threshold=1") && n.contains("LOSSY")));

        // A fully opaque source must say the threshold did not apply.
        let opaque = png_sequence("photo_synthetic_1024x768.png");
        let out = encode(&opaque, GifParams::default());
        assert!(out
            .notes
            .iter()
            .any(|n| n.contains("not applicable: the source has no alpha")));
    }

    #[test]
    fn alpha_threshold_produces_only_fully_transparent_or_fully_opaque_pixels() {
        let s = png_sequence("rgba_alpha_gradient_256.png");
        let out = encode(
            &s,
            GifParams {
                alpha_threshold: 128,
                ..Default::default()
            },
        );
        let dec = GifDecoder::new(&ctx())
            .decode_bytes(&out.bytes, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        let r = dec.first().unwrap();
        let Samples::U8(v) = &r.samples else { panic!() };
        for a in v.iter().skip(3).step_by(4) {
            assert!(*a == 0 || *a == 255, "GIF alpha must be 1-bit, saw {a}");
        }
    }

    #[test]
    fn quantisation_is_always_labelled_lossy_and_never_lossless() {
        let s = png_sequence("photo_synthetic_1024x768.png");
        let out = encode(&s, GifParams::default());
        assert!(out.notes.iter().any(|n| n.starts_with("LOSSY")));
        assert!(out.notes.iter().any(|n| n.contains("NOT sample-lossless")));
        // And the type-level claim agrees.
        assert!(!EncodeParams::Gif(GifParams::default()).claims_lossless());
        // The samples really did change.
        let src = s.frames[0].clone();
        let dec = GifDecoder::new(&ctx())
            .decode_bytes(&out.bytes, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        let back = dec.first().unwrap();
        let rgba_src = crate::pixels::add_opaque_alpha(&src).unwrap();
        assert!(back.compare_exact(&rgba_src).unwrap().0 > 0);
    }

    #[test]
    fn fields_without_a_libvips_counterpart_are_reported_as_not_in_engine() {
        let s = png_sequence("odd_257x255_rgba.png");
        let out = encode(&s, GifParams::default());
        for field in [
            "palette.quality_min",
            "palette.quality_max",
            "palette.posterize_bits",
            "palette.last_index_transparent",
        ] {
            assert!(
                out.notes
                    .iter()
                    .any(|n| n.starts_with(field) && n.contains("NotInEngine")),
                "{field} must be reported as NotInEngine: {:?}",
                out.notes
            );
        }
        let support = palette_field_support();
        assert_eq!(
            support
                .iter()
                .filter(|(_, n)| n.support == Support::NotInEngine)
                .count(),
            4
        );
        assert!(support
            .iter()
            .all(|(_, n)| n.note.as_ref().is_some_and(|s| !s.is_empty())));
    }

    #[test]
    fn reuse_palette_on_a_non_gif_source_is_reported() {
        let s = png_sequence("odd_257x255_rgba.png");
        let md = MetadataBlobs::default();
        let out = GifEncoder::new(&ctx())
            .encode(
                &EncodeInput {
                    sequence: &s,
                    metadata: &md,
                    density: None,
                    orientation: None,
                    source_jpeg: None,
                    source_format: Some(Format::Png),
                },
                &EncodeParams::Gif(GifParams {
                    reuse_palette: true,
                    ..Default::default()
                }),
                &never_cancel(),
            )
            .unwrap();
        assert!(out
            .notes
            .iter()
            .any(|n| n.contains("no input palette to reuse")));
    }

    #[test]
    fn metadata_that_gif_cannot_carry_is_refused_with_a_reason() {
        let s = png_sequence("odd_1x1_rgb.png");
        let md = MetadataBlobs {
            exif: Some(b"II*\0\x08\0\0\0".to_vec()),
            iptc: Some(b"\x1c\x02\x00".to_vec()),
            native_text: vec![("Author".into(), "tests".into())],
            ..Default::default()
        };
        let out = GifEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Gif(GifParams::default()),
                &never_cancel(),
            )
            .unwrap();
        for k in [
            MetadataKind::Exif,
            MetadataKind::Iptc,
            MetadataKind::NativeText,
        ] {
            assert!(
                out.not_embedded
                    .iter()
                    .any(|(kind, why)| *kind == k && !why.is_empty()),
                "{k:?} must be refused with a reason: {:?}",
                out.not_embedded
            );
        }
    }

    #[test]
    fn density_is_reported_as_uncarryable() {
        let s = png_sequence("odd_1x1_rgb.png");
        let md = MetadataBlobs::default();
        let out = GifEncoder::new(&ctx())
            .encode(
                &EncodeInput {
                    sequence: &s,
                    metadata: &md,
                    density: Some(do_types::geometry::Density {
                        x: 300.0,
                        y: 300.0,
                        unit: do_types::geometry::DensityUnit::PerInch,
                    }),
                    orientation: None,
                    source_jpeg: None,
                    source_format: None,
                },
                &EncodeParams::Gif(GifParams::default()),
                &never_cancel(),
            )
            .unwrap();
        assert!(out
            .notes
            .iter()
            .any(|n| n.contains("GIF has no pixel-density field")));
    }

    #[test]
    fn sixteen_bit_input_is_reduced_explicitly() {
        let s = png_sequence("gradient_rgb16_1024x64.png");
        assert!(matches!(s.frames[0].samples, Samples::U16(_)));
        let out = encode(&s, GifParams::default());
        assert!(
            out.notes
                .iter()
                .any(|n| n.contains("16-bit samples were reduced to")),
            "{:?}",
            out.notes
        );
    }

    #[test]
    fn out_of_range_parameters_are_rejected() {
        let s = png_sequence("odd_1x1_rgb.png");
        let md = MetadataBlobs::default();
        let enc = GifEncoder::new(&ctx());
        let bad = [
            GifParams {
                bit_depth: 0,
                ..Default::default()
            },
            GifParams {
                bit_depth: 9,
                ..Default::default()
            },
            GifParams {
                interframe_max_error: 33.0,
                ..Default::default()
            },
            GifParams {
                interpalette_max_error: 257.0,
                ..Default::default()
            },
            GifParams {
                palette: PaletteQuantization {
                    max_colors: 1,
                    ..Default::default()
                },
                ..Default::default()
            },
            GifParams {
                palette: PaletteQuantization {
                    dithering: 1.5,
                    ..Default::default()
                },
                ..Default::default()
            },
            GifParams {
                palette: PaletteQuantization {
                    speed: 11,
                    ..Default::default()
                },
                ..Default::default()
            },
        ];
        for p in bad {
            let e = enc
                .encode(
                    &EncodeInput::new(&s, &md),
                    &EncodeParams::Gif(p.clone()),
                    &never_cancel(),
                )
                .unwrap_err();
            assert_eq!(e.code, ErrorCode::ParameterOutOfRange, "{p:?}");
        }
    }

    #[test]
    fn wrong_params_variant_and_empty_sequence_are_refused() {
        let s = png_sequence("odd_1x1_rgb.png");
        let md = MetadataBlobs::default();
        let enc = GifEncoder::new(&ctx());
        assert_eq!(
            enc.encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Png(Default::default()),
                &never_cancel()
            )
            .unwrap_err()
            .code,
            ErrorCode::Internal
        );
        let empty = RasterSequence {
            canvas_width: 1,
            canvas_height: 1,
            frames: Vec::new(),
            is_animation: false,
            loop_count: 0,
        };
        assert_eq!(
            enc.encode(
                &EncodeInput::new(&empty, &md),
                &EncodeParams::Gif(GifParams::default()),
                &never_cancel()
            )
            .unwrap_err()
            .code,
            ErrorCode::IncompatibleParameters
        );
    }

    #[test]
    fn cancellation_is_honoured() {
        let s = png_sequence("odd_1x1_rgb.png");
        let md = MetadataBlobs::default();
        let e = GifEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Gif(GifParams::default()),
                &|| true,
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }

    #[test]
    fn bitdepth_for_colors_is_the_smallest_that_fits() {
        assert_eq!(bitdepth_for_colors(2), 1);
        assert_eq!(bitdepth_for_colors(3), 2);
        assert_eq!(bitdepth_for_colors(4), 2);
        assert_eq!(bitdepth_for_colors(5), 3);
        assert_eq!(bitdepth_for_colors(255), 8);
        assert_eq!(bitdepth_for_colors(256), 8);
    }
}
