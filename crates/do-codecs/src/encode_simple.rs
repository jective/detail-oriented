//! Encoders for the simple raster containers: BMP, ICO, QOI and PNM.
//!
//! None of these containers can carry ICC, EXIF, XMP, IPTC or native text records, so every
//! metadata kind the caller supplies is reported in [`Encoded::not_embedded`] with the
//! reason. None of them stores an EXIF orientation tag either, and only BMP has a physical
//! density field — which the `image` crate's BMP encoder writes as zero — so a supplied
//! density or orientation is always reported in [`Encoded::notes`] rather than silently
//! dropped.
//!
//! Multi-frame input is refused with [`ErrorCode::IncompatibleParameters`] by every
//! encoder here, ICO included: an ICO is built from **one** source image rendered at
//! several sizes, not from an animation.
//!
//! # The four precision/alpha decisions, stated once
//!
//! * **BMP** stores 8-bit samples only. 16-bit or float input is reduced with
//!   [`Raster::quantize_u8`] and the reduction is recorded in [`Encoded::notes`].
//!   [`BmpParams::keep_alpha`] is the caller's explicit choice between a 32-bit BGRA
//!   `BITMAPV4HEADER` file and a 24-bit BGR one; when it is `false` and the input has an
//!   alpha channel, the channel is dropped (never composited onto a background) and the
//!   loss is recorded as a note. When it is `true` and the input has *no* alpha channel,
//!   no alpha is invented: a 24-bit file is written and a note says so.
//! * **ICO** entries are capped at 256 px by the container's 8-bit size fields. A larger
//!   requested size is rejected with [`ErrorCode::UnsupportedByFormat`] naming the limit.
//!   Entries are RGBA8; downscaling uses libvips `vips_resize` with the requested
//!   [`ResampleKernel`], so the kernel is the real one and not a substitute. (It does not
//!   use [`vips_util::resize_to`]: that helper calls `thumbnail_image`, which in libvips
//!   8.18 has no `kernel` property and would silently ignore the caller's choice.)
//! * **QOI** is lossless 8-bit RGB/RGBA. 16-bit and float input is **refused** with
//!   [`ErrorCode::UnsupportedByFormat`] rather than quietly quantised: a lossless container
//!   that silently loses eight bits would be a lie. Callers that want the reduction do it
//!   explicitly in the pipeline first.
//! * **PNM** is written by a built-in writer ([`EngineId::Builtin`]) because the `image`
//!   crate's PNM encoder only accepts `Rgb8` for P3/P6 and routes everything else through
//!   PAM. 16-bit input is preserved at `maxval 65535`. Alpha needs PAM (P7), which has no
//!   ASCII form, so `ascii = true` together with an alpha channel is
//!   [`ErrorCode::IncompatibleParameters`].

use crate::api::{check_cancel, incompatible, wrong_params, EncodeInput, Encoded, Encoder};
use crate::context::CodecContext;
use crate::decode_simple::{ICO_CRATE_VERSION, IMAGE_CRATE_VERSION, QOI_CRATE_VERSION};
use crate::pixels;
use crate::vips_util;
use do_raster::{Raster, Samples};
use do_types::capability::{EngineInfo, EngineKind, PixelModel};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::geometry::ResampleKernel;
use do_types::params::{BmpParams, EncodeParams, IcoParams, PnmParams, QoiParams};

/// Largest entry an ICO directory can describe: the width/height fields are single bytes
/// and the value 0 means 256.
pub const ICO_MAX_ENTRY_PX: u32 = 256;

/// The reason every container in this module gives for refusing metadata.
const NO_METADATA: &str =
    "the container has no chunk, tag or box that can carry this metadata kind";

fn engine(id: EngineId, name: &str, version: &str, license: &str) -> EngineInfo {
    EngineInfo {
        id,
        name: name.to_string(),
        version: version.to_string(),
        kind: EngineKind::InProcess,
        license: license.to_string(),
        available: true,
        unavailable_reason: None,
        path: None,
    }
}

/// Record every supplied metadata kind as refused, plus density and orientation.
fn report_unwritable(out: &mut Encoded, input: &EncodeInput, container: &str) {
    out.refuse_all(input.metadata, NO_METADATA);
    if input.density.is_some() {
        out.note(format!(
            "a physical density was supplied but {container} output written by this build does \
             not record one"
        ));
    }
    if input.orientation.is_some() {
        out.note(format!(
            "an EXIF orientation tag was supplied but {container} cannot carry one; the samples \
             are written as given"
        ));
    }
}

/// Reduce to 8 bits when the destination has no wider form, recording the loss.
fn to_8_bit(r: &Raster, notes: &mut Vec<String>, container: &str) -> Raster {
    match r.samples {
        Samples::U8(_) => r.clone(),
        Samples::U16(_) => {
            notes.push(format!(
                "{container} stores 8-bit samples: the 16-bit input was quantised to 8 bits \
                 (rounded), which is a real precision loss"
            ));
            r.quantize_u8()
        }
        Samples::F32(_) => {
            notes.push(format!(
                "{container} stores 8-bit samples: the float input was clamped to 0..1 and \
                 quantised to 8 bits, which is a real precision loss"
            ));
            r.quantize_u8()
        }
    }
}

/// Reject colour models no simple container can represent.
fn require_gray_or_rgb(r: &Raster, container: &str) -> DoResult<()> {
    match r.model {
        PixelModel::Gray | PixelModel::GrayAlpha | PixelModel::Rgb | PixelModel::Rgba => Ok(()),
        PixelModel::Ycbcr => Err(DoError::new(
            ErrorCode::UnsupportedVariant,
            format!("{container} needs RGB samples but the buffer is still YCbCr-coded"),
        )),
        other => Err(DoError::new(
            ErrorCode::UnsupportedByFormat,
            format!("{container} cannot store a {other:?} image"),
        )
        .with_suggestion("Convert to Gray or RGB first, or choose TIFF/JPEG XL for CMYK")),
    }
}

/// Un-premultiply so the container receives straight alpha, recording that it happened.
fn straighten_alpha(r: &Raster, notes: &mut Vec<String>) -> DoResult<Raster> {
    if r.alpha == do_types::inspect::AlphaMode::Premultiplied {
        notes.push(
            "the input declared premultiplied alpha; it was un-premultiplied before encoding \
             (colour hidden under alpha 0 was already destroyed by the producer)"
                .to_string(),
        );
        pixels::unpremultiply(r)
    } else {
        Ok(r.clone())
    }
}

