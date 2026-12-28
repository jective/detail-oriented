//! TIFF encoding through libvips `tiffsave_buffer` ([`EngineId::Libvips`]).
//!
//! # Why libvips
//!
//! The bundled libvips links libtiff 4.x with LZW, Deflate, PackBits, ZSTD, JPEG-in-TIFF,
//! WebP-in-TIFF and CCITT Group 4, plus multi-page output through `page-height` and
//! 16-bit samples through its `ushort` band format. That is the whole TIFF contract this
//! app advertises, from one engine, with no second TIFF writer to disagree with it.
//! [`crate::verify`] reopens the result with the pure-Rust `tiff` crate, which is an
//! independent reader.
//!
//! # Real option names
//!
//! Every option below is a real `tiffsave_buffer` argument in this bundle, verified
//! against the operation's own argument list. libvips rejects an unknown property name, so
//! a typo becomes an error rather than a silently ignored setting.
//!
//! | [`TiffParams`] field  | `tiffsave` option                    |
//! |-----------------------|--------------------------------------|
//! | `compression`         | `compression` (enum nickname)        |
//! | `predictor`           | `predictor` (`none`/`horizontal`/`float`) |
//! | `quality`             | `Q` (1–100; JPEG and WebP only)      |
//! | `level`               | `level` (Deflate 1–9, ZSTD 1–22, 0 = engine default) |
//! | `tiled`               | `tile`                               |
//! | `tile_size`           | `tile-width` **and** `tile-height`   |
//! | `pyramid`             | `pyramid`                            |
//! | `bigtiff`             | `bigtiff`                            |
//! | `bit_depth` 1/2/4/8   | `bitdepth`                           |
//! | `bit_depth` 16        | not an option — 16-bit output is a `ushort` input image |
//! | `premultiplied_alpha` | `premultiply`                        |
//! | `pages`               | `page-height` (all pages as IFDs)    |
//!
//! # Settings libvips would silently drop, and therefore this adapter refuses
//!
//! Three combinations are *accepted* by `tiffsave` and then quietly ignored or broken.
//! Measured against this bundle:
//!
//! * `bitdepth` on anything but a one-band `uchar` image prints
//!   `can only set bitdepth for 1-band uchar and 3-band float lab -- disabling bitdepth`
//!   and writes 8-bit anyway. A caller who asked for a 4-bit file would get an 8-bit one
//!   and no error, so [`ErrorCode::IncompatibleParameters`] is returned instead.
//! * a tile size that is not a multiple of 16 fails inside libtiff
//!   (`tile size not a multiple of 16`) after the encode has started; it is rejected here
//!   with the rule spelled out.
//! * `ccittfax4` needs one bit per sample (`Bits/sample must be 1 for Group 3/4`), and
//!   libvips writes a 222-byte unreadable stub rather than failing cleanly.
//! * a **predictor with sub-byte samples** fails inside libtiff part-way through the write
//!   (`Horizontal differencing "Predictor" not supported with 1-bit samples`). Differencing
//!   is only defined for whole-byte samples, so `bit_depth` of 1, 2 or 4 requires
//!   `predictor = none`. Quietly switching the predictor instead would be a silent change
//!   to a setting the caller chose, so it is refused with the rule named.
//!
//! # Lossless is a property of the compression, not of `quality`
//!
//! `none`, `lzw`, `deflate`, `packbits` and `zstd` are sample-lossless at the input's own
//! precision; `jpeg` and `webp` are not, and `ccittfax4` is only lossless for genuinely
//! bilevel data. `quality` (`Q`) exists solely for the two lossy schemes and is reported
//! as inapplicable for the others rather than pretended to matter.

use crate::api::{
    check_cancel, incompatible, out_of_range, wrong_params, EncodeInput, Encoded, Encoder,
};
use crate::context::CodecContext;
use crate::vips_util;
use do_raster::{Raster, Samples};
use do_types::capability::{EngineInfo, EngineKind, MetadataKind, PixelModel};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::params::{EncodeParams, TiffCompression, TiffParams, TiffPredictor};
use do_types::settings::MultiImagePolicy;

/// SPDX licence of libvips as bundled.
pub const LIBVIPS_LICENSE: &str = "LGPL-2.1-or-later";

/// libvips `tiffsave` option names, spelled exactly as the operation declares them.
pub mod options {
    /// Compression scheme (`VipsForeignTiffCompression` nickname).
    pub const COMPRESSION: &str = "compression";
    /// Q factor, 1–100 (JPEG/WebP only).
    pub const Q: &str = "Q";
    /// Compression predictor (`VipsForeignTiffPredictor` nickname).
    pub const PREDICTOR: &str = "predictor";
    /// Write a tiled TIFF.
    pub const TILE: &str = "tile";
    /// Tile width in pixels.
    pub const TILE_WIDTH: &str = "tile-width";
    /// Tile height in pixels.
    pub const TILE_HEIGHT: &str = "tile-height";
    /// Write a pyramidal TIFF.
    pub const PYRAMID: &str = "pyramid";
    /// Write as a 1, 2, 4 or 8 bit image.
    pub const BITDEPTH: &str = "bitdepth";
    /// BigTIFF (64-bit offsets).
    pub const BIGTIFF: &str = "bigtiff";
    /// Deflate (1–9) or ZSTD (1–22) level; 0 means the engine default.
    pub const LEVEL: &str = "level";
    /// WebP-in-TIFF lossless mode.
    pub const LOSSLESS: &str = "lossless";
    /// Save with premultiplied alpha.
    pub const PREMULTIPLY: &str = "premultiply";
    /// Page height for a multi-page save.
    pub const PAGE_HEIGHT: &str = "page-height";
}

