//! Reopen an encoded artifact with an **independent** decoder and compare samples exactly.
//!
//! # Why a second decoder
//!
//! Asking the library that wrote a file whether the file is correct proves very little: a
//! symmetric bug is invisible to it. Every check here therefore decodes the artifact with
//! an engine that shares no code with the encoder:
//!
//! | Written by | Reopened by | Shares code with the encoder |
//! |---|---|---|
//! | MozJPEG (`ffi_mozjpeg`) / Jpegli (`cjpegli`) | libvips `jpegload` | no |
//! | `png` crate + OxiPNG | libvips `pngload` (libpng + zlib) | no |
//! | libwebp (`ffi_webp`) | `image-webp` (pure Rust) | no |
//! | libjxl (`ffi_jxl`) / `cjxl` | `jxl-oxide` (pure Rust) | no |
//! | `avifenc` (aom) | libvips `heifload` (libheif + aom **decoder**) | decoder only |
//! | libvips `tiffsave` | `tiff` crate (pure Rust) | no |
//! | libvips `gifsave` (cgif) | `gif` crate (pure Rust) | no |
//! | `heif-enc` (x265) | libvips `heifload` (libde265) | no |
//!
//! AVIF is the one imperfect row: aom is used to encode and libheif's *decoder* path is
//! also aom in this bundle. That is recorded in [`Verification::notes`] rather than being
//! quietly claimed as independent.
//!
//! # What "sample-exact" means here
//!
//! Comparison happens at the **source's native precision** — 8-bit sources are compared as
//! `u8`, 16-bit as `u16`, float as `f32` — and covers every channel, alpha included. It
//! also covers the RGB *under fully transparent pixels*, which several optimisers are free
//! to rewrite; [`Verification::hidden_rgb_mismatches`] reports those separately so a
//! failure can be attributed. Nothing is normalised, scaled or rounded before the compare.

use crate::api::check_cancel;
use crate::context::CodecContext;
use crate::pixels;
use crate::vips_util;
use do_raster::{ColorInfo, Raster, Samples};
use do_types::capability::{ResourceLimits, SamplePrecision};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::inspect::AlphaMode;
use std::io::Cursor;

/// Outcome of reopening an artifact and comparing it with the samples that were encoded.
#[derive(Debug, Clone, PartialEq)]
pub struct Verification {
    /// Format of the artifact that was checked.
    pub format: Format,
    /// Engine that re-read the artifact (never the one that wrote it).
    pub verified_by: EngineId,
    /// Geometry as the independent decoder saw it.
    pub width: u32,
    /// Height as the independent decoder saw it.
    pub height: u32,
    /// Channel count as the independent decoder saw it.
    pub channels: u8,
    /// Precision the comparison was performed at.
    pub precision: SamplePrecision,
    /// Number of samples that differ from the source.
    pub mismatched_samples: u64,
    /// Largest absolute difference, in the units of `precision`.
    pub max_abs_difference: f64,
    /// Of the mismatches, how many are colour samples underneath a fully transparent
    /// pixel. These are invisible but still a lossless-contract violation.
    pub hidden_rgb_mismatches: u64,
    /// True when nothing at all differs.
    pub sample_exact: bool,
    /// Honest notes (independence caveats, precision conversions, …).
    pub notes: Vec<String>,
}

impl Verification {
    /// Turn a failed verification into the structured error the pipeline reports.
    pub fn into_result(self) -> DoResult<Verification> {
        if self.sample_exact {
            return Ok(self);
        }
        Err(DoError::new(
            ErrorCode::VerificationFailed,
            format!(
                "{} output is not sample-exact: {} of the samples differ (largest difference {})",
                self.format.display_name(),
                self.mismatched_samples,
                self.max_abs_difference
            ),
        )
        .with_detail(format!(
            "reopened with {:?}; {} of the mismatches are hidden RGB under alpha 0",
            self.verified_by, self.hidden_rgb_mismatches
        ))
        .with_suggestion(
            "Use a lossless mode, and keep the 'preserve transparent pixel colour' option on",
        ))
    }
}