// ---------------------------------------------------------------------------------------
// BMP
// ---------------------------------------------------------------------------------------

/// Encoder for Windows bitmaps ([`Format::Bmp`]), backed by the `image` crate.
///
/// Writes a 24-bit BGR `BITMAPINFOHEADER` file, or a 32-bit BGRA `BITMAPV4HEADER` file
/// when [`BmpParams::keep_alpha`] is set and the input actually has an alpha channel.
/// Grayscale input is written as an 8-bit palettised BMP by the `image` crate.
#[derive(Debug, Clone)]
pub struct BmpEncoder {
    _ctx: CodecContext,
}

impl BmpEncoder {
    /// Build an encoder bound to an adapter context.
    pub fn new(ctx: &CodecContext) -> Self {
        Self { _ctx: ctx.clone() }
    }
}

impl Encoder for BmpEncoder {
    fn probe(&self) -> EngineInfo {
        engine(
            EngineId::ImageCrate,
            "image crate BMP encoder",
            IMAGE_CRATE_VERSION,
            "MIT OR Apache-2.0",
        )
    }

    fn encode(
        &self,
        input: &EncodeInput,
        params: &EncodeParams,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Encoded> {
        check_cancel(cancel)?;
        let p: &BmpParams = match params {
            EncodeParams::Bmp(p) => p,
            _ => return Err(wrong_params(Format::Bmp)),
        };
        let src = input.single()?;
        require_gray_or_rgb(src, "BMP")?;

        let mut notes = Vec::new();
        let src = straighten_alpha(src, &mut notes)?;
        let src = to_8_bit(&src, &mut notes, "BMP");

        let final_raster = if src.has_alpha() && !p.keep_alpha {
            let transparent = match &src.samples {
                Samples::U8(v) => v
                    .chunks_exact(src.channels as usize)
                    .filter(|px| px[src.channels as usize - 1] != u8::MAX)
                    .count(),
                _ => 0,
            };
            notes.push(format!(
                "keep_alpha = false: the alpha channel was dropped, losing the transparency of \
                 {transparent} pixel(s). The colour channels are written unchanged — nothing was \
                 composited onto a background"
            ));
            pixels::drop_alpha(&src)?
        } else {
            if p.keep_alpha && !src.has_alpha() {
                notes.push(
                    "keep_alpha = true but the input has no alpha channel; a 24-bit BGR file was \
                     written rather than inventing an opaque alpha channel"
                        .to_string(),
                );
            }
            src
        };

        let color = match final_raster.model {
            PixelModel::Gray => image::ExtendedColorType::L8,
            PixelModel::GrayAlpha => image::ExtendedColorType::La8,
            PixelModel::Rgb => image::ExtendedColorType::Rgb8,
            PixelModel::Rgba => image::ExtendedColorType::Rgba8,
            other => {
                return Err(DoError::new(
                    ErrorCode::UnsupportedByFormat,
                    format!("BMP cannot store a {other:?} image"),
                ))
            }
        };
        let samples = match &final_raster.samples {
            Samples::U8(v) => v,
            _ => return Err(DoError::internal("BMP encoder received non-8-bit samples")),
        };

        check_cancel(cancel)?;
        let mut bytes = Vec::new();
        image::codecs::bmp::BmpEncoder::new(&mut bytes)
            .encode(samples, final_raster.width, final_raster.height, color)
            .map_err(|e| {
                DoError::new(ErrorCode::Internal, format!("the BMP encoder failed: {e}"))
                    .with_suggestion("Report this with the source file if it persists")
            })?;

        let mut out = Encoded::new(bytes, EngineId::ImageCrate, IMAGE_CRATE_VERSION);
        notes.push(format!(
            "wrote {} BMP ({}x{})",
            match color {
                image::ExtendedColorType::Rgba8 => "32-bit BGRA (BITMAPV4HEADER)",
                image::ExtendedColorType::Rgb8 => "24-bit BGR (BITMAPINFOHEADER)",
                image::ExtendedColorType::La8 => "8-bit gray + alpha (palettised)",
                _ => "8-bit gray (palettised)",
            },
            final_raster.width,
            final_raster.height
        ));
        out.notes.extend(notes);
        report_unwritable(&mut out, input, "BMP");
        Ok(out)
    }
}

// ---------------------------------------------------------------------------------------
// ICO
// ---------------------------------------------------------------------------------------

/// Encoder for the Windows icon container ([`Format::Ico`]), backed by the `ico` crate,
/// with libvips doing the downscaling so the requested [`ResampleKernel`] is honoured.
///
/// Every entry is RGBA8. [`IcoParams::png_entries`] selects PNG-compressed entries
/// (`ico::IconDirEntry::encode_as_png`) or 32-bit BMP entries (`encode_as_bmp`).
/// [`IcoParams::sizes`] generates one square entry per requested size; an empty list keeps
/// the source size only. Sizes above [`ICO_MAX_ENTRY_PX`] are rejected.
#[derive(Debug, Clone)]
pub struct IcoEncoder {
    ctx: CodecContext,
}

impl IcoEncoder {
    /// Build an encoder bound to an adapter context.
    pub fn new(ctx: &CodecContext) -> Self {
        Self { ctx: ctx.clone() }
    }