/// The libvips enum nickname for a compression scheme.
pub fn compression_nickname(c: TiffCompression) -> &'static str {
    match c {
        TiffCompression::None => "none",
        TiffCompression::Lzw => "lzw",
        TiffCompression::Deflate => "deflate",
        TiffCompression::PackBits => "packbits",
        TiffCompression::Zstd => "zstd",
        TiffCompression::Jpeg => "jpeg",
        TiffCompression::Webp => "webp",
        TiffCompression::CcittFax4 => "ccittfax4",
    }
}

/// The libvips enum nickname for a predictor.
pub fn predictor_nickname(p: TiffPredictor) -> &'static str {
    match p {
        TiffPredictor::None => "none",
        TiffPredictor::Horizontal => "horizontal",
        TiffPredictor::Float => "float",
    }
}

/// True when this scheme keeps every sample bit-exact at the input's own precision.
pub fn is_sample_lossless(c: TiffCompression) -> bool {
    matches!(
        c,
        TiffCompression::None
            | TiffCompression::Lzw
            | TiffCompression::Deflate
            | TiffCompression::PackBits
            | TiffCompression::Zstd
    )
}

/// True when `level` is read by this scheme.
fn level_applies(c: TiffCompression) -> bool {
    matches!(c, TiffCompression::Deflate | TiffCompression::Zstd)
}

/// True when `Q` is read by this scheme.
fn quality_applies(c: TiffCompression) -> bool {
    matches!(c, TiffCompression::Jpeg | TiffCompression::Webp)
}

/// The inclusive `level` range for a scheme that reads it.
fn level_range(c: TiffCompression) -> (u8, u8) {
    match c {
        TiffCompression::Zstd => (1, 22),
        _ => (1, 9),
    }
}

/// TIFF encoder.
#[derive(Debug, Clone)]
pub struct TiffEncoder {
    context: CodecContext,
}

impl TiffEncoder {
    /// Build an encoder bound to an installation.
    pub fn new(ctx: &CodecContext) -> Self {
        Self {
            context: ctx.clone(),
        }
    }

    /// Build against the discovered native bundle.
    pub fn discover() -> Self {
        Self::new(&CodecContext::discover_or_empty())
    }

    /// The context this encoder was built from.
    pub fn context(&self) -> &CodecContext {
        &self.context
    }
}

impl Default for TiffEncoder {
    fn default() -> Self {
        Self::discover()
    }
}

/// Range checks that do not depend on the samples.
fn validate(p: &TiffParams) -> DoResult<()> {
    if !(1..=100).contains(&p.quality) {
        return Err(out_of_range(
            "quality",
            p.quality,
            "1..=100 (libvips tiffsave `Q`)",
        ));
    }
    if p.level != 0 {
        if !level_applies(p.compression) {
            return Err(incompatible(format!(
                "level={} was requested but the {} compression scheme has no level; \
                 libvips tiffsave reads `level` for deflate and zstd only",
                p.level,
                compression_nickname(p.compression)
            ))
            .with_suggestion("Set level to 0 (engine default), or choose Deflate or ZSTD"));
        }
        let (lo, hi) = level_range(p.compression);
        if !(lo..=hi).contains(&p.level) {
            return Err(out_of_range(
                "level",
                p.level,
                &format!(
                    "{lo}..={hi} for {} (libvips tiffsave `level`; 0 = engine default)",
                    compression_nickname(p.compression)
                ),
            ));
        }
    }
    if p.tiled {
        if !(16..=32768).contains(&p.tile_size) {
            return Err(out_of_range(
                "tile_size",
                p.tile_size,
                "16..=32768 (libvips tiffsave `tile-width`/`tile-height`)",
            ));
        }
        if !p.tile_size.is_multiple_of(16) {
            return Err(incompatible(format!(
                "tile_size={} is not a multiple of 16; libtiff refuses those with \
                 'tile size not a multiple of 16'",
                p.tile_size
            ))
            .with_suggestion("Use 16, 32, 64, 128, 256 or 512"));
        }
    }
    if let Some(b) = p.bit_depth {
        if !matches!(b, 1 | 2 | 4 | 8 | 16) {
            return Err(out_of_range(
                "bit_depth",
                b,
                "1, 2, 4, 8 (libvips tiffsave `bitdepth`) or 16 (a ushort input image)",
            ));
        }
    }
    if matches!(p.bit_depth, Some(1 | 2 | 4)) && p.predictor != TiffPredictor::None {
        return Err(incompatible(format!(
            "bit_depth={} cannot be combined with the {} predictor: differencing is defined \
             for whole-byte samples only, and libtiff refuses it with 'Horizontal \
             differencing \"Predictor\" not supported with 1-bit samples'",
            p.bit_depth.unwrap_or(0),
            predictor_nickname(p.predictor)
        ))
        .with_suggestion("Set the predictor to none for sub-byte bit depths"));
    }
    if p.compression == TiffCompression::CcittFax4 && p.bit_depth != Some(1) {
        return Err(incompatible(
            "CCITT Group 4 stores one bit per sample; libtiff refuses anything else with \
             'Bits/sample must be 1 for Group 3/4 encoding/decoding'",
        )
        .with_suggestion("Set bit_depth = 1 for Group 4, or choose LZW/Deflate"));
    }
    Ok(())
}