/// Which engine would independently re-read `format`, if any.
///
/// `None` means this build has no second opinion for that container, so a lossless claim
/// about it cannot be verified and must not be made.
pub fn independent_engine(format: Format) -> Option<EngineId> {
    Some(match format {
        Format::Jpeg | Format::Png | Format::Apng | Format::Avif | Format::Heif => {
            EngineId::Libvips
        }
        Format::Webp => EngineId::ImageCrate,
        Format::Jxl => EngineId::JxlOxide,
        Format::Tiff => EngineId::ImageCrate,
        Format::Gif => EngineId::GifCrate,
        Format::Bmp | Format::Ico | Format::Qoi | Format::Pnm | Format::Tga => EngineId::Libvips,
        Format::Svg | Format::Psd | Format::Exr | Format::Jp2 | Format::CameraRaw => return None,
    })
}

/// Reopen `bytes` with the independent decoder for `format`, at native precision.
///
/// Multi-frame artifacts return their **first** frame only; use [`reopen_all`] when the
/// caller needs to check every frame, and never call this one on an animation without
/// saying so.
pub fn reopen(
    ctx: &CodecContext,
    format: Format,
    bytes: &[u8],
    limits: &ResourceLimits,
) -> DoResult<Raster> {
    let mut frames = reopen_all(ctx, format, bytes, limits, &|| false)?;
    if frames.is_empty() {
        return Err(DoError::new(
            ErrorCode::VerificationFailed,
            "the independent decoder produced no frames",
        ));
    }
    Ok(frames.remove(0))
}

/// Reopen every frame of `bytes` with the independent decoder for `format`.
pub fn reopen_all(
    ctx: &CodecContext,
    format: Format,
    bytes: &[u8],
    limits: &ResourceLimits,
    cancel: &dyn Fn() -> bool,
) -> DoResult<Vec<Raster>> {
    check_cancel(cancel)?;
    match independent_engine(format) {
        None => Err(DoError::new(
            ErrorCode::UnsupportedByEngine,
            format!(
                "this build has no decoder independent of the {} encoder, so its output cannot be verified",
                format.display_name()
            ),
        )),
        Some(EngineId::JxlOxide) => reopen_jxl(bytes, limits),
        Some(EngineId::ImageCrate) if format == Format::Webp => reopen_webp(bytes, limits),
        Some(EngineId::ImageCrate) if format == Format::Tiff => reopen_tiff(bytes, limits),
        Some(EngineId::GifCrate) => reopen_gif(bytes, limits),
        _ => reopen_with_vips(ctx, format, bytes, limits, cancel),
    }
}

/// Reopen with libvips, which is an independent implementation for every format above
/// except the ones routed elsewhere.
fn reopen_with_vips(
    ctx: &CodecContext,
    format: Format,
    bytes: &[u8],
    limits: &ResourceLimits,
    cancel: &dyn Fn() -> bool,
) -> DoResult<Vec<Raster>> {
    let vips = ctx.vips()?;
    // `n=-1` asks libvips for every page, but only the loaders that actually have a page
    // concept accept the option — `pngload` rejects it outright ("no property named `n'").
    // Passing it unconditionally would turn every still verification into a failure.
    let options = match format {
        Format::Avif | Format::Heif | Format::Tiff | Format::Gif | Format::Webp => "n=-1",
        _ => "",
    };
    let img = vips
        .image_from_buffer(bytes, options)
        .map_err(|e| verification_error(format, e))?;
    crate::limits::check_dimensions(img.width() as u64, img.height() as u64, limits)?;
    let page_height = img
        .get_int(vips_util::fields::PAGE_HEIGHT)
        .unwrap_or_else(|| img.height());
    let pages = vips_util::split_pages(&img, page_height)?;
    crate::limits::check_frames(pages.len() as u64, limits)?;
    let mut out = Vec::with_capacity(pages.len());
    for page in &pages {
        check_cancel(cancel)?;
        out.push(vips_util::image_to_raster(page, None)?);
    }
    Ok(out)
}