    /// Resample `rgba` (interleaved RGBA8, `w`x`h`) to `size`x`size` through libvips.
    ///
    /// Uses `vips_resize` rather than [`vips_util::resize_to`], because libvips 8.18's
    /// `thumbnail_image` has no `kernel` property — it always resamples with its own
    /// internal filter — and this adapter must honour the caller's
    /// [`ResampleKernel`] exactly. Alpha is premultiplied for the duration of the
    /// filtering and un-premultiplied afterwards, so transparent pixels do not bleed
    /// colour into their neighbours.
    fn resize_rgba(
        &self,
        rgba: &[u8],
        w: u32,
        h: u32,
        size: u32,
        kernel: ResampleKernel,
    ) -> DoResult<Vec<u8>> {
        let vips = self.ctx.vips().map_err(|e| {
            DoError::new(
                ErrorCode::UnsupportedByEngine,
                "ICO entries must be resampled with libvips, which is not available in this \
                 installation",
            )
            .with_detail(e.message)
            .with_suggestion(
                "Request only the source size (IcoParams::sizes = []) or repair the native bundle",
            )
        })?;
        let k = vips_util::safe_option_value(vips_util::kernel_name(kernel))?;
        let img =
            vips.image_from_memory(rgba, w as i32, h as i32, 4, do_vips::ffi::BandFormat::UChar)?;
        let img = img.op("copy", &[], "interpretation=srgb")?;
        let hscale = f64::from(size) / f64::from(w);
        let vscale = f64::from(size) / f64::from(h);
        let scaled = img
            .op("premultiply", &[], "")?
            .op(
                "resize",
                &[("scale", do_vips::Arg::Double(hscale))],
                &format!("vscale={vscale},kernel={k}"),
            )?
            .op("unpremultiply", &[], "")?
            .op("cast", &[], "format=uchar")?;
        if scaled.width() != size as i32 || scaled.height() != size as i32 {
            return Err(DoError::internal(format!(
                "libvips resize produced {}x{} for a requested {size}x{size} ICO entry",
                scaled.width(),
                scaled.height()
            )));
        }
        let raw = scaled.to_memory()?;
        let expect = (size as usize) * (size as usize) * 4;
        if raw.len() != expect {
            return Err(DoError::internal(format!(
                "libvips returned {} bytes for a {size}x{size} RGBA entry, {expect} expected",
                raw.len()
            )));
        }
        Ok(raw)
    }
}

impl Encoder for IcoEncoder {
    fn probe(&self) -> EngineInfo {
        let mut e = engine(
            EngineId::ImageCrate,
            "ico crate (standalone) with libvips resampling",
            ICO_CRATE_VERSION,
            "MIT",
        );
        if self.ctx.vips_opt().is_none() {
            e.available = false;
            e.unavailable_reason = Some(
                "libvips is not loadable in this installation, so ICO entries cannot be \
                 downscaled with the requested kernel"
                    .to_string(),
            );
        }
        e
    }

    fn encode(
        &self,
        input: &EncodeInput,
        params: &EncodeParams,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Encoded> {
        check_cancel(cancel)?;
        let p: &IcoParams = match params {
            EncodeParams::Ico(p) => p,
            _ => return Err(wrong_params(Format::Ico)),
        };
        // ICO holds several *sizes of one image*, never several frames of an animation.
        let src = input.single()?;
        require_gray_or_rgb(src, "ICO")?;

        let mut notes = Vec::new();
        let src = straighten_alpha(src, &mut notes)?;
        if !matches!(src.samples, Samples::U8(_)) {
            notes.push(
                "ICO entries are 8-bit: the input was quantised to 8 bits, which is a real \
                 precision loss"
                    .to_string(),
            );
        }
        if !src.has_alpha() {
            notes.push(
                "the input has no alpha channel; ICO entries are 32-bit RGBA, so an opaque alpha \
                 channel was added (this is exact — every pixel stays fully opaque)"
                    .to_string(),
            );
        }
        let rgba = pixels::to_rgba8(&src)?;

        let sizes: Vec<u32> = if p.sizes.is_empty() {
            if src.width != src.height {
                notes.push(format!(
                    "the source is {}x{} and no sizes were requested; the entry keeps the \
                     source's non-square shape",
                    src.width, src.height
                ));
            }
            vec![]
        } else {
            let mut s: Vec<u32> = p.sizes.iter().map(|&v| u32::from(v)).collect();
            s.sort_unstable();
            s.dedup();
            s
        };

        for &s in &sizes {
            if s == 0 {
                return Err(crate::api::out_of_range("IcoParams::sizes", s, "1..=256"));
            }
            if s > ICO_MAX_ENTRY_PX {
                return Err(DoError::new(
                    ErrorCode::UnsupportedByFormat,
                    format!(
                        "an ICO entry cannot be larger than {ICO_MAX_ENTRY_PX} px: the directory \
                         stores the width and height in one byte each, with 0 meaning 256. \
                         Requested size {s} px"
                    ),
                )
                .with_suggestion("Request 256 px or smaller entries, or export a PNG instead"));
            }
        }
        if sizes.is_empty() && (src.width > ICO_MAX_ENTRY_PX || src.height > ICO_MAX_ENTRY_PX) {
            return Err(DoError::new(
                ErrorCode::UnsupportedByFormat,
                format!(
                    "the source is {}x{} but an ICO entry cannot be larger than \
                     {ICO_MAX_ENTRY_PX} px per side",
                    src.width, src.height
                ),
            )
            .with_suggestion("Set IcoParams::sizes to the entries you want (each <= 256)"));
        }

        let mut dir = ico::IconDir::new(ico::ResourceType::Icon);
        let mut engines = vec![(EngineId::ImageCrate, ICO_CRATE_VERSION.to_string())];
        let mut used_vips = false;

        let plan: Vec<(u32, u32)> = if sizes.is_empty() {
            vec![(src.width, src.height)]
        } else {
            sizes.iter().map(|&s| (s, s)).collect()
        };

        for (w, h) in plan {
            check_cancel(cancel)?;
            let data = if w == src.width && h == src.height {
                rgba.clone()
            } else {
                used_vips = true;
                self.resize_rgba(&rgba, src.width, src.height, w, p.kernel)?
            };
            let img = ico::IconImage::from_rgba_data(w, h, data);
            let entry = if p.png_entries {
                ico::IconDirEntry::encode_as_png(&img)
            } else {
                ico::IconDirEntry::encode_as_bmp(&img)
            }
            .map_err(|e| {
                DoError::new(
                    ErrorCode::Internal,
                    format!("the ICO entry {w}x{h} could not be encoded: {e}"),
                )
            })?;
            dir.add_entry(entry);
        }

        let mut bytes = Vec::new();
        dir.write(&mut bytes).map_err(|e| {
            DoError::new(
                ErrorCode::Internal,
                format!("the ICO directory could not be written: {e}"),
            )
        })?;

        if used_vips {
            if let Some(v) = self.ctx.vips_opt() {
                engines.push((EngineId::Libvips, v.version_string()));
            }
            notes.push(format!(
                "entries were downscaled with libvips resize (premultiplied), kernel '{}' (from \
                 ResampleKernel::{:?})",
                vips_util::kernel_name(p.kernel),
                p.kernel
            ));
        }
        notes.push(format!(
            "wrote {} entr{} as {}",
            dir.entries().len(),
            if dir.entries().len() == 1 { "y" } else { "ies" },
            if p.png_entries {
                "PNG streams"
            } else {
                "32-bit BMP DIBs"
            }
        ));

        let mut out = Encoded {
            bytes,
            engines,
            notes,
            embedded: Vec::new(),
            not_embedded: Vec::new(),
        };
        report_unwritable(&mut out, input, "ICO");
        Ok(out)
    }
}

// ---------------------------------------------------------------------------------------
// QOI
// ---------------------------------------------------------------------------------------

/// Encoder for Quite OK Image files ([`Format::Qoi`]), backed by the `qoi` crate.
///
/// QOI is lossless 8-bit RGB/RGBA. [`QoiParams::linear_flag`] writes the header's
/// colourspace byte (0 = sRGB with linear alpha, 1 = all channels linear); the byte is
/// informational and never changes a sample.
#[derive(Debug, Clone)]
pub struct QoiEncoder {
    _ctx: CodecContext,
}

impl QoiEncoder {
    /// Build an encoder bound to an adapter context.
    pub fn new(ctx: &CodecContext) -> Self {
        Self { _ctx: ctx.clone() }
    }
}

impl Encoder for QoiEncoder {
    fn probe(&self) -> EngineInfo {
        engine(
            EngineId::ImageCrate,
            "qoi crate (standalone; EngineId has no dedicated variant)",
            QOI_CRATE_VERSION,
            "MIT OR Apache-2.0",
        )
    }