/// Checks that need the samples in hand.
fn validate_against_samples(p: &TiffParams, r: &Raster, frames: usize) -> DoResult<()> {
    let is_u8 = matches!(r.samples, Samples::U8(_));
    let is_u16 = matches!(r.samples, Samples::U16(_));
    let is_f32 = matches!(r.samples, Samples::F32(_));

    match p.bit_depth {
        Some(16) => {
            if !is_u16 {
                return Err(incompatible(format!(
                    "bit_depth=16 needs 16-bit samples, but the image carries {} samples; \
                     libvips writes 16-bit TIFF by saving a ushort image, and this adapter \
                     does not widen 8-bit data and call the result 16-bit",
                    sample_name(r)
                ))
                .with_suggestion("Set bit_depth = None to keep the source precision"));
            }
        }
        Some(b @ (1 | 2 | 4)) => {
            if !(is_u8 && r.channels == 1 && matches!(r.model, PixelModel::Gray)) {
                return Err(incompatible(format!(
                    "bit_depth={b} needs a single-band 8-bit greyscale image; this one is \
                     {} with {} channel(s) and {} samples. libvips prints 'can only set \
                     bitdepth for 1-band uchar and 3-band float lab -- disabling bitdepth' \
                     and writes 8 bits, so the request cannot be honoured silently",
                    model_name(r.model),
                    r.channels,
                    sample_name(r)
                ))
                .with_suggestion("Convert to greyscale first, or set bit_depth = 8 / None"));
            }
        }
        Some(8) if !is_u8 => {
            return Err(incompatible(format!(
                "bit_depth=8 was requested but the image carries {} samples; reducing \
                     precision is the pipeline's explicit step, not a side effect of the \
                     TIFF writer",
                sample_name(r)
            ))
            .with_suggestion("Set bit_depth = None to keep the source precision"));
        }
        _ => {}
    }

    if quality_applies(p.compression) && !is_u8 {
        return Err(incompatible(format!(
            "{}-in-TIFF stores 8-bit samples only, and this image carries {} samples",
            compression_nickname(p.compression),
            sample_name(r)
        ))
        .with_suggestion("Choose LZW, Deflate or ZSTD to keep the source precision"));
    }
    if p.compression == TiffCompression::CcittFax4
        && !(r.channels == 1 && matches!(r.model, PixelModel::Gray))
    {
        return Err(incompatible(
            "CCITT Group 4 is a bilevel scheme and needs a single-band greyscale image",
        )
        .with_suggestion("Convert to greyscale first, or choose LZW/Deflate"));
    }
    if p.predictor == TiffPredictor::Float && !is_f32 {
        return Err(incompatible(format!(
            "the floating-point predictor is defined for float samples; this image carries \
             {} samples",
            sample_name(r)
        ))
        .with_suggestion("Use the horizontal predictor for integer samples"));
    }
    if p.predictor != TiffPredictor::None && is_f32 && p.predictor != TiffPredictor::Float {
        return Err(incompatible(
            "the horizontal predictor is defined for integer samples; float samples need \
             the float predictor or none",
        ));
    }
    if p.premultiplied_alpha && !r.has_alpha() {
        return Err(incompatible(
            "premultiplied_alpha was requested but the image has no alpha channel",
        )
        .with_suggestion("Turn it off, or supply an image with alpha"));
    }
    if frames > 1 {
        if p.pages != MultiImagePolicy::PreserveAll {
            return Err(incompatible(format!(
                "{} pages were supplied but the multi-image policy is {:?}; the page to \
                 write must be selected before the encoder is called",
                frames, p.pages
            ))
            .with_suggestion("Use PreserveAll to write every page as an IFD"));
        }
        if p.pyramid {
            return Err(incompatible(
                "libvips writes pyramid layers as extra IFDs, which collides with a \
                 multi-page save: the reader could not tell pages from resolution levels",
            )
            .with_suggestion("Write a single-page pyramid, or a multi-page file without one"));
        }
    }
    Ok(())
}

fn sample_name(r: &Raster) -> &'static str {
    match r.samples {
        Samples::U8(_) => "8-bit",
        Samples::U16(_) => "16-bit",
        Samples::F32(_) => "32-bit float",
    }
}

fn model_name(m: PixelModel) -> &'static str {
    match m {
        PixelModel::Gray => "greyscale",
        PixelModel::GrayAlpha => "greyscale+alpha",
        PixelModel::Rgb => "RGB",
        PixelModel::Rgba => "RGBA",
        PixelModel::Cmyk => "CMYK",
        PixelModel::Indexed => "indexed",
        PixelModel::Ycbcr => "YCbCr",
    }
}