/// Reopen a JPEG XL with `jxl-oxide`, a pure-Rust decoder that shares nothing with libjxl.
fn reopen_jxl(bytes: &[u8], limits: &ResourceLimits) -> DoResult<Vec<Raster>> {
    let image = jxl_oxide::JxlImage::builder()
        .read(Cursor::new(bytes))
        .map_err(|e| verification_error(Format::Jxl, e.to_string()))?;
    crate::limits::check_dimensions(image.width() as u64, image.height() as u64, limits)?;
    let channels = image.pixel_format().channels() as u8;
    // libjxl records the *original* bit depth in the image header; matching it is what
    // makes the comparison happen at native precision rather than through floats.
    let bits = image.image_header().metadata.bit_depth.bits_per_sample();
    let frames = image.num_loaded_keyframes().max(1);
    crate::limits::check_frames(frames as u64, limits)?;

    let mut out = Vec::with_capacity(frames);
    for i in 0..frames {
        let render = image
            .render_frame(i)
            .map_err(|e| verification_error(Format::Jxl, e.to_string()))?;
        let mut stream = render.stream();
        let (w, h, ch) = (stream.width(), stream.height(), stream.channels() as usize);
        let count = w as usize * h as usize * ch;
        let (samples, precision) = if bits <= 8 {
            let mut buf = vec![0u8; count];
            stream.write_to_buffer(&mut buf);
            (Samples::U8(buf), SamplePrecision::Int8)
        } else {
            let mut buf = vec![0u16; count];
            stream.write_to_buffer(&mut buf);
            (Samples::U16(buf), pixels::precision_for_bits(bits as u8))
        };
        let model = pixels::model_for_channels(ch as u8)?;
        let alpha = if pixels::model_has_alpha(model) {
            AlphaMode::Straight
        } else {
            AlphaMode::None
        };
        out.push(Raster::new(
            w,
            h,
            ch as u8,
            model,
            alpha,
            precision,
            samples,
            ColorInfo {
                icc: image.original_icc().map(|p| p.to_vec()),
                ..Default::default()
            },
        )?);
    }
    let _ = channels;
    Ok(out)
}

/// Reopen a WebP with `image-webp`, a pure-Rust decoder independent of libwebp.
fn reopen_webp(bytes: &[u8], limits: &ResourceLimits) -> DoResult<Vec<Raster>> {
    let mut dec = image_webp::WebPDecoder::new(Cursor::new(bytes))
        .map_err(|e| verification_error(Format::Webp, e.to_string()))?;
    let (w, h) = dec.dimensions();
    crate::limits::check_dimensions(w as u64, h as u64, limits)?;
    let channels: u8 = if dec.has_alpha() { 4 } else { 3 };
    let frames = if dec.is_animated() {
        dec.num_frames().max(1)
    } else {
        1
    };
    crate::limits::check_frames(frames as u64, limits)?;
    crate::limits::check_sequence(
        w as u64,
        h as u64,
        channels as u64,
        1,
        frames as u64,
        limits,
    )?;

    let size = dec
        .output_buffer_size()
        .ok_or_else(|| verification_error(Format::Webp, "output buffer size overflows"))?;
    let mut out = Vec::with_capacity(frames as usize);
    if dec.is_animated() {
        for _ in 0..frames {
            // An animated WebP is always decoded to RGBA by this crate.
            let mut buf = vec![0u8; w as usize * h as usize * 4];
            dec.read_frame(&mut buf)
                .map_err(|e| verification_error(Format::Webp, e.to_string()))?;
            out.push(pixels::raster_u8(w, h, 4, buf, ColorInfo::default())?);
        }
    } else {
        let mut buf = vec![0u8; size];
        dec.read_image(&mut buf)
            .map_err(|e| verification_error(Format::Webp, e.to_string()))?;
        out.push(pixels::raster_u8(
            w,
            h,
            channels,
            buf,
            ColorInfo::default(),
        )?);
    }
    Ok(out)
}