    fn encode(
        &self,
        input: &EncodeInput,
        params: &EncodeParams,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Encoded> {
        check_cancel(cancel)?;
        let p: &QoiParams = match params {
            EncodeParams::Qoi(p) => p,
            _ => return Err(wrong_params(Format::Qoi)),
        };
        let src = input.single()?;
        require_gray_or_rgb(src, "QOI")?;

        // Refused, not silently quantised: QOI's whole contract is losslessness.
        if !matches!(src.samples, Samples::U8(_)) {
            return Err(DoError::new(
                ErrorCode::UnsupportedByFormat,
                format!(
                    "QOI stores 8-bit samples only; this image is {:?}. Reducing it here would \
                     make a 'lossless' file that has already lost precision",
                    src.samples.format()
                ),
            )
            .with_suggestion(
                "Choose PNG or JPEG XL to keep 16-bit/float samples, or reduce the bit depth \
                 explicitly in the pipeline before exporting QOI",
            ));
        }

        let mut notes = Vec::new();
        let src = straighten_alpha(src, &mut notes)?;
        let rgb = pixels::gray_to_rgb(&src)?;
        if rgb.channels != src.channels {
            notes.push(
                "QOI has no grayscale mode: the gray channel was replicated into R, G and B, \
                 which is exact and reversible"
                    .to_string(),
            );
        }
        let samples = match &rgb.samples {
            Samples::U8(v) => v.clone(),
            _ => return Err(DoError::internal("QOI encoder lost its 8-bit samples")),
        };
        let channels = if rgb.channels == 4 {
            qoi::Channels::Rgba
        } else {
            qoi::Channels::Rgb
        };
        let colorspace = if p.linear_flag {
            qoi::ColorSpace::Linear
        } else {
            qoi::ColorSpace::Srgb
        };

        check_cancel(cancel)?;
        let mut enc = qoi::Encoder::new(&samples, rgb.width, rgb.height).map_err(|e| {
            DoError::new(
                ErrorCode::Internal,
                format!("the QOI encoder rejected the buffer: {e}"),
            )
        })?;
        enc = enc.with_colorspace(colorspace);
        let bytes = enc
            .encode_to_vec()
            .map_err(|e| DoError::new(ErrorCode::Internal, format!("QOI encoding failed: {e}")))?;

        let mut out = Encoded::new(bytes, EngineId::ImageCrate, QOI_CRATE_VERSION);
        notes.push(format!(
            "QOI {} written losslessly; the colourspace flag is {} ({}) and is informational only",
            if matches!(channels, qoi::Channels::Rgba) {
                "RGBA"
            } else {
                "RGB"
            },
            u8::from(p.linear_flag),
            if p.linear_flag {
                "all channels linear"
            } else {
                "sRGB with linear alpha"
            }
        ));
        out.notes.extend(notes);
        report_unwritable(&mut out, input, "QOI");
        Ok(out)
    }
}

// ---------------------------------------------------------------------------------------
// PNM
// ---------------------------------------------------------------------------------------

/// Encoder for the PNM family ([`Format::Pnm`]).
///
/// Written by a built-in writer ([`EngineId::Builtin`]) so that
/// [`PnmParams::ascii`] and 16-bit preservation are both honoured exactly:
///
/// | input | `ascii = false` | `ascii = true` |
/// |-------|-----------------|----------------|
/// | Gray 8/16      | P5 binary, maxval 255/65535 | P2 ASCII |
/// | RGB 8/16       | P6 binary, maxval 255/65535 | P3 ASCII |
/// | Gray+A / RGBA  | P7 (PAM) binary             | refused — PAM has no ASCII form |
///
/// Binary PNM samples above 8 bits are big-endian, as the format requires.
/// Float input is refused: this build does not write PFM.
#[derive(Debug, Clone)]
pub struct PnmEncoder {
    _ctx: CodecContext,
}

impl PnmEncoder {
    /// Build an encoder bound to an adapter context.
    pub fn new(ctx: &CodecContext) -> Self {
        Self { _ctx: ctx.clone() }
    }

    fn write_ascii(r: &Raster, magic: &str, maxval: u32) -> Vec<u8> {
        let mut out = format!("{magic}\n{} {}\n{maxval}\n", r.width, r.height).into_bytes();
        let per_line = 16usize;
        let mut n = 0usize;
        let push = |out: &mut Vec<u8>, v: u32, n: &mut usize| {
            out.extend_from_slice(v.to_string().as_bytes());
            *n += 1;
            out.push(if (*n).is_multiple_of(per_line) {
                b'\n'
            } else {
                b' '
            });
        };
        match &r.samples {
            Samples::U8(v) => {
                for &s in v {
                    push(&mut out, u32::from(s), &mut n);
                }
            }
            Samples::U16(v) => {
                for &s in v {
                    push(&mut out, u32::from(s), &mut n);
                }
            }
            Samples::F32(_) => unreachable!("float input is refused before this point"),
        }
        if out.last() == Some(&b' ') {
            let last = out.len() - 1;
            out[last] = b'\n';
        }
        out
    }