impl Encoder for TiffEncoder {
    fn probe(&self) -> EngineInfo {
        let (available, version, reason, path) = match self.context.vips() {
            Ok(v) => {
                if v.has_operation("tiffsave_buffer") {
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
                            "this libvips build has no tiffsave_buffer operation (libtiff was \
                             not compiled in)"
                                .to_string(),
                        ),
                        Some(v.library_path().display().to_string()),
                    )
                }
            }
            Err(e) => (
                false,
                String::new(),
                Some(format!(
                    "libvips could not be loaded from {}: {}",
                    self.context.native_bin_dir.display(),
                    e.message
                )),
                None,
            ),
        };
        EngineInfo {
            id: EngineId::Libvips,
            name: "libvips tiffsave (libtiff)".to_string(),
            version,
            kind: EngineKind::InProcess,
            license: LIBVIPS_LICENSE.to_string(),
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
        let EncodeParams::Tiff(p) = params else {
            return Err(wrong_params(Format::Tiff));
        };
        check_cancel(cancel)?;
        validate(p)?;

        let frames = &input.sequence.frames;
        let first = frames
            .first()
            .ok_or_else(|| incompatible("TIFF output needs at least one page"))?;
        validate_against_samples(p, first, frames.len())?;

        let vips = self.context.vips()?;
        if !vips.has_operation("tiffsave_buffer") {
            return Err(DoError::new(
                ErrorCode::UnsupportedByEngine,
                "this libvips build has no tiffsave_buffer operation",
            )
            .with_detail(format!("libvips {}", vips.version_string()))
            .with_suggestion(
                "Re-run scripts/fetch-native.ps1 to install a libtiff-enabled bundle",
            ));
        }

        let mut notes: Vec<String> = Vec::new();
        check_cancel(cancel)?;

        // --- build the libvips image ---------------------------------------------------
        let multipage = frames.len() > 1;
        let (mut img, page_height) = if multipage {
            vips_util::sequence_to_toilet_roll(vips, frames)?
        } else {
            (
                vips_util::raster_to_image(vips, first)?,
                first.height as i32,
            )
        };

        let attached = vips_util::attach_metadata(&mut img, input.metadata)?;
        if let Some(d) = &input.density {
            vips_util::set_density(&mut img, d)?;
        }
        if let Some(o) = input.orientation {
            if o.is_valid() {
                img.set_int(vips_util::fields::ORIENTATION, o.0 as i32)?;
            }
        }

        // --- options -------------------------------------------------------------------
        let mut opts: Vec<String> = vec![
            format!(
                "{}={}",
                options::COMPRESSION,
                compression_nickname(p.compression)
            ),
            format!("{}={}", options::PREDICTOR, predictor_nickname(p.predictor)),
            format!("{}={}", options::TILE, p.tiled),
            format!("{}={}", options::PYRAMID, p.pyramid),
            format!("{}={}", options::BIGTIFF, p.bigtiff),
            format!("{}={}", options::PREMULTIPLY, p.premultiplied_alpha),
        ];
        if p.tiled {
            opts.push(format!("{}={}", options::TILE_WIDTH, p.tile_size));
            opts.push(format!("{}={}", options::TILE_HEIGHT, p.tile_size));
        }
        if quality_applies(p.compression) {
            opts.push(format!("{}={}", options::Q, p.quality));
        } else {
            notes.push(format!(
                "quality={} was not passed: libvips tiffsave reads `Q` for the jpeg and webp \
                 schemes only, and this file uses {}",
                p.quality,
                compression_nickname(p.compression)
            ));
        }
        if p.compression == TiffCompression::Webp {
            // WebP-in-TIFF has its own lossless switch; the app's TIFF contract treats
            // `webp` as a lossy scheme, so it is written lossy and said so.
            opts.push(format!("{}=false", options::LOSSLESS));
            notes.push(
                "WebP-in-TIFF was written in lossy mode (tiffsave `lossless=false`); \
                 TiffParams has no WebP-lossless switch, and TiffCompression::Webp is \
                 reported as a lossy scheme"
                    .to_string(),
            );
        }
        if p.level != 0 {
            opts.push(format!("{}={}", options::LEVEL, p.level));
        } else if level_applies(p.compression) {
            notes.push(format!(
                "level=0 means the engine default ({} for {})",
                if p.compression == TiffCompression::Zstd {
                    "9"
                } else {
                    "6"
                },
                compression_nickname(p.compression)
            ));
        }
        match p.bit_depth {
            Some(b @ (1 | 2 | 4)) => opts.push(format!("{}={}", options::BITDEPTH, b)),
            Some(16) => notes.push(
                "bit_depth=16 is not a tiffsave option: 16-bit output comes from saving a \
                 ushort image, which is what the supplied samples are"
                    .to_string(),
            ),
            _ => {}
        }
        if multipage {
            opts.push(format!("{}={}", options::PAGE_HEIGHT, page_height));
            notes.push(format!(
                "{} pages written as {} IFDs through tiffsave `page-height={}`; no page was \
                 dropped",
                frames.len(),
                frames.len(),
                page_height
            ));
        }

        let opt_string = opts.join(",");
        check_cancel(cancel)?;
        // libvips validates every option name and range; an unknown name is an error, so
        // no setting on this path can be silently dropped.
        let bytes = img.to_buffer(".tif", &opt_string)?;

        let mut out = Encoded::new(bytes, EngineId::Libvips, vips.version_string());
        out.note(format!(
            "tiffsave options used: {}",
            opt_string.replace(',', ", ")
        ));
        if is_sample_lossless(p.compression) {
            out.note(format!(
                "{} is a sample-lossless scheme: every {} sample is stored exactly. \
                 Verification reopens the file with the independent `tiff` crate.",
                compression_nickname(p.compression),
                sample_name(first)
            ));
        } else if p.compression == TiffCompression::CcittFax4 {
            out.note(
                "CCITT Group 4 is lossless only for data that was already bilevel; any grey \
                 level other than 0 and 255 was thresholded by the 1-bit conversion"
                    .to_string(),
            );
        } else {
            out.note(format!(
                "LOSSY: {} compression discards sample detail (Q={}). This output is NOT \
                 sample-lossless.",
                compression_nickname(p.compression),
                p.quality
            ));
        }
        if p.premultiplied_alpha {
            out.note(
                "alpha was premultiplied by tiffsave (`premultiply=true`); the association \
                 is written as ExtraSamples = associated alpha"
                    .to_string(),
            );
        }
        for n in notes {
            out.note(n);
        }

        // --- verify what the container actually kept -----------------------------------
        // Re-open the produced buffer with libvips' own loader and report what survived,
        // rather than assuming the saver honoured every blob.
        let written = vips.image_from_buffer(&out.bytes, "");
        let md = input.metadata;
        let kept = |field: &str| -> bool {
            written
                .as_ref()
                .map(|i| i.get_blob(field).is_some())
                .unwrap_or(false)
        };
        if md.icc.is_some() {
            if kept(vips_util::fields::ICC) {
                out.wrote(MetadataKind::Icc);
            } else {
                out.refused(
                    MetadataKind::Icc,
                    "libvips did not write an ICC profile into this TIFF",
                );
            }
        }
        if md.exif.is_some() {
            if kept(vips_util::fields::EXIF) {
                out.wrote(MetadataKind::Exif);
            } else {
                out.refused(
                    MetadataKind::Exif,
                    "libvips did not write the EXIF block into this TIFF",
                );
            }
        }
        if md.xmp.is_some() {
            if kept(vips_util::fields::XMP) {
                out.wrote(MetadataKind::Xmp);
            } else {
                out.refused(
                    MetadataKind::Xmp,
                    "libvips did not write an XMP packet into this TIFF",
                );
            }
        }
        if md.iptc.is_some() {
            if kept(vips_util::fields::IPTC) {
                out.wrote(MetadataKind::Iptc);
            } else {
                out.refused(
                    MetadataKind::Iptc,
                    "libvips did not write an IPTC-IIM block into this TIFF",
                );
            }
        }
        if !md.native_text.is_empty() {
            out.refused(
                MetadataKind::NativeText,
                "TIFF text tags are not written by this adapter; only the four standard \
                 metadata blocks are offered to tiffsave",
            );
        }
        for k in &attached {
            if !out.embedded.contains(k) && !out.not_embedded.iter().any(|(kk, _)| kk == k) {
                out.note(format!(
                    "{k:?} was attached to the libvips image; whether it survived could not be \
                     re-read from the output buffer"
                ));
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{never_cancel, MetadataBlobs};
    use do_raster::{ColorInfo, RasterSequence};
    use do_types::inspect::AlphaMode;

    fn ctx() -> CodecContext {
        CodecContext::discover_or_empty()
    }

    fn have_vips() -> bool {
        ctx()
            .vips_opt()
            .map(|v| v.has_operation("tiffsave_buffer"))
            .unwrap_or(false)
    }

    fn rgb8(w: u32, h: u32) -> Raster {
        let mut v = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                v.push((x * 7 % 256) as u8);
                v.push((y * 11 % 256) as u8);
                v.push(((x + y) * 3 % 256) as u8);
            }
        }
        Raster::new(
            w,
            h,
            3,
            PixelModel::Rgb,
            AlphaMode::None,
            do_types::capability::SamplePrecision::Int8,
            Samples::U8(v),
            ColorInfo::default(),
        )
        .unwrap()
    }

    fn gray8(w: u32, h: u32) -> Raster {
        let v: Vec<u8> = (0..w * h).map(|i| (i % 256) as u8).collect();
        Raster::new(
            w,
            h,
            1,
            PixelModel::Gray,
            AlphaMode::None,
            do_types::capability::SamplePrecision::Int8,
            Samples::U8(v),
            ColorInfo::default(),
        )
        .unwrap()
    }

    fn rgb16(w: u32, h: u32) -> Raster {
        let mut v = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                v.push((x * 257 % 65536) as u16);
                v.push((y * 513 % 65536) as u16);
                v.push(((x * y) % 65536) as u16);
            }
        }
        Raster::new(
            w,
            h,
            3,
            PixelModel::Rgb,
            AlphaMode::None,
            do_types::capability::SamplePrecision::Int16,
            Samples::U16(v),
            ColorInfo::default(),
        )
        .unwrap()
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

    fn encode(r: RasterSequence, p: TiffParams) -> DoResult<Encoded> {
        let md = MetadataBlobs::default();
        let input = EncodeInput::new(&r, &md);
        TiffEncoder::new(&ctx()).encode(&input, &EncodeParams::Tiff(p), &never_cancel())
    }

    #[test]
    fn probe_reports_libvips_or_says_why_not() {
        // libvips is a process-wide singleton (`Vips::load` ignores the directory once an
        // instance exists), so a bogus bundle path does not make the probe unavailable.
        // What must hold is that `available` follows the process's real libvips.
        let p = TiffEncoder::new(&CodecContext::new("Z:/no/such/dir")).probe();
        assert_eq!(p.id, EngineId::Libvips);
        match do_vips::Vips::get() {
            Some(v) => {
                assert!(p.available);
                assert_eq!(p.version, v.version_string());
                assert!(p.unavailable_reason.is_none());
            }
            None => {
                assert!(!p.available);
                assert!(p.unavailable_reason.is_some());
            }
        }
    }

    #[test]
    fn nicknames_are_the_libvips_enum_nicknames() {
        assert_eq!(compression_nickname(TiffCompression::Lzw), "lzw");
        assert_eq!(compression_nickname(TiffCompression::PackBits), "packbits");
        assert_eq!(
            compression_nickname(TiffCompression::CcittFax4),
            "ccittfax4"
        );
        assert_eq!(predictor_nickname(TiffPredictor::Horizontal), "horizontal");
    }

    #[test]
    fn a_level_on_a_scheme_without_one_is_refused() {
        let e = validate(&TiffParams {
            compression: TiffCompression::Lzw,
            level: 6,
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(validate(&TiffParams {
            compression: TiffCompression::Deflate,
            level: 6,
            ..Default::default()
        })
        .is_ok());
        let e = validate(&TiffParams {
            compression: TiffCompression::Deflate,
            level: 15,
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::ParameterOutOfRange);
        assert!(validate(&TiffParams {
            compression: TiffCompression::Zstd,
            level: 15,
            ..Default::default()
        })
        .is_ok());
    }

    #[test]
    fn a_tile_size_libtiff_would_reject_is_refused_here_first() {
        let e = validate(&TiffParams {
            tiled: true,
            tile_size: 100,
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.message.contains("multiple of 16"));
        assert!(validate(&TiffParams {
            tiled: true,
            tile_size: 256,
            ..Default::default()
        })
        .is_ok());
    }

    #[test]
    fn a_predictor_with_sub_byte_samples_is_refused() {
        for bits in [1u8, 2, 4] {
            let e = validate(&TiffParams {
                bit_depth: Some(bits),
                predictor: TiffPredictor::Horizontal,
                ..Default::default()
            })
            .unwrap_err();
            assert_eq!(
                e.code,
                ErrorCode::IncompatibleParameters,
                "bit_depth={bits}"
            );
            assert!(validate(&TiffParams {
                bit_depth: Some(bits),
                predictor: TiffPredictor::None,
                ..Default::default()
            })
            .is_ok());
        }
        // Whole-byte depths are unaffected.
        assert!(validate(&TiffParams {
            bit_depth: Some(8),
            predictor: TiffPredictor::Horizontal,
            ..Default::default()
        })
        .is_ok());
    }

    #[test]
    fn group4_without_one_bit_samples_is_refused() {
        let e = validate(&TiffParams {
            compression: TiffCompression::CcittFax4,
            predictor: TiffPredictor::None,
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.message.contains("one bit per sample"));
        // With 1-bit samples and no predictor it passes the parameter checks.
        assert!(validate(&TiffParams {
            compression: TiffCompression::CcittFax4,
            bit_depth: Some(1),
            predictor: TiffPredictor::None,
            ..Default::default()
        })
        .is_ok());
    }

    #[test]
    fn a_bitdepth_libvips_would_silently_disable_is_refused() {
        let r = rgb8(16, 8);
        let e = validate_against_samples(
            &TiffParams {
                bit_depth: Some(4),
                ..Default::default()
            },
            &r,
            1,
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.message.contains("1-band uchar"));
        // The same request against a one-band 8-bit image is fine.
        assert!(validate_against_samples(
            &TiffParams {
                bit_depth: Some(4),
                ..Default::default()
            },
            &gray8(16, 8),
            1,
        )
        .is_ok());
    }

    #[test]
    fn sixteen_bit_output_is_not_invented_from_eight_bit_input() {
        let e = validate_against_samples(
            &TiffParams {
                bit_depth: Some(16),
                ..Default::default()
            },
            &rgb8(8, 8),
            1,
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(validate_against_samples(
            &TiffParams {
                bit_depth: Some(16),
                ..Default::default()
            },
            &rgb16(8, 8),
            1,
        )
        .is_ok());
    }

    #[test]
    fn lossy_schemes_refuse_sixteen_bit_samples() {
        for c in [TiffCompression::Jpeg, TiffCompression::Webp] {
            let e = validate_against_samples(
                &TiffParams {
                    compression: c,
                    ..Default::default()
                },
                &rgb16(8, 8),
                1,
            )
            .unwrap_err();
            assert_eq!(e.code, ErrorCode::IncompatibleParameters, "{c:?}");
        }
    }

    #[test]
    fn a_multipage_request_with_a_single_page_policy_is_refused() {
        let e = validate_against_samples(
            &TiffParams {
                pages: MultiImagePolicy::SelectIndex,
                ..Default::default()
            },
            &rgb8(8, 8),
            3,
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
    }

    #[test]
    fn lossless_schemes_are_named_honestly() {
        assert!(is_sample_lossless(TiffCompression::Lzw));
        assert!(is_sample_lossless(TiffCompression::Deflate));
        assert!(is_sample_lossless(TiffCompression::Zstd));
        assert!(is_sample_lossless(TiffCompression::PackBits));
        assert!(is_sample_lossless(TiffCompression::None));
        assert!(!is_sample_lossless(TiffCompression::Jpeg));
        assert!(!is_sample_lossless(TiffCompression::Webp));
        assert!(!is_sample_lossless(TiffCompression::CcittFax4));
    }

    #[test]
    fn wrong_params_variant_is_a_programming_error() {
        let r = seq(vec![rgb8(4, 4)]);
        let md = MetadataBlobs::default();
        let input = EncodeInput::new(&r, &md);
        let e = TiffEncoder::new(&ctx())
            .encode(
                &input,
                &EncodeParams::Png(Default::default()),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Internal);
    }

    #[test]
    fn lzw_and_deflate_write_a_readable_tiff() {
        if !have_vips() {
            eprintln!("skipped: libvips tiffsave_buffer is not available");
            return;
        }
        for c in [
            TiffCompression::None,
            TiffCompression::Lzw,
            TiffCompression::Deflate,
            TiffCompression::PackBits,
            TiffCompression::Zstd,
        ] {
            let out = encode(
                seq(vec![rgb8(32, 16)]),
                TiffParams {
                    compression: c,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{c:?}: {e:?}"));
            assert_eq!(&out.bytes[..2], b"II", "{c:?}: not a little-endian TIFF");
            // The independent `tiff` crate must be able to read it.
            let mut d = tiff::decoder::Decoder::new(std::io::Cursor::new(&out.bytes))
                .unwrap_or_else(|e| panic!("{c:?}: independent reader failed: {e}"));
            let (w, h) = d.dimensions().unwrap();
            assert_eq!((w, h), (32, 16), "{c:?}");
        }
    }

    /// A corpus PNG decoded to a raster, for the fixtures that carry facts no synthetic
    /// image can (the hidden RGB under alpha 0, in particular).
    fn png_raster(name: &str) -> Raster {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/generated")
            .canonicalize()
            .expect("fixtures directory");
        let bytes = std::fs::read(dir.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        let limits = do_types::capability::ResourceLimits::default();
        let (header, frames) =
            crate::png_io::decode_frames(&bytes, &limits, &never_cancel()).unwrap();
        crate::png_io::frame_to_raster(&header, &frames[0]).unwrap()
    }

    /// Read a single-page TIFF back with the pure-Rust `tiff` crate — a reader that shares
    /// no code with libvips or libtiff — and return its samples.
    fn reopen_independently(bytes: &[u8]) -> (u32, u32, do_raster::Samples) {
        use tiff::decoder::DecodingResult;
        let mut d = tiff::decoder::Decoder::new(std::io::Cursor::new(bytes))
            .expect("the independent `tiff` crate must be able to open this file");
        let (w, h) = d.dimensions().unwrap();
        let samples = match d.read_image().expect("independent decode failed") {
            DecodingResult::U8(v) => do_raster::Samples::U8(v),
            DecodingResult::U16(v) => do_raster::Samples::U16(v),
            other => panic!("unexpected sample type from the independent reader: {other:?}"),
        };
        (w, h, samples)
    }

    #[test]
    fn the_lossless_schemes_are_sample_exact_at_eight_and_sixteen_bits() {
        if !have_vips() {
            eprintln!("skipped: libvips tiffsave_buffer is not available");
            return;
        }
        // `none`, `lzw`, `deflate` and `packbits` are the schemes the independent `tiff`
        // crate can read back (its `CompressionMethod` has no ZSTD), so those four are
        // checked sample-by-sample by a reader that shares no code with libtiff. ZSTD is
        // checked separately below through libvips' own loader.
        for c in [
            TiffCompression::None,
            TiffCompression::Lzw,
            TiffCompression::Deflate,
            TiffCompression::PackBits,
        ] {
            for source in [rgb8(37, 19), rgb16(37, 19)] {
                let sixteen = matches!(source.samples, Samples::U16(_));
                let out = encode(
                    seq(vec![source.clone()]),
                    TiffParams {
                        compression: c,
                        // The float predictor is for float samples; both sources here are
                        // integer, so the horizontal predictor is the correct one.
                        predictor: TiffPredictor::Horizontal,
                        ..Default::default()
                    },
                )
                .unwrap_or_else(|e| panic!("{c:?} {}-bit: {e:?}", if sixteen { 16 } else { 8 }));
                let (w, h, back) = reopen_independently(&out.bytes);
                assert_eq!((w, h), (source.width, source.height), "{c:?}");
                assert_eq!(
                    back,
                    source.samples,
                    "{c:?} at {} bits is not sample-exact",
                    if sixteen { 16 } else { 8 }
                );
                assert!(
                    out.notes.iter().any(|n| n.contains("sample-lossless")),
                    "{c:?}: the lossless claim is not stated: {:?}",
                    out.notes
                );
            }
        }

        // ZSTD: the independent crate cannot read it, so the claim is checked with
        // libvips' own loader instead — and the test says so rather than skipping quietly.
        let source = rgb16(37, 19);
        let out = encode(
            seq(vec![source.clone()]),
            TiffParams {
                compression: TiffCompression::Zstd,
                level: 9,
                ..Default::default()
            },
        )
        .unwrap();
        let vips = ctx().vips().unwrap();
        let img = vips.image_from_buffer(&out.bytes, "").unwrap();
        let back = vips_util::image_to_raster(&img, None).unwrap();
        assert_eq!(
            back.samples, source.samples,
            "ZSTD-compressed TIFF is not sample-exact (reopened with libvips, not an \
             independent reader — the `tiff` crate has no ZSTD support)"
        );
    }

    #[test]
    fn alpha_and_the_rgb_hidden_under_it_survive_a_lossless_tiff_round_trip() {
        if !have_vips() {
            eprintln!("skipped: libvips tiffsave_buffer is not available");
            return;
        }
        // The corpus fixture stores RGB (128, x, y) under alpha 0. A writer that
        // "optimises" fully transparent pixels destroys that, and nothing about the
        // visible image would show it.
        let source = png_raster("rgba_hidden_rgb_under_alpha0_128.png");
        assert!(source.has_alpha(), "the fixture must carry alpha");
        assert!(
            matches!(source.samples, Samples::U8(_)),
            "the fixture is 8-bit RGBA"
        );
        let transparent = match &source.samples {
            Samples::U8(v) => v.chunks_exact(4).filter(|p| p[3] == 0).count(),
            _ => 0,
        };
        assert!(transparent > 0, "the fixture has no transparent pixels");

        for c in [TiffCompression::Lzw, TiffCompression::Deflate] {
            let out = encode(
                seq(vec![source.clone()]),
                TiffParams {
                    compression: c,
                    // premultiply would multiply the hidden RGB away legitimately; this
                    // test is about the default, which must not touch it.
                    premultiplied_alpha: false,
                    ..Default::default()
                },
            )
            .unwrap();
            let (w, h, back) = reopen_independently(&out.bytes);
            assert_eq!((w, h), (source.width, source.height));
            assert_eq!(
                back, source.samples,
                "{c:?}: alpha or the RGB hidden under alpha 0 changed"
            );
        }
    }

    #[test]
    fn premultiplying_alpha_is_a_real_change_and_is_reported_as_one() {
        if !have_vips() {
            eprintln!("skipped: libvips tiffsave_buffer is not available");
            return;
        }
        let source = png_raster("rgba_hidden_rgb_under_alpha0_128.png");
        let plain = encode(
            seq(vec![source.clone()]),
            TiffParams {
                compression: TiffCompression::Lzw,
                ..Default::default()
            },
        )
        .unwrap();
        let prem = encode(
            seq(vec![source.clone()]),
            TiffParams {
                compression: TiffCompression::Lzw,
                premultiplied_alpha: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_ne!(
            prem.bytes, plain.bytes,
            "premultiply=true did not reach tiffsave"
        );
        assert!(
            prem.notes.iter().any(|n| n.contains("premultiplied")),
            "the sample change must be reported: {:?}",
            prem.notes
        );
        // And it really is the samples that changed, not just a tag.
        let (_, _, back) = reopen_independently(&prem.bytes);
        assert_ne!(back, source.samples);
    }

    #[test]
    fn a_lossy_scheme_is_not_sample_exact_and_never_claims_to_be() {
        if !have_vips() {
            eprintln!("skipped: libvips tiffsave_buffer is not available");
            return;
        }
        let source = png_raster("noise_rgb_512.png");
        let out = encode(
            seq(vec![source.clone()]),
            TiffParams {
                compression: TiffCompression::Jpeg,
                quality: 60,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            out.notes.iter().any(|n| n.starts_with("LOSSY")),
            "{:?}",
            out.notes
        );
        assert!(
            !out.notes
                .iter()
                .any(|n| n.contains("is a sample-lossless scheme")),
            "a JPEG-in-TIFF must never be described as sample-lossless: {:?}",
            out.notes
        );
        assert!(
            out.notes
                .iter()
                .any(|n| n.contains("NOT \nsample-lossless") || n.contains("NOT sample-lossless")),
            "the lossy note must say so in as many words: {:?}",
            out.notes
        );
        // Quality must actually reach the encoder.
        let out90 = encode(
            seq(vec![source.clone()]),
            TiffParams {
                compression: TiffCompression::Jpeg,
                quality: 90,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            out90.bytes.len() > out.bytes.len(),
            "Q=90 ({} bytes) is not larger than Q=60 ({} bytes), so `Q` did not reach tiffsave",
            out90.bytes.len(),
            out.bytes.len()
        );
    }

    #[test]
    fn every_advertised_option_changes_the_output() {
        if !have_vips() {
            eprintln!("skipped: libvips tiffsave_buffer is not available");
            return;
        }
        let source = png_raster("noise_rgb_512.png");
        let base_params = TiffParams::default();
        let base = encode(seq(vec![source.clone()]), base_params.clone())
            .unwrap()
            .bytes;

        let variants: Vec<(&str, TiffParams)> = vec![
            (
                "compression=none",
                TiffParams {
                    compression: TiffCompression::None,
                    ..base_params.clone()
                },
            ),
            (
                "compression=deflate",
                TiffParams {
                    compression: TiffCompression::Deflate,
                    ..base_params.clone()
                },
            ),
            (
                "compression=zstd",
                TiffParams {
                    compression: TiffCompression::Zstd,
                    ..base_params.clone()
                },
            ),
            (
                "predictor=none",
                TiffParams {
                    predictor: TiffPredictor::None,
                    ..base_params.clone()
                },
            ),
            (
                "tiled",
                TiffParams {
                    tiled: true,
                    tile_size: 128,
                    ..base_params.clone()
                },
            ),
            (
                "pyramid",
                TiffParams {
                    tiled: true,
                    tile_size: 128,
                    pyramid: true,
                    ..base_params.clone()
                },
            ),
            (
                "bigtiff",
                TiffParams {
                    bigtiff: true,
                    ..base_params.clone()
                },
            ),
            (
                "level=9 (deflate)",
                TiffParams {
                    compression: TiffCompression::Deflate,
                    level: 9,
                    ..base_params.clone()
                },
            ),
        ];
        for (what, p) in variants {
            let out =
                encode(seq(vec![source.clone()]), p).unwrap_or_else(|e| panic!("{what}: {e:?}"));
            assert_ne!(out.bytes, base, "{what} did not change the output");
        }

        // `bitdepth` needs a one-band 8-bit image, so it is exercised on the greyscale
        // fixture rather than the RGB one.
        let gray = png_raster("gradient_gray8_256x32.png");
        let g8 = encode(seq(vec![gray.clone()]), base_params.clone())
            .unwrap()
            .bytes;
        for bits in [1u8, 2, 4] {
            // Sub-byte samples and a predictor cannot be combined (see the module
            // documentation); asking for both is refused rather than silently fixed.
            let e = encode(
                seq(vec![gray.clone()]),
                TiffParams {
                    bit_depth: Some(bits),
                    predictor: TiffPredictor::Horizontal,
                    ..base_params.clone()
                },
            )
            .unwrap_err();
            assert_eq!(e.code, ErrorCode::IncompatibleParameters, "bitdepth={bits}");
            let out = encode(
                seq(vec![gray.clone()]),
                TiffParams {
                    bit_depth: Some(bits),
                    predictor: TiffPredictor::None,
                    ..base_params.clone()
                },
            )
            .unwrap_or_else(|e| panic!("bitdepth={bits}: {e:?}"));
            assert_ne!(out.bytes, g8, "bitdepth={bits} did not change the output");
            assert!(
                out.notes.iter().any(|n| n.contains("bitdepth")),
                "bitdepth={bits} is not in the options note: {:?}",
                out.notes
            );
        }
    }

    #[test]
    fn a_requested_orientation_really_reaches_the_orientation_tag() {
        if !have_vips() {
            eprintln!("skipped: libvips tiffsave_buffer is not available");
            return;
        }
        // The adapter sets libvips' `orientation` field before saving. Whether tiffsave
        // turns that into TIFF tag 274 is libvips' business, so it is read back out of the
        // produced file's IFD with this crate's own directory reader rather than assumed.
        let md = MetadataBlobs::default();
        let seq = seq(vec![rgb8(16, 8)]);
        let mut input = EncodeInput::new(&seq, &md);
        input.orientation = Some(do_types::geometry::Orientation(6));
        let out = TiffEncoder::new(&ctx())
            .encode(
                &input,
                &EncodeParams::Tiff(TiffParams::default()),
                &never_cancel(),
            )
            .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("oriented.tif");
        std::fs::write(&f, &out.bytes).unwrap();
        let dirs = crate::decode_tiff::read_directories(&f, 16).unwrap();
        assert_eq!(
            dirs[0].orientation, 6,
            "the requested orientation did not reach TIFF tag 274"
        );
        // The tag is genuinely present, not the specification's default, and an inspection
        // of the written file reports it. `orientation_tagged` is what separates the two;
        // libvips' own `orientation` field says 1 for an untagged page.
        assert_eq!(dirs[0].orientation_tagged, Some(6));
        let info = crate::api::Decoder::inspect(
            &crate::decode_tiff::TiffDecoder::discover(),
            &f,
            &do_types::capability::ResourceLimits::default(),
        )
        .unwrap();
        assert_eq!(
            info.orientation,
            Some(do_types::geometry::Orientation(6)),
            "inspect did not report the tag that is in the file"
        );
    }

    #[test]
    fn a_multipage_encode_keeps_every_page() {
        if !have_vips() {
            eprintln!("skipped: libvips tiffsave_buffer is not available");
            return;
        }
        let pages = vec![rgb8(24, 12), rgb8(24, 12), rgb8(24, 12)];
        let out = encode(seq(pages), TiffParams::default()).unwrap();
        let mut d = tiff::decoder::Decoder::new(std::io::Cursor::new(&out.bytes)).unwrap();
        let mut n = 1;
        while d.more_images() {
            d.next_image().unwrap();
            n += 1;
        }
        assert_eq!(n, 3, "a 3-page TIFF must round-trip as 3 IFDs");
        assert!(out.notes.iter().any(|s| s.contains("page-height")));
    }
}