/// Reopen a TIFF with the `tiff` crate, independent of libvips/libtiff.
fn reopen_tiff(bytes: &[u8], limits: &ResourceLimits) -> DoResult<Vec<Raster>> {
    use tiff::decoder::DecodingResult;
    let mut dec = tiff::decoder::Decoder::new(Cursor::new(bytes))
        .map_err(|e| verification_error(Format::Tiff, e.to_string()))?;
    let mut out = Vec::new();
    loop {
        let (w, h) = dec
            .dimensions()
            .map_err(|e| verification_error(Format::Tiff, e.to_string()))?;
        crate::limits::check_dimensions(w as u64, h as u64, limits)?;
        let colortype = dec
            .colortype()
            .map_err(|e| verification_error(Format::Tiff, e.to_string()))?;
        let channels: u8 = match colortype {
            tiff::ColorType::Gray(_) => 1,
            tiff::ColorType::GrayA(_) => 2,
            tiff::ColorType::RGB(_) => 3,
            tiff::ColorType::RGBA(_) => 4,
            tiff::ColorType::CMYK(_) => 4,
            other => {
                return Err(verification_error(
                    Format::Tiff,
                    format!("the independent TIFF decoder cannot read {other:?}"),
                ))
            }
        };
        let image = dec
            .read_image()
            .map_err(|e| verification_error(Format::Tiff, e.to_string()))?;
        let (samples, precision) = match image {
            DecodingResult::U8(v) => (Samples::U8(v), SamplePrecision::Int8),
            DecodingResult::U16(v) => (Samples::U16(v), SamplePrecision::Int16),
            DecodingResult::F32(v) => (Samples::F32(v), SamplePrecision::Float32),
            other => {
                return Err(verification_error(
                    Format::Tiff,
                    format!("unsupported TIFF sample type {other:?} in the verifier"),
                ))
            }
        };
        let model = if matches!(colortype, tiff::ColorType::CMYK(_)) {
            do_types::capability::PixelModel::Cmyk
        } else {
            pixels::model_for_channels(channels)?
        };
        let alpha = if pixels::model_has_alpha(model) {
            AlphaMode::Straight
        } else {
            AlphaMode::None
        };
        out.push(Raster::new(
            w,
            h,
            channels,
            model,
            alpha,
            precision,
            samples,
            ColorInfo::default(),
        )?);
        crate::limits::check_frames(out.len() as u64, limits)?;
        if !dec.more_images() {
            break;
        }
        dec.next_image()
            .map_err(|e| verification_error(Format::Tiff, e.to_string()))?;
    }
    Ok(out)
}

/// Reopen a GIF with the `gif` crate, independent of libvips/cgif.
fn reopen_gif(bytes: &[u8], limits: &ResourceLimits) -> DoResult<Vec<Raster>> {
    let mut opts = gif::DecodeOptions::new();
    opts.set_color_output(gif::ColorOutput::RGBA);
    let mut dec = opts
        .read_info(Cursor::new(bytes))
        .map_err(|e| verification_error(Format::Gif, e.to_string()))?;
    let (cw, ch) = (dec.width() as u32, dec.height() as u32);
    crate::limits::check_dimensions(cw as u64, ch as u64, limits)?;

    let mut compositor = pixels::Compositor::new(cw, ch, 4);
    let mut out = Vec::new();
    while let Some(frame) = dec
        .read_next_frame()
        .map_err(|e| verification_error(Format::Gif, e.to_string()))?
    {
        let presented = compositor.draw(
            &frame.buffer,
            frame.left as u32,
            frame.top as u32,
            frame.width as u32,
            frame.height as u32,
            true,
            match frame.dispose {
                gif::DisposalMethod::Background => "background",
                gif::DisposalMethod::Previous => "previous",
                _ => "none",
            },
        )?;
        out.push(pixels::raster_u8(
            cw,
            ch,
            4,
            presented,
            ColorInfo::default(),
        )?);
        crate::limits::check_frames(out.len() as u64, limits)?;
    }
    if out.is_empty() {
        return Err(verification_error(Format::Gif, "the GIF has no frames"));
    }
    Ok(out)
}