    fn write_binary(r: &Raster, header: Vec<u8>) -> Vec<u8> {
        let mut out = header;
        match &r.samples {
            Samples::U8(v) => out.extend_from_slice(v),
            Samples::U16(v) => {
                out.reserve(v.len() * 2);
                for &s in v {
                    out.extend_from_slice(&s.to_be_bytes());
                }
            }
            Samples::F32(_) => unreachable!("float input is refused before this point"),
        }
        out
    }
}

impl Encoder for PnmEncoder {
    fn probe(&self) -> EngineInfo {
        engine(
            EngineId::Builtin,
            "built-in PNM writer (P2/P3/P5/P6/P7)",
            env!("CARGO_PKG_VERSION"),
            "GPL-3.0-or-later",
        )
    }

    fn encode(
        &self,
        input: &EncodeInput,
        params: &EncodeParams,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Encoded> {
        check_cancel(cancel)?;
        let p: &PnmParams = match params {
            EncodeParams::Pnm(p) => p,
            _ => return Err(wrong_params(Format::Pnm)),
        };
        let src = input.single()?;
        require_gray_or_rgb(src, "PNM")?;

        if matches!(src.samples, Samples::F32(_)) {
            return Err(DoError::new(
                ErrorCode::UnsupportedByEngine,
                "this build's PNM encoder writes PBM/PGM/PPM/PAM only; it does not write the \
                 float PFM variant",
            )
            .with_suggestion("Choose OpenEXR-capable output, or TIFF/JPEG XL for float samples"));
        }
        let mut notes = Vec::new();
        let src = straighten_alpha(src, &mut notes)?;
        let has_alpha = src.has_alpha();
        if has_alpha && p.ascii {
            return Err(incompatible(
                "an alpha channel needs the PAM (P7) form, which the PNM specification defines \
                 for binary data only, but ascii = true was requested",
            )
            .with_suggestion("Clear 'ascii', or drop the alpha channel before exporting"));
        }

        let sixteen = matches!(src.samples, Samples::U16(_));
        let maxval: u32 = if sixteen { 65535 } else { 255 };
        let (bytes, variant) = if has_alpha {
            let tupl = if src.channels == 4 {
                "RGB_ALPHA"
            } else {
                "GRAYSCALE_ALPHA"
            };
            let header = format!(
                "P7\nWIDTH {}\nHEIGHT {}\nDEPTH {}\nMAXVAL {maxval}\nTUPLTYPE {tupl}\nENDHDR\n",
                src.width, src.height, src.channels
            )
            .into_bytes();
            (
                Self::write_binary(&src, header),
                format!("PAM (P7) {tupl}, maxval {maxval}"),
            )
        } else if p.ascii {
            let magic = if src.channels == 3 { "P3" } else { "P2" };
            (
                Self::write_ascii(&src, magic, maxval),
                format!("{magic} ASCII, maxval {maxval}"),
            )
        } else {
            let magic = if src.channels == 3 { "P6" } else { "P5" };
            let header = format!("{magic}\n{} {}\n{maxval}\n", src.width, src.height).into_bytes();
            (
                Self::write_binary(&src, header),
                format!("{magic} binary, maxval {maxval}"),
            )
        };

        check_cancel(cancel)?;
        let mut out = Encoded::new(bytes, EngineId::Builtin, env!("CARGO_PKG_VERSION"));
        notes.push(format!("wrote {variant}"));
        if sixteen {
            notes.push(
                "16-bit samples were preserved at maxval 65535 and written big-endian, as PNM \
                 requires"
                    .to_string(),
            );
        }
        out.notes.extend(notes);
        report_unwritable(&mut out, input, "PNM");
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{never_cancel, Decoder, FrameSelection, MetadataBlobs};
    use crate::decode_simple::{BmpDecoder, IcoDecoder, PnmDecoder, QoiDecoder};
    use do_raster::{ColorInfo, RasterSequence};
    use do_types::capability::{MetadataKind, ResourceLimits, SamplePrecision};
    use do_types::geometry::{Density, DensityUnit};
    use do_types::inspect::AlphaMode;

    fn ctx() -> CodecContext {
        CodecContext::discover_or_empty()
    }

    fn seq(r: Raster) -> RasterSequence {
        pixels::single(r)
    }

    /// A deterministic RGBA8 test image with a real alpha gradient.
    fn rgba8(w: u32, h: u32) -> Raster {
        let mut v = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                v.push((x % 256) as u8);
                v.push((y % 256) as u8);
                v.push(((x + y) % 256) as u8);
                v.push(((x * 255) / w.max(1)) as u8);
            }
        }
        pixels::raster_u8(w, h, 4, v, ColorInfo::default()).unwrap()
    }

    fn rgb8(w: u32, h: u32) -> Raster {
        let mut v = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                v.push((x % 256) as u8);
                v.push((y % 256) as u8);
                v.push(((x * y) % 256) as u8);
            }
        }
        pixels::raster_u8(w, h, 3, v, ColorInfo::default()).unwrap()
    }

    fn gray16(w: u32, h: u32) -> Raster {
        let v: Vec<u16> = (0..w * h).map(|i| (i * 7919 % 65536) as u16).collect();
        pixels::raster_u16(w, h, 1, v, SamplePrecision::Int16, ColorInfo::default()).unwrap()
    }

    fn write_temp(dir: &std::path::Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn u8s(r: &Raster) -> &[u8] {
        match &r.samples {
            Samples::U8(v) => v,
            other => panic!("expected U8, got {:?}", other.format()),
        }
    }

    // ---------------------------------------------------------------- BMP

    #[test]
    fn bmp_keeps_alpha_when_asked_and_the_result_decodes_back() {
        let src = rgba8(37, 19);
        let s = seq(src.clone());
        let md = MetadataBlobs::default();
        let out = BmpEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Bmp(BmpParams { keep_alpha: true }),
                &never_cancel(),
            )
            .unwrap();
        assert!(
            out.notes.iter().any(|n| n.contains("32-bit BGRA")),
            "{:?}",
            out.notes
        );

        let dir = tempfile::tempdir().unwrap();
        let p = write_temp(dir.path(), "a.bmp", &out.bytes);
        let dec = BmpDecoder::new(&ctx())
            .decode(
                &p,
                FrameSelection::All,
                &ResourceLimits::default(),
                &never_cancel(),
            )
            .unwrap();
        let r = dec.first().unwrap();
        assert_eq!((r.width, r.height, r.channels), (37, 19, 4));
        assert_eq!(
            u8s(r),
            u8s(&src),
            "alpha and colour must survive a BMP round trip"
        );
    }