fn verification_error(format: Format, why: impl std::fmt::Display) -> DoError {
    DoError::new(
        ErrorCode::VerificationFailed,
        format!(
            "the independent {} decoder could not read the encoded output",
            format.display_name()
        ),
    )
    .with_detail(why.to_string())
}

/// Reopen `bytes` and compare it, sample for sample at native precision, with `source`.
///
/// This is the check behind every lossless claim. It fails — rather than reporting a
/// difference — when the geometry, channel count or precision do not match, because a
/// silent conversion at this point would hide exactly the bug it exists to catch.
pub fn verify_lossless(
    ctx: &CodecContext,
    format: Format,
    bytes: &[u8],
    source: &Raster,
    limits: &ResourceLimits,
) -> DoResult<Verification> {
    let engine = independent_engine(format).ok_or_else(|| {
        DoError::new(
            ErrorCode::UnsupportedByEngine,
            format!(
                "no independent decoder for {} in this build",
                format.display_name()
            ),
        )
    })?;
    let decoded = reopen(ctx, format, bytes, limits)?;
    let mut notes = Vec::new();
    if format == Format::Apng {
        notes.push(
            "libvips' pngload reads only an APNG's default image, so this check covers that              frame; the remaining frames are not independently verified"
                .to_string(),
        );
    }
    if format == Format::Avif {
        notes.push(
            "AVIF was re-read through libheif, which uses the same aom decoder family as the \
             encoder's library; the container, colour signalling and sample layout are \
             independently parsed, the AV1 entropy decode is not"
                .to_string(),
        );
    }
    let (mismatched, max_abs) = decoded.compare_exact(source)?;
    let hidden = hidden_rgb_mismatches(source, &decoded);
    Ok(Verification {
        format,
        verified_by: engine,
        width: decoded.width,
        height: decoded.height,
        channels: decoded.channels,
        precision: decoded.source_precision,
        mismatched_samples: mismatched,
        max_abs_difference: max_abs,
        hidden_rgb_mismatches: hidden,
        sample_exact: mismatched == 0,
        notes,
    })
}

/// Count differing colour samples that sit under a fully transparent pixel.
///
/// Returns 0 when the buffers have no alpha channel or do not line up.
fn hidden_rgb_mismatches(a: &Raster, b: &Raster) -> u64 {
    if !a.has_alpha() || a.channels != b.channels || a.samples.len() != b.samples.len() {
        return 0;
    }
    let ch = a.channels as usize;
    let alpha_index = ch - 1;
    let mut n = 0u64;
    for px in 0..(a.samples.len() / ch) {
        let base = px * ch;
        if a.samples.get_f64(base + alpha_index) != 0.0 {
            continue;
        }
        for c in 0..alpha_index {
            if a.samples.get_f64(base + c) != b.samples.get_f64(base + c) {
                n += 1;
            }
        }
    }
    n
}

/// Result of checking a JPEG XL against the JPEG it claims to reconstruct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconstructionCheck {
    /// True when the reconstructed stream is byte-for-byte the original.
    pub byte_identical: bool,
    /// BLAKE3 digest of the original JPEG.
    pub original_digest: String,
    /// BLAKE3 digest of the reconstructed JPEG.
    pub reconstructed_digest: String,
    /// Length of the reconstructed stream.
    pub reconstructed_bytes: u64,
    /// Engine that performed the reconstruction.
    pub reconstructed_by: EngineId,
}

/// Reconstruct the JPEG stored inside `jxl` and compare its **digest** with `original`.
///
/// The reconstruction is performed by `jxl-oxide`, which is a completely separate
/// implementation from the libjxl/`cjxl` side that wrote the file, so a matching digest is
/// real evidence rather than a tautology. A JXL that carries no reconstruction data is an
/// error here, not a silent `false`: the caller asked whether a *reversible* transcode
/// succeeded.
pub fn verify_jpeg_reconstruction(jxl: &[u8], original: &[u8]) -> DoResult<ReconstructionCheck> {
    let image = jxl_oxide::JxlImage::builder()
        .read(Cursor::new(jxl))
        .map_err(|e| verification_error(Format::Jxl, e.to_string()))?;
    match image.jpeg_reconstruction_status() {
        jxl_oxide::JpegReconstructionStatus::Available => {}
        other => {
            return Err(DoError::new(
                ErrorCode::VerificationFailed,
                "this JPEG XL does not carry JPEG reconstruction data",
            )
            .with_detail(format!("jxl-oxide reports {other:?}"))
            .with_suggestion(
                "Encode with JPEG XL mode 'reversible JPEG reconstruction' from a JPEG source",
            ))
        }
    }
    let mut rebuilt = Vec::with_capacity(original.len());
    image
        .reconstruct_jpeg(&mut rebuilt)
        .map_err(|e| verification_error(Format::Jxl, e.to_string()))?;
    let original_digest = crate::digest_hex(original);
    let reconstructed_digest = crate::digest_hex(&rebuilt);
    Ok(ReconstructionCheck {
        byte_identical: rebuilt == original,
        original_digest,
        reconstructed_digest,
        reconstructed_bytes: rebuilt.len() as u64,
        reconstructed_by: EngineId::JxlOxide,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::never_cancel;
    use do_raster::ColorInfo;

    fn ctx() -> CodecContext {
        CodecContext::discover().expect("DO_NATIVE_DIR is set by .cargo/config.toml")
    }

    fn rgba8(w: u32, h: u32) -> Raster {
        // Deterministic content including fully transparent pixels whose RGB is *not*
        // zero, so an optimiser that rewrites hidden colour is caught.
        let mut v = Vec::with_capacity((w * h * 4) as usize);
        for i in 0..(w * h) {
            let a = if i % 7 == 0 { 0u8 } else { 255 };
            v.extend_from_slice(&[(i % 251) as u8, (i % 241) as u8, (i % 239) as u8, a]);
        }
        pixels::raster_u8(w, h, 4, v, ColorInfo::default()).unwrap()
    }

    fn gray16(w: u32, h: u32) -> Raster {
        let v: Vec<u16> = (0..(w * h)).map(|i| ((i * 7919) % 65536) as u16).collect();
        pixels::raster_u16(w, h, 1, v, SamplePrecision::Int16, ColorInfo::default()).unwrap()
    }

    #[test]
    fn every_required_destination_has_an_independent_decoder() {
        for f in [
            Format::Jpeg,
            Format::Png,
            Format::Apng,
            Format::Webp,
            Format::Avif,
            Format::Jxl,
            Format::Tiff,
            Format::Heif,
            Format::Gif,
            Format::Bmp,
            Format::Ico,
            Format::Qoi,
        ] {
            assert!(
                independent_engine(f).is_some(),
                "{f:?} has no verification decoder"
            );
        }
        // Import-only formats are never encoded, so they need none — and must not claim one.
        for f in [Format::Svg, Format::Psd, Format::CameraRaw] {
            assert_eq!(independent_engine(f), None, "{f:?}");
        }
    }

    #[test]
    fn png_written_here_is_reopened_bit_exactly_by_libvips() {
        let src = rgba8(37, 19);
        let bytes = crate::png_io::write(&src, &crate::png_io::PngWriteOptions::default()).unwrap();
        let v = verify_lossless(
            &ctx(),
            Format::Png,
            &bytes,
            &src,
            &ResourceLimits::default(),
        )
        .unwrap();
        assert!(v.sample_exact, "{v:?}");
        assert_eq!(v.verified_by, EngineId::Libvips);
        assert_eq!((v.width, v.height, v.channels), (37, 19, 4));
        assert_eq!(v.hidden_rgb_mismatches, 0);
    }

    #[test]
    fn sixteen_bit_png_is_compared_at_sixteen_bits() {
        let src = gray16(64, 8);
        let bytes = crate::png_io::write(&src, &crate::png_io::PngWriteOptions::default()).unwrap();
        let v = verify_lossless(
            &ctx(),
            Format::Png,
            &bytes,
            &src,
            &ResourceLimits::default(),
        )
        .unwrap();
        assert_eq!(v.precision, SamplePrecision::Int16, "{v:?}");
        assert!(v.sample_exact, "{v:?}");
    }

    #[test]
    fn a_deliberately_altered_hidden_pixel_is_reported_and_attributed() {
        let src = rgba8(16, 16);
        let mut altered = src.clone();
        if let Samples::U8(v) = &mut altered.samples {
            // Pixel 0 is fully transparent by construction; change its red channel.
            v[0] = v[0].wrapping_add(9);
        }
        let bytes =
            crate::png_io::write(&altered, &crate::png_io::PngWriteOptions::default()).unwrap();
        let v = verify_lossless(
            &ctx(),
            Format::Png,
            &bytes,
            &src,
            &ResourceLimits::default(),
        )
        .unwrap();
        assert!(!v.sample_exact);
        assert_eq!(v.mismatched_samples, 1);
        assert_eq!(v.hidden_rgb_mismatches, 1, "{v:?}");
        assert_eq!(
            v.into_result().unwrap_err().code,
            ErrorCode::VerificationFailed
        );
    }

    #[test]
    fn lossless_webp_is_reopened_by_the_pure_rust_decoder() {
        let src = rgba8(40, 24);
        let rgba = pixels::to_rgba8(&src).unwrap();
        let req = crate::ffi_webp::WebpConfigRequest {
            lossless: true,
            quality: 100.0,
            method: 4,
            preset: libwebp_sys::WebPPreset::WEBP_PRESET_DEFAULT,
            lossless_preset: None,
            near_lossless: 100,
            exact: true,
            use_sharp_yuv: false,
            sns_strength: 50,
            filter_strength: 60,
            filter_sharpness: 0,
            filter_type: 1,
            autofilter: false,
            alpha_compression: 1,
            alpha_filtering: 1,
            alpha_quality: 100,
            pass: 1,
            segments: 4,
            target_size: 0,
            thread_level: 0,
        };
        let bytes = crate::ffi_webp::encode_still(&rgba, src.width, src.height, &req).unwrap();
        let v = verify_lossless(
            &ctx(),
            Format::Webp,
            &bytes,
            &src,
            &ResourceLimits::default(),
        )
        .unwrap();
        assert_eq!(v.verified_by, EngineId::ImageCrate);
        assert!(v.sample_exact, "{v:?}");
        assert_eq!(v.hidden_rgb_mismatches, 0);
    }

    #[test]
    fn a_jxl_without_reconstruction_data_is_an_explicit_failure() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/generated")
            .canonicalize()
            .expect("fixtures/generated exists");
        let jxl = std::fs::read(dir.join("jxl_lossy_d1.jxl")).unwrap();
        let jpeg = vec![0xFF, 0xD8, 0xFF, 0xD9];
        let e = verify_jpeg_reconstruction(&jxl, &jpeg).unwrap_err();
        assert_eq!(e.code, ErrorCode::VerificationFailed);
        assert!(e.message.contains("reconstruction"), "{e:?}");
    }

    #[test]
    fn garbage_is_a_verification_failure_not_a_panic() {
        let c = ctx();
        for f in [
            Format::Png,
            Format::Webp,
            Format::Jxl,
            Format::Tiff,
            Format::Gif,
        ] {
            let e = reopen_all(
                &c,
                f,
                b"not an image at all",
                &ResourceLimits::default(),
                &never_cancel(),
            )
            .unwrap_err();
            assert_eq!(e.code, ErrorCode::VerificationFailed, "{f:?}: {e:?}");
        }
    }
}