    #[test]
    fn bmp_drops_alpha_only_when_the_caller_asked_and_records_the_loss() {
        let src = rgba8(16, 8);
        let s = seq(src.clone());
        let md = MetadataBlobs::default();
        let out = BmpEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Bmp(BmpParams { keep_alpha: false }),
                &never_cancel(),
            )
            .unwrap();
        let note = out
            .notes
            .iter()
            .find(|n| n.contains("alpha channel was dropped"))
            .expect("the alpha loss must be recorded");
        assert!(note.contains("pixel(s)"), "{note}");

        let dir = tempfile::tempdir().unwrap();
        let p = write_temp(dir.path(), "b.bmp", &out.bytes);
        let dec = BmpDecoder::new(&ctx())
            .decode(
                &p,
                FrameSelection::All,
                &ResourceLimits::default(),
                &never_cancel(),
            )
            .unwrap();
        let r = dec.first().unwrap();
        assert_eq!(r.channels, 3);
        // Colour channels are untouched — nothing was composited onto a background.
        let expect = pixels::drop_alpha(&src).unwrap();
        assert_eq!(u8s(r), u8s(&expect));
    }

    #[test]
    fn bmp_keep_alpha_on_an_opaque_image_does_not_invent_a_channel() {
        let s = seq(rgb8(9, 5));
        let md = MetadataBlobs::default();
        let out = BmpEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Bmp(BmpParams { keep_alpha: true }),
                &never_cancel(),
            )
            .unwrap();
        assert!(out
            .notes
            .iter()
            .any(|n| n.contains("no alpha channel") && n.contains("24-bit")));
    }

    #[test]
    fn bmp_reduces_16_bit_input_with_a_recorded_note() {
        let s = seq(gray16(8, 4));
        let md = MetadataBlobs::default();
        let out = BmpEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Bmp(BmpParams::default()),
                &never_cancel(),
            )
            .unwrap();
        assert!(out.notes.iter().any(|n| n.contains("quantised to 8 bits")));
    }

    #[test]
    fn bmp_refuses_multi_frame_input() {
        let mut s = seq(rgb8(4, 4));
        s.frames.push(rgb8(4, 4));
        let md = MetadataBlobs::default();
        let e = BmpEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Bmp(BmpParams::default()),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
    }

    #[test]
    fn bmp_reports_every_metadata_kind_and_the_density_it_cannot_write() {
        let s = seq(rgb8(4, 4));
        let md = MetadataBlobs {
            icc: Some(vec![1, 2, 3]),
            exif: Some(vec![4]),
            xmp: Some(vec![5]),
            iptc: Some(vec![6]),
            native_text: vec![("k".into(), "v".into())],
        };
        let mut input = EncodeInput::new(&s, &md);
        input.density = Some(Density {
            x: 300.0,
            y: 300.0,
            unit: DensityUnit::PerInch,
        });
        input.orientation = Some(do_types::geometry::Orientation(6));
        let out = BmpEncoder::new(&ctx())
            .encode(
                &input,
                &EncodeParams::Bmp(BmpParams::default()),
                &never_cancel(),
            )
            .unwrap();
        let refused: Vec<MetadataKind> = out.not_embedded.iter().map(|(k, _)| *k).collect();
        for k in [
            MetadataKind::Icc,
            MetadataKind::Exif,
            MetadataKind::Xmp,
            MetadataKind::Iptc,
            MetadataKind::NativeText,
        ] {
            assert!(refused.contains(&k), "{k:?} was not reported");
        }
        assert!(out.embedded.is_empty());
        assert!(out.notes.iter().any(|n| n.contains("density")));
        assert!(out.notes.iter().any(|n| n.contains("orientation")));
    }

    #[test]
    fn bmp_rejects_the_wrong_params_variant() {
        let s = seq(rgb8(2, 2));
        let md = MetadataBlobs::default();
        let e = BmpEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Qoi(QoiParams::default()),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Internal);
    }

    // ---------------------------------------------------------------- ICO

    #[test]
    fn ico_generates_every_requested_size() {
        let enc = IcoEncoder::new(&ctx());
        if !enc.probe().available {
            panic!(
                "libvips is required for ICO entry resampling: {:?}",
                enc.probe().unavailable_reason
            );
        }
        let s = seq(rgba8(128, 128));
        let md = MetadataBlobs::default();
        let out = enc
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Ico(IcoParams {
                    sizes: vec![16, 32, 48, 128],
                    png_entries: true,
                    kernel: ResampleKernel::Lanczos3,
                }),
                &never_cancel(),
            )
            .unwrap();
        assert!(
            out.notes.iter().any(|n| n.contains("lanczos3")),
            "{:?}",
            out.notes
        );
        assert!(out.engines.iter().any(|(id, _)| *id == EngineId::Libvips));

        let dir = tempfile::tempdir().unwrap();
        let p = write_temp(dir.path(), "out.ico", &out.bytes);
        let entries = IcoDecoder::new(&ctx()).entries(&p).unwrap();
        let sizes: Vec<u32> = entries.iter().map(|e| e.width).collect();
        assert_eq!(sizes, vec![16, 32, 48, 128]);
        assert!(entries.iter().all(|e| e.png));
    }

    #[test]
    fn ico_bmp_entries_are_written_when_asked() {
        let enc = IcoEncoder::new(&ctx());
        let s = seq(rgba8(32, 32));
        let md = MetadataBlobs::default();
        let out = enc
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Ico(IcoParams {
                    sizes: vec![32],
                    png_entries: false,
                    kernel: ResampleKernel::Nearest,
                }),
                &never_cancel(),
            )
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let p = write_temp(dir.path(), "bmp.ico", &out.bytes);
        let entries = IcoDecoder::new(&ctx()).entries(&p).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(
            !entries[0].png,
            "png_entries = false must write BMP entries"
        );
        assert_eq!(entries[0].bits_per_pixel, 32);
    }

    #[test]
    fn ico_entry_pixels_survive_at_the_source_size() {
        let src = rgba8(64, 64);
        let s = seq(src.clone());
        let md = MetadataBlobs::default();
        let out = IcoEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Ico(IcoParams {
                    sizes: vec![64],
                    png_entries: true,
                    kernel: ResampleKernel::Lanczos3,
                }),
                &never_cancel(),
            )
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let p = write_temp(dir.path(), "same.ico", &out.bytes);
        let dec = IcoDecoder::new(&ctx())
            .decode(
                &p,
                FrameSelection::Index(0),
                &ResourceLimits::default(),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!(u8s(&dec.sequence.frames[0]), u8s(&src));
    }

    #[test]
    fn ico_rejects_sizes_above_256_naming_the_limit() {
        let s = seq(rgba8(64, 64));
        let md = MetadataBlobs::default();
        let e = IcoEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Ico(IcoParams {
                    sizes: vec![512],
                    png_entries: true,
                    kernel: ResampleKernel::Lanczos3,
                }),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedByFormat);
        assert!(e.message.contains("256"), "{}", e.message);
    }

    #[test]
    fn ico_rejects_an_oversized_source_when_no_sizes_are_requested() {
        let s = seq(rgba8(300, 300));
        let md = MetadataBlobs::default();
        let e = IcoEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Ico(IcoParams {
                    sizes: vec![],
                    png_entries: true,
                    kernel: ResampleKernel::Lanczos3,
                }),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedByFormat);
    }

    #[test]
    fn ico_refuses_multi_frame_input() {
        let mut s = seq(rgba8(16, 16));
        s.frames.push(rgba8(16, 16));
        let md = MetadataBlobs::default();
        let e = IcoEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Ico(IcoParams::default()),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
    }

    // ---------------------------------------------------------------- QOI

    #[test]
    fn qoi_round_trips_sample_exactly() {
        for src in [rgba8(53, 31), rgb8(41, 17)] {
            let s = seq(src.clone());
            let md = MetadataBlobs::default();
            let out = QoiEncoder::new(&ctx())
                .encode(
                    &EncodeInput::new(&s, &md),
                    &EncodeParams::Qoi(QoiParams::default()),
                    &never_cancel(),
                )
                .unwrap();
            let dir = tempfile::tempdir().unwrap();
            let p = write_temp(dir.path(), "r.qoi", &out.bytes);
            let dec = QoiDecoder::new(&ctx())
                .decode(
                    &p,
                    FrameSelection::All,
                    &ResourceLimits::default(),
                    &never_cancel(),
                )
                .unwrap();
            let r = dec.first().unwrap();
            let (mismatches, max) = src.compare_exact(r).unwrap();
            assert_eq!((mismatches, max), (0, 0.0), "QOI must be sample-exact");
        }
    }

    #[test]
    fn qoi_refuses_16_bit_input_rather_than_quantising_it() {
        let s = seq(gray16(8, 8));
        let md = MetadataBlobs::default();
        let e = QoiEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Qoi(QoiParams::default()),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedByFormat);
        assert!(e.message.contains("8-bit"), "{}", e.message);
    }

    #[test]
    fn qoi_linear_flag_reaches_the_header_and_changes_no_sample() {
        let src = rgb8(12, 6);
        let s = seq(src.clone());
        let md = MetadataBlobs::default();
        let mut bytes = Vec::new();
        for linear in [false, true] {
            let out = QoiEncoder::new(&ctx())
                .encode(
                    &EncodeInput::new(&s, &md),
                    &EncodeParams::Qoi(QoiParams {
                        linear_flag: linear,
                    }),
                    &never_cancel(),
                )
                .unwrap();
            // Byte 13 of the QOI header is the colourspace flag.
            assert_eq!(out.bytes[13], u8::from(linear));
            bytes.push(out.bytes);
        }
        assert_eq!(bytes[0][14..], bytes[1][14..], "samples must be identical");
    }

    #[test]
    fn qoi_expands_gray_to_rgb_exactly() {
        let g = pixels::raster_u8(4, 2, 1, (0..8u8).collect(), ColorInfo::default()).unwrap();
        let s = seq(g.clone());
        let md = MetadataBlobs::default();
        let out = QoiEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Qoi(QoiParams::default()),
                &never_cancel(),
            )
            .unwrap();
        assert!(out.notes.iter().any(|n| n.contains("no grayscale mode")));
        let dir = tempfile::tempdir().unwrap();
        let p = write_temp(dir.path(), "g.qoi", &out.bytes);
        let dec = QoiDecoder::new(&ctx())
            .decode(
                &p,
                FrameSelection::All,
                &ResourceLimits::default(),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!(
            u8s(dec.first().unwrap()),
            u8s(&pixels::gray_to_rgb(&g).unwrap())
        );
    }

    #[test]
    fn qoi_refuses_multi_frame_input() {
        let mut s = seq(rgb8(4, 4));
        s.frames.push(rgb8(4, 4));
        let md = MetadataBlobs::default();
        let e = QoiEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Qoi(QoiParams::default()),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
    }

    // ---------------------------------------------------------------- PNM

    #[test]
    fn pnm_binary_and_ascii_both_round_trip_8_bit_rgb() {
        for ascii in [false, true] {
            let src = rgb8(23, 11);
            let s = seq(src.clone());
            let md = MetadataBlobs::default();
            let out = PnmEncoder::new(&ctx())
                .encode(
                    &EncodeInput::new(&s, &md),
                    &EncodeParams::Pnm(PnmParams { ascii }),
                    &never_cancel(),
                )
                .unwrap();
            assert!(out.bytes.starts_with(if ascii { b"P3" } else { b"P6" }));
            let dir = tempfile::tempdir().unwrap();
            let p = write_temp(dir.path(), "r.ppm", &out.bytes);
            let dec = PnmDecoder::new(&ctx())
                .decode(
                    &p,
                    FrameSelection::All,
                    &ResourceLimits::default(),
                    &never_cancel(),
                )
                .unwrap();
            assert_eq!(u8s(dec.first().unwrap()), u8s(&src), "ascii = {ascii}");
        }
    }

    #[test]
    fn pnm_preserves_16_bit_gray() {
        let src = gray16(64, 8);
        let s = seq(src.clone());
        let md = MetadataBlobs::default();
        let out = PnmEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Pnm(PnmParams { ascii: false }),
                &never_cancel(),
            )
            .unwrap();
        assert!(out.bytes.starts_with(b"P5"));
        assert!(out.notes.iter().any(|n| n.contains("65535")));
        let dir = tempfile::tempdir().unwrap();
        let p = write_temp(dir.path(), "g16.pgm", &out.bytes);
        let dec = PnmDecoder::new(&ctx())
            .decode(
                &p,
                FrameSelection::All,
                &ResourceLimits::default(),
                &never_cancel(),
            )
            .unwrap();
        let (mismatches, _) = src.compare_exact(dec.first().unwrap()).unwrap();
        assert_eq!(mismatches, 0, "16-bit PGM must round-trip exactly");
    }

    #[test]
    fn pnm_ascii_16_bit_round_trips_too() {
        let src = gray16(9, 3);
        let s = seq(src.clone());
        let md = MetadataBlobs::default();
        let out = PnmEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Pnm(PnmParams { ascii: true }),
                &never_cancel(),
            )
            .unwrap();
        assert!(out.bytes.starts_with(b"P2"));
        let dir = tempfile::tempdir().unwrap();
        let p = write_temp(dir.path(), "g16.pgm", &out.bytes);
        let dec = PnmDecoder::new(&ctx())
            .decode(
                &p,
                FrameSelection::All,
                &ResourceLimits::default(),
                &never_cancel(),
            )
            .unwrap();
        let (mismatches, _) = src.compare_exact(dec.first().unwrap()).unwrap();
        assert_eq!(mismatches, 0);
    }

    #[test]
    fn pnm_alpha_needs_pam_and_ascii_alpha_is_refused() {
        let src = rgba8(12, 6);
        let s = seq(src.clone());
        let md = MetadataBlobs::default();
        let out = PnmEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Pnm(PnmParams { ascii: false }),
                &never_cancel(),
            )
            .unwrap();
        assert!(out.bytes.starts_with(b"P7"));
        let dir = tempfile::tempdir().unwrap();
        let p = write_temp(dir.path(), "a.pam", &out.bytes);
        let dec = PnmDecoder::new(&ctx())
            .decode(
                &p,
                FrameSelection::All,
                &ResourceLimits::default(),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!(u8s(dec.first().unwrap()), u8s(&src));

        let e = PnmEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Pnm(PnmParams { ascii: true }),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
    }

    #[test]
    fn pnm_refuses_float_input() {
        let f = Raster::new(
            2,
            1,
            1,
            PixelModel::Gray,
            AlphaMode::None,
            SamplePrecision::Float32,
            Samples::F32(vec![0.25, 1.5]),
            ColorInfo::default(),
        )
        .unwrap();
        let s = seq(f);
        let md = MetadataBlobs::default();
        let e = PnmEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Pnm(PnmParams::default()),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedByEngine);
        assert!(e.message.contains("PFM"), "{}", e.message);
    }

    #[test]
    fn pnm_refuses_multi_frame_input_and_reports_metadata() {
        let mut s = seq(rgb8(4, 4));
        s.frames.push(rgb8(4, 4));
        let md = MetadataBlobs::default();
        let e = PnmEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&s, &md),
                &EncodeParams::Pnm(PnmParams::default()),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);

        let single = seq(rgb8(4, 4));
        let md = MetadataBlobs {
            icc: Some(vec![0; 8]),
            ..Default::default()
        };
        let out = PnmEncoder::new(&ctx())
            .encode(
                &EncodeInput::new(&single, &md),
                &EncodeParams::Pnm(PnmParams::default()),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!(out.not_embedded.len(), 1);
        assert_eq!(out.not_embedded[0].0, MetadataKind::Icc);
    }

    #[test]
    fn all_four_encoders_refuse_cmyk() {
        let cmyk = Raster::new(
            2,
            1,
            4,
            PixelModel::Cmyk,
            AlphaMode::None,
            SamplePrecision::Int8,
            Samples::U8(vec![0; 8]),
            ColorInfo::default(),
        )
        .unwrap();
        let s = seq(cmyk);
        let md = MetadataBlobs::default();
        let i = EncodeInput::new(&s, &md);
        let c = ctx();
        for (name, err) in [
            (
                "bmp",
                BmpEncoder::new(&c)
                    .encode(
                        &i,
                        &EncodeParams::Bmp(BmpParams::default()),
                        &never_cancel(),
                    )
                    .unwrap_err(),
            ),
            (
                "ico",
                IcoEncoder::new(&c)
                    .encode(
                        &i,
                        &EncodeParams::Ico(IcoParams::default()),
                        &never_cancel(),
                    )
                    .unwrap_err(),
            ),
            (
                "qoi",
                QoiEncoder::new(&c)
                    .encode(
                        &i,
                        &EncodeParams::Qoi(QoiParams::default()),
                        &never_cancel(),
                    )
                    .unwrap_err(),
            ),
            (
                "pnm",
                PnmEncoder::new(&c)
                    .encode(
                        &i,
                        &EncodeParams::Pnm(PnmParams::default()),
                        &never_cancel(),
                    )
                    .unwrap_err(),
            ),
        ] {
            assert_eq!(err.code, ErrorCode::UnsupportedByFormat, "{name}");
        }
    }

    #[test]
    fn cancellation_is_honoured_before_work_starts() {
        let s = seq(rgb8(4, 4));
        let md = MetadataBlobs::default();
        let i = EncodeInput::new(&s, &md);
        let always = || true;
        let c = ctx();
        for e in [
            BmpEncoder::new(&c)
                .encode(&i, &EncodeParams::Bmp(BmpParams::default()), &always)
                .unwrap_err(),
            QoiEncoder::new(&c)
                .encode(&i, &EncodeParams::Qoi(QoiParams::default()), &always)
                .unwrap_err(),
            PnmEncoder::new(&c)
                .encode(&i, &EncodeParams::Pnm(PnmParams::default()), &always)
                .unwrap_err(),
        ] {
            assert_eq!(e.code, ErrorCode::Canceled);
        }
    }
}
