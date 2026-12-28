//! PNG read/write at native precision using the `png` crate.
//!
//! This module is the workhorse behind three different jobs, which is why it lives on its
//! own:
//!
//! 1. the PNG/APNG decoder ([`crate::decode_png`]);
//! 2. the PNG/APNG encoder ([`crate::encode_png`]);
//! 3. **helper interchange** — `avifenc`/`avifdec`/`cjpegli`/`heif-enc` all speak PNG, and
//!    16-bit PNG is how 10/12-bit and 16-bit samples reach and leave them without a
//!    precision loss.
//!
//! The `png` crate writes 16-bit samples big-endian, so every conversion goes through
//! [`crate::pixels::u16_to_be_bytes`] / [`crate::pixels::u16_from_be_bytes`] rather than a
//! `bytemuck` cast.

use crate::api::MetadataBlobs;
use crate::limits;
use crate::pixels;
use do_raster::{ColorInfo, Raster, Samples};
use do_types::capability::{ResourceLimits, SamplePrecision};
use do_types::color::Cicp;
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::geometry::{Density, DensityUnit};
use do_types::inspect::AlphaMode;
use std::io::Cursor;

/// What a PNG header declares, before any pixels are read.
#[derive(Debug, Clone)]
pub struct PngHeader {
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
    /// Stored colour type.
    pub color_type: png::ColorType,
    /// Stored bit depth.
    pub bit_depth: png::BitDepth,
    /// Adam7 interlacing.
    pub interlaced: bool,
    /// `acTL` frame count and play count, when animated.
    pub animation: Option<(u32, u32)>,
    /// True if an `fcTL` precedes the first `IDAT`, i.e. the default image is part of the
    /// animation. When false, `IDAT` is an extra still image before the animation.
    pub first_frame_is_animated: bool,
    /// PLTE bytes.
    pub palette: Option<Vec<u8>>,
    /// tRNS bytes.
    pub trns: Option<Vec<u8>>,
    /// `pHYs` density.
    pub density: Option<Density>,
    /// `iCCP` profile bytes (already inflated by the `png` crate).
    pub icc: Option<Vec<u8>>,
    /// `sRGB` rendering intent, if the chunk is present.
    pub srgb_intent: Option<u8>,
    /// `gAMA` value (already unscaled).
    pub gamma: Option<f32>,
    /// `cHRM` primaries as (wx, wy, rx, ry, gx, gy, bx, by).
    pub chromaticities: Option<[f32; 8]>,
    /// `cICP` code points.
    pub cicp: Option<Cicp>,
    /// `eXIf` block.
    pub exif: Option<Vec<u8>>,
    /// tEXt/zTXt/iTXt records as (keyword, text).
    pub text: Vec<(String, String)>,
}

impl PngHeader {
    /// Channels stored per pixel (an indexed image stores one index).
    pub fn stored_channels(&self) -> u8 {
        self.color_type.samples() as u8
    }

    /// Channels after this module's expansion (indexed → RGB/RGBA).
    pub fn decoded_channels(&self) -> u8 {
        match self.color_type {
            png::ColorType::Indexed => {
                if self.trns.is_some() {
                    4
                } else {
                    3
                }
            }
            other => other.samples() as u8,
        }
    }

    /// Precision as stored (sub-byte depths are reported honestly).
    pub fn precision(&self) -> SamplePrecision {
        pixels::precision_for_bits(self.bit_depth as u8)
    }

    /// Variant string for `ImageInfo`.
    pub fn variant(&self) -> String {
        let ct = match self.color_type {
            png::ColorType::Grayscale => "grayscale",
            png::ColorType::Rgb => "RGB",
            png::ColorType::Indexed => "indexed",
            png::ColorType::GrayscaleAlpha => "grayscale+alpha",
            png::ColorType::Rgba => "RGBA",
        };
        let mut s = format!("PNG {}-bit {ct}", self.bit_depth as u8);
        if self.interlaced {
            s.push_str(", Adam7 interlaced");
        }
        if let Some((n, plays)) = self.animation {
            s.push_str(&format!(
                ", APNG {n} frame{} , {}",
                if n == 1 { "" } else { "s" },
                if plays == 0 {
                    "looping forever".to_string()
                } else {
                    format!("{plays} play(s)")
                }
            ));
            if !self.first_frame_is_animated {
                s.push_str(", default image outside the animation");
            }
        }
        if self.palette.is_some() {
            s.push_str(&format!(
                ", {} palette entries",
                self.palette.as_ref().map(|p| p.len() / 3).unwrap_or(0)
            ));
        }
        s
    }
}

fn map_decode_err(e: png::DecodingError) -> DoError {
    match e {
        png::DecodingError::IoError(io) => DoError::io(io.to_string()),
        png::DecodingError::Format(f) => {
            DoError::new(ErrorCode::MalformedInput, format!("PNG: {f}"))
        }
        png::DecodingError::Parameter(p) => {
            DoError::new(ErrorCode::MalformedInput, format!("PNG: {p}"))
        }
        png::DecodingError::LimitsExceeded => DoError::new(
            ErrorCode::LimitExceeded,
            "PNG exceeded the decoder's internal memory limit",
        ),
    }
}

fn map_encode_err(e: png::EncodingError) -> DoError {
    match e {
        png::EncodingError::IoError(io) => DoError::io(io.to_string()),
        other => DoError::internal(format!("PNG encoder: {other}")),
    }
}

/// Read the header (and every ancillary chunk that precedes `IDAT`) without decoding.
///
/// `png` 0.18's `Decoder::read_header_info` stops at `IHDR` — its own documentation says
/// "most image metadata will not be read until `read_info` is called". Every ancillary
/// chunk this module reports (`iCCP`, `eXIf`, `pHYs`, `acTL`, `PLTE`, `tRNS`, `cICP`,
/// text records) lives *after* `IHDR`, so the geometry is taken from `read_header_info`
/// (cheap, and the dimension limit is enforced there, before anything larger is touched)
/// and the chunk data from `read_info`, which reads up to but not including the first
/// `IDAT` and still allocates no pixel buffer.
pub fn read_header(bytes: &[u8], limits: &ResourceLimits) -> DoResult<PngHeader> {
    let mut dec = png::Decoder::new(Cursor::new(bytes));
    // The crate's own 64 MiB guard is separate from ours; raise it to our limit so that
    // *our* error (with our suggestion) is the one users see.
    dec.set_limits(png::Limits {
        bytes: limits.max_decompressed_bytes.min(usize::MAX as u64) as usize,
    });
    {
        let ihdr = dec.read_header_info().map_err(map_decode_err)?;
        limits::check_dimensions(ihdr.width as u64, ihdr.height as u64, limits)?;
    }
    // Read no transformations so `palette`/`trns` survive as stored.
    dec.set_transformations(png::Transformations::IDENTITY);
    let reader = dec.read_info().map_err(map_decode_err)?;
    let info = reader.info().clone();
    limits::check_dimensions(info.width as u64, info.height as u64, limits)?;

    let animation = info
        .animation_control()
        .map(|a| (a.num_frames, a.num_plays));
    // `frame_control` present at header time means an fcTL preceded IDAT.
    let first_frame_is_animated = info.frame_control().is_some();

    let density = info.pixel_dims.map(|d| Density {
        x: d.xppu as f64,
        y: d.yppu as f64,
        // unit 0 means "aspect ratio only": the numbers are a ratio, not a density.
        unit: match d.unit {
            png::Unit::Meter => DensityUnit::PerMeter,
            png::Unit::Unspecified => DensityUnit::NoUnit,
        },
    });

    let mut text = Vec::new();
    for t in &info.uncompressed_latin1_text {
        text.push((t.keyword.clone(), t.text.clone()));
    }
    for t in &info.compressed_latin1_text {
        if let Ok(s) = t.get_text() {
            text.push((t.keyword.clone(), s));
        }
    }
    for t in &info.utf8_text {
        if let Ok(s) = t.get_text() {
            text.push((t.keyword.clone(), s));
        }
    }

    let icc = info.icc_profile.as_ref().map(|c| c.to_vec());
    if let Some(p) = &icc {
        limits::check_metadata_bytes(p.len() as u64, limits, "PNG iCCP profile")?;
    }
    let exif = info.exif_metadata.as_ref().map(|c| c.to_vec());
    if let Some(e) = &exif {
        limits::check_metadata_bytes(e.len() as u64, limits, "PNG eXIf block")?;
    }

    let cicp = info.coding_independent_code_points.map(|c| Cicp {
        primaries: c.color_primaries,
        transfer: c.transfer_function,
        matrix: c.matrix_coefficients,
        full_range: c.is_video_full_range_image,
    });

    let chromaticities = info.source_chromaticities.map(|c| {
        [
            c.white.0.into_value(),
            c.white.1.into_value(),
            c.red.0.into_value(),
            c.red.1.into_value(),
            c.green.0.into_value(),
            c.green.1.into_value(),
            c.blue.0.into_value(),
            c.blue.1.into_value(),
        ]
    });

    Ok(PngHeader {
        width: info.width,
        height: info.height,
        color_type: info.color_type,
        bit_depth: info.bit_depth,
        interlaced: info.interlaced,
        animation,
        first_frame_is_animated,
        palette: info.palette.as_ref().map(|c| c.to_vec()),
        trns: info.trns.as_ref().map(|c| c.to_vec()),
        density,
        icc,
        srgb_intent: info.srgb.map(|i| i as u8),
        gamma: info.source_gamma.map(|g| g.into_value()),
        chromaticities,
        cicp,
        exif,
        text,
    })
}

/// Metadata blobs from a PNG header.
pub fn header_metadata(h: &PngHeader) -> MetadataBlobs {
    MetadataBlobs {
        icc: h.icc.clone(),
        exif: h.exif.clone(),
        xmp: h
            .text
            .iter()
            .find(|(k, _)| k == "XML:com.adobe.xmp")
            .map(|(_, v)| v.as_bytes().to_vec()),
        iptc: None,
        native_text: h
            .text
            .iter()
            .filter(|(k, _)| k != "XML:com.adobe.xmp")
            .cloned()
            .collect(),
    }
}

/// Colour info from a PNG header.
pub fn header_color(h: &PngHeader) -> ColorInfo {
    ColorInfo {
        icc: h.icc.clone(),
        cicp: h.cicp,
        linear: false,
        hdr_peak_nits: None,
    }
}

/// One decoded PNG sub-frame at source precision, expanded from indexed/sub-byte storage.
#[derive(Debug, Clone)]
pub struct DecodedPngFrame {
    /// Sub-rectangle width (equals the canvas for a still).
    pub width: u32,
    /// Sub-rectangle height.
    pub height: u32,
    /// Canvas x offset.
    pub x: u32,
    /// Canvas y offset.
    pub y: u32,
    /// Channels after expansion.
    pub channels: u8,
    /// Samples: `U8` for depths 1–8, `U16` for depth 16.
    pub samples: Samples,
    /// Duration in ms (`delay_num/delay_den`, with `den == 0` meaning 1/100 s).
    pub duration_ms: Option<f64>,
    /// APNG disposal ("none" | "background" | "previous").
    pub disposal: Option<String>,
    /// APNG blend ("source" | "over").
    pub blend: Option<String>,
}

/// Decode every frame of a PNG/APNG at source precision, expanding indexed and sub-byte
/// storage but **never** reducing 16-bit to 8-bit.
///
/// Returns the frames as stored (sub-rectangles for APNG); compositing to full canvas is
/// the caller's decision, so a caller that wants raw sub-frames can have them.
pub fn decode_frames(
    bytes: &[u8],
    limits: &ResourceLimits,
    cancel: &dyn Fn() -> bool,
) -> DoResult<(PngHeader, Vec<DecodedPngFrame>)> {
    let header = read_header(bytes, limits)?;
    let frame_count = header
        .animation
        .map(|(n, _)| {
            // A default image that is not part of the animation is an extra readable frame.
            if header.first_frame_is_animated {
                n as u64
            } else {
                n as u64 + 1
            }
        })
        .unwrap_or(1);
    limits::check_sequence(
        header.width as u64,
        header.height as u64,
        header.decoded_channels() as u64,
        if header.bit_depth == png::BitDepth::Sixteen {
            2
        } else {
            1
        },
        frame_count,
        limits,
    )?;

    let mut dec = png::Decoder::new(Cursor::new(bytes));
    dec.set_limits(png::Limits {
        bytes: limits.max_decompressed_bytes.min(usize::MAX as u64) as usize,
    });
    // No transformations: we expand indexed and sub-byte data ourselves so the reported
    // precision and the palette handling stay under our control.
    dec.set_transformations(png::Transformations::IDENTITY);
    let mut reader = dec.read_info().map_err(map_decode_err)?;

    let buf_size = reader.output_buffer_size().ok_or_else(|| {
        DoError::new(
            ErrorCode::LimitExceeded,
            "PNG output buffer size overflows this platform's address space",
        )
    })?;
    let mut buf = vec![0u8; buf_size];
    let mut frames = Vec::new();

    for index in 0..frame_count {
        crate::api::check_cancel(cancel)?;
        let out = match reader.next_frame(&mut buf) {
            Ok(o) => o,
            Err(png::DecodingError::Parameter(_)) if index > 0 => break,
            Err(e) => return Err(map_decode_err(e)),
        };
        let fc = reader.info().frame_control().copied();
        let (fw, fh, fx, fy) = match fc {
            Some(f) => (f.width, f.height, f.x_offset, f.y_offset),
            None => (out.width, out.height, 0, 0),
        };
        let used = out.line_size * fh as usize;
        if used > buf.len() {
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                "APNG frame declares more rows than the output buffer holds",
            ));
        }
        let raw = &buf[..used];
        let (samples, channels) = expand_frame(&header, raw, fw, fh, out.line_size)?;

        let duration_ms = fc.map(|f| {
            let den = if f.delay_den == 0 {
                100.0
            } else {
                f.delay_den as f64
            };
            f.delay_num as f64 * 1000.0 / den
        });
        frames.push(DecodedPngFrame {
            width: fw,
            height: fh,
            x: fx,
            y: fy,
            channels,
            samples,
            duration_ms,
            disposal: fc.map(|f| {
                match f.dispose_op {
                    png::DisposeOp::None => "none",
                    png::DisposeOp::Background => "background",
                    png::DisposeOp::Previous => "previous",
                }
                .to_string()
            }),
            blend: fc.map(|f| {
                match f.blend_op {
                    png::BlendOp::Source => "source",
                    png::BlendOp::Over => "over",
                }
                .to_string()
            }),
        });
    }

    if frames.is_empty() {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            "PNG contains no image data",
        ));
    }
    Ok((header, frames))
}

/// Expand one frame's raw rows into interleaved samples at source precision.
fn expand_frame(
    header: &PngHeader,
    raw: &[u8],
    width: u32,
    height: u32,
    line_size: usize,
) -> DoResult<(Samples, u8)> {
    let depth = header.bit_depth as u8;
    // Rows may be padded to a byte boundary; repack them tightly first.
    let stored_ch = header.stored_channels() as usize;
    let tight_row = (width as usize * stored_ch * depth as usize).div_ceil(8);
    let mut packed = Vec::with_capacity(tight_row * height as usize);
    for y in 0..height as usize {
        let start = y * line_size;
        let end = start + tight_row.min(line_size);
        if end > raw.len() {
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                "PNG frame rows are shorter than the header implies",
            ));
        }
        packed.extend_from_slice(&raw[start..end]);
    }

    match (header.color_type, depth) {
        (png::ColorType::Indexed, d) => {
            let indices = if d == 8 {
                packed
            } else {
                pixels::unpack_subbyte_rows(&packed, width, height, d)?
            };
            let palette = header.palette.as_deref().ok_or_else(|| {
                DoError::new(ErrorCode::MalformedInput, "indexed PNG has no PLTE chunk")
            })?;
            let (rgb, ch) = pixels::expand_palette(&indices, palette, header.trns.as_deref())?;
            Ok((Samples::U8(rgb), ch))
        }
        (png::ColorType::Grayscale, d) if d < 8 => {
            let mut v = pixels::unpack_subbyte_rows(&packed, width, height, d)?;
            pixels::scale_subbyte_gray(&mut v, d);
            Ok((Samples::U8(v), 1))
        }
        (_, 16) => {
            let v = pixels::u16_from_be_bytes(&packed)?;
            Ok((Samples::U16(v), stored_ch as u8))
        }
        (_, 8) => Ok((Samples::U8(packed), stored_ch as u8)),
        (ct, d) => Err(DoError::new(
            ErrorCode::UnsupportedVariant,
            format!("PNG {d}-bit {ct:?} is not a defined combination"),
        )),
    }
}

/// Build a still [`Raster`] from a decoded still PNG.
pub fn frame_to_raster(header: &PngHeader, f: &DecodedPngFrame) -> DoResult<Raster> {
    let model = pixels::model_for_channels(f.channels)?;
    let alpha = if pixels::model_has_alpha(model) {
        AlphaMode::Straight
    } else {
        AlphaMode::None
    };
    // Indexed sources become RGB(A) 8-bit; their nominal precision is 8-bit after
    // expansion, and the *storage* depth is reported separately in the variant string.
    let precision = if header.color_type == png::ColorType::Indexed {
        SamplePrecision::Int8
    } else {
        header.precision()
    };
    Raster::new(
        f.width,
        f.height,
        f.channels,
        model,
        alpha,
        precision,
        f.samples.clone(),
        header_color(header),
    )
}

/// Options for [`write`].
#[derive(Debug, Clone)]
pub struct PngWriteOptions {
    /// Adam7 interlacing.
    pub interlace: bool,
    /// Deflate level passed to the `png` crate. OxiPNG re-deflates afterwards in the
    /// production path, so the default here is the fast setting.
    pub compression: png::Compression,
    /// Row filter.
    pub filter: png::Filter,
    /// Density to write as `pHYs`.
    pub density: Option<Density>,
    /// ICC profile for `iCCP`.
    pub icc: Option<Vec<u8>>,
    /// EXIF block for `eXIf`.
    pub exif: Option<Vec<u8>>,
    /// `cICP` code points.
    pub cicp: Option<Cicp>,
    /// tEXt records.
    pub text: Vec<(String, String)>,
    /// XMP packet, written as the standard `XML:com.adobe.xmp` iTXt record.
    pub xmp: Option<Vec<u8>>,
    /// Palette (3 bytes per entry) plus optional per-entry alpha, for indexed output.
    pub palette: Option<(Vec<u8>, Option<Vec<u8>>)>,
}

impl Default for PngWriteOptions {
    fn default() -> Self {
        Self {
            interlace: false,
            compression: png::Compression::Fast,
            filter: png::Filter::Adaptive,
            density: None,
            icc: None,
            exif: None,
            cicp: None,
            text: Vec::new(),
            xmp: None,
            palette: None,
        }
    }
}

fn color_type_for(channels: u8, indexed: bool) -> DoResult<png::ColorType> {
    if indexed {
        return Ok(png::ColorType::Indexed);
    }
    Ok(match channels {
        1 => png::ColorType::Grayscale,
        2 => png::ColorType::GrayscaleAlpha,
        3 => png::ColorType::Rgb,
        4 => png::ColorType::Rgba,
        n => {
            return Err(DoError::new(
                ErrorCode::UnsupportedByFormat,
                format!("PNG cannot store {n} channels"),
            ))
        }
    })
}

fn density_to_phys(d: &Density) -> png::PixelDimensions {
    match d.unit {
        DensityUnit::PerMeter => png::PixelDimensions {
            xppu: d.x.round().max(0.0) as u32,
            yppu: d.y.round().max(0.0) as u32,
            unit: png::Unit::Meter,
        },
        DensityUnit::PerInch => png::PixelDimensions {
            xppu: (d.x * 39.370_078_74).round().max(0.0) as u32,
            yppu: (d.y * 39.370_078_74).round().max(0.0) as u32,
            unit: png::Unit::Meter,
        },
        DensityUnit::PerCm => png::PixelDimensions {
            xppu: (d.x * 100.0).round().max(0.0) as u32,
            yppu: (d.y * 100.0).round().max(0.0) as u32,
            unit: png::Unit::Meter,
        },
        // A ratio has no physical unit; PNG expresses that with unit 0.
        DensityUnit::NoUnit => png::PixelDimensions {
            xppu: d.x.round().max(0.0) as u32,
            yppu: d.y.round().max(0.0) as u32,
            unit: png::Unit::Unspecified,
        },
    }
}

/// Build a `png::Info` for the given geometry and options.
///
/// The `png` crate has no `set_icc_profile`/`set_exif` on `Encoder`, so metadata is
/// attached by constructing `Info` and using `Encoder::with_info`.
fn build_info<'a>(
    width: u32,
    height: u32,
    color_type: png::ColorType,
    bit_depth: png::BitDepth,
    opts: &PngWriteOptions,
) -> png::Info<'a> {
    let mut info = png::Info::with_size(width, height);
    info.color_type = color_type;
    info.bit_depth = bit_depth;
    info.interlaced = opts.interlace;
    if let Some(d) = &opts.density {
        info.pixel_dims = Some(density_to_phys(d));
    }
    if let Some(icc) = &opts.icc {
        info.icc_profile = Some(std::borrow::Cow::Owned(icc.clone()));
    }
    if let Some(exif) = &opts.exif {
        info.exif_metadata = Some(std::borrow::Cow::Owned(exif.clone()));
    }
    if let Some((pal, trns)) = &opts.palette {
        info.palette = Some(std::borrow::Cow::Owned(pal.clone()));
        if let Some(t) = trns {
            info.trns = Some(std::borrow::Cow::Owned(t.clone()));
        }
    }
    info
}

/// Encode one raster as a PNG.
///
/// Sample precision is preserved: `U8` → 8-bit, `U16` → 16-bit, `F32` is refused (PNG has
/// no float representation; the caller must convert explicitly).
pub fn write(r: &Raster, opts: &PngWriteOptions) -> DoResult<Vec<u8>> {
    let indexed = opts.palette.is_some();
    if indexed && !matches!(r.samples, Samples::U8(_)) {
        return Err(DoError::new(
            ErrorCode::IncompatibleParameters,
            "indexed PNG output requires 8-bit index samples",
        ));
    }
    let (bit_depth, data) = match &r.samples {
        Samples::U8(v) => (png::BitDepth::Eight, v.clone()),
        Samples::U16(v) => (png::BitDepth::Sixteen, pixels::u16_to_be_bytes(v)),
        Samples::F32(_) => {
            return Err(DoError::new(
                ErrorCode::UnsupportedByFormat,
                "PNG has no floating-point sample format",
            )
            .with_suggestion("Choose JPEG XL, TIFF or OpenEXR to keep float samples"))
        }
    };
    let color_type = color_type_for(r.channels, indexed)?;
    let info = build_info(r.width, r.height, color_type, bit_depth, opts);

    let mut out = Vec::new();
    {
        let mut enc =
            png::Encoder::with_info(Cursor::new(&mut out), info).map_err(map_encode_err)?;
        enc.set_compression(opts.compression);
        enc.set_filter(opts.filter);
        if let Some(x) = &opts.xmp {
            // The standard XMP-in-PNG carrier is an iTXt record with this keyword.
            enc.add_itxt_chunk(
                "XML:com.adobe.xmp".to_string(),
                String::from_utf8_lossy(x).into_owned(),
            )
            .map_err(map_encode_err)?;
        }
        for (k, v) in &opts.text {
            enc.add_text_chunk(k.clone(), v.clone())
                .map_err(map_encode_err)?;
        }
        let mut w = enc.write_header().map_err(map_encode_err)?;
        if let Some(c) = opts.cicp {
            // The `png` crate parses cICP but never writes it, so emit the chunk directly.
            let payload = [c.primaries, c.transfer, c.matrix, u8::from(c.full_range)];
            w.write_chunk(png::chunk::cICP, &payload)
                .map_err(map_encode_err)?;
        }
        w.write_image_data(&data).map_err(map_encode_err)?;
        w.finish().map_err(map_encode_err)?;
    }
    Ok(out)
}

/// One frame handed to [`write_animated`].
#[derive(Debug, Clone)]
pub struct ApngFrame<'a> {
    /// Samples for this frame's rectangle.
    pub raster: &'a Raster,
    /// Canvas x offset.
    pub x: u32,
    /// Canvas y offset.
    pub y: u32,
    /// Duration in milliseconds.
    pub duration_ms: f64,
    /// Disposal ("none" | "background" | "previous").
    pub disposal: String,
    /// Blend ("source" | "over").
    pub blend: String,
}

/// Encode an APNG.
///
/// Every frame keeps its own delay, disposal, blend and rectangle. Delays are written as
/// the exact rational `ms/1000` reduced by the greatest common divisor, so a 40 ms frame
/// becomes `1/25` and survives a round trip without drift.
pub fn write_animated(
    canvas_width: u32,
    canvas_height: u32,
    frames: &[ApngFrame<'_>],
    loop_count: u32,
    separate_default_image: bool,
    opts: &PngWriteOptions,
) -> DoResult<Vec<u8>> {
    let first = frames.first().ok_or_else(|| {
        DoError::new(
            ErrorCode::IncompatibleParameters,
            "APNG output needs at least one frame",
        )
    })?;
    let (bit_depth, _) = match &first.raster.samples {
        Samples::U8(_) => (png::BitDepth::Eight, 1),
        Samples::U16(_) => (png::BitDepth::Sixteen, 2),
        Samples::F32(_) => {
            return Err(DoError::new(
                ErrorCode::UnsupportedByFormat,
                "PNG has no floating-point sample format",
            ))
        }
    };
    let channels = first.raster.channels;
    for f in frames {
        if f.raster.channels != channels
            || f.raster.samples.format() != first.raster.samples.format()
        {
            return Err(DoError::new(
                ErrorCode::IncompatibleParameters,
                "every APNG frame must share one channel count and precision",
            ));
        }
        if f.x + f.raster.width > canvas_width || f.y + f.raster.height > canvas_height {
            return Err(DoError::new(
                ErrorCode::IncompatibleParameters,
                format!(
                    "frame rectangle {}x{}+{}+{} does not fit the {canvas_width}x{canvas_height} canvas",
                    f.raster.width, f.raster.height, f.x, f.y
                ),
            ));
        }
    }
    let color_type = color_type_for(channels, opts.palette.is_some())?;
    let info = build_info(canvas_width, canvas_height, color_type, bit_depth, opts);

    // `set_animated(n, plays)` counts only animated frames.
    let animated_frames = if separate_default_image {
        frames.len().saturating_sub(1)
    } else {
        frames.len()
    } as u32;
    if animated_frames == 0 {
        return Err(DoError::new(
            ErrorCode::IncompatibleParameters,
            "a separate default image leaves no animated frames",
        ));
    }

    let mut out = Vec::new();
    {
        let mut enc =
            png::Encoder::with_info(Cursor::new(&mut out), info).map_err(map_encode_err)?;
        enc.set_compression(opts.compression);
        enc.set_filter(opts.filter);
        enc.set_animated(animated_frames, loop_count)
            .map_err(map_encode_err)?;
        if separate_default_image {
            enc.set_sep_def_img(true).map_err(map_encode_err)?;
        }
        if let Some(x) = &opts.xmp {
            enc.add_itxt_chunk(
                "XML:com.adobe.xmp".to_string(),
                String::from_utf8_lossy(x).into_owned(),
            )
            .map_err(map_encode_err)?;
        }
        for (k, v) in &opts.text {
            enc.add_text_chunk(k.clone(), v.clone())
                .map_err(map_encode_err)?;
        }
        let mut w = enc.write_header().map_err(map_encode_err)?;
        if let Some(c) = opts.cicp {
            let payload = [c.primaries, c.transfer, c.matrix, u8::from(c.full_range)];
            w.write_chunk(png::chunk::cICP, &payload)
                .map_err(map_encode_err)?;
        }
        for (i, f) in frames.iter().enumerate() {
            let is_default_only = separate_default_image && i == 0;
            if !is_default_only {
                let (num, den) = ms_to_rational(f.duration_ms);
                w.set_frame_delay(num, den).map_err(map_encode_err)?;
                w.set_dispose_op(match f.disposal.as_str() {
                    "background" => png::DisposeOp::Background,
                    "previous" => png::DisposeOp::Previous,
                    _ => png::DisposeOp::None,
                })
                .map_err(map_encode_err)?;
                w.set_blend_op(match f.blend.as_str() {
                    "over" => png::BlendOp::Over,
                    _ => png::BlendOp::Source,
                })
                .map_err(map_encode_err)?;
                // Reset first: the setters validate the new value against the *current*
                // rectangle, so shrinking a rectangle needs the offsets cleared first.
                w.reset_frame_position().map_err(map_encode_err)?;
                w.set_frame_dimension(f.raster.width, f.raster.height)
                    .map_err(map_encode_err)?;
                w.set_frame_position(f.x, f.y).map_err(map_encode_err)?;
            }
            let bytes = match &f.raster.samples {
                Samples::U8(v) => v.clone(),
                Samples::U16(v) => pixels::u16_to_be_bytes(v),
                Samples::F32(_) => unreachable!("checked above"),
            };
            w.write_image_data(&bytes).map_err(map_encode_err)?;
        }
        w.finish().map_err(map_encode_err)?;
    }
    Ok(out)
}

/// Express a millisecond duration as an exact PNG `delay_num/delay_den` rational.
///
/// APNG stores a rational in seconds. Milliseconds are `ms/1000`, reduced; durations that
/// are not a whole number of milliseconds fall back to 1/1000 s units after rounding,
/// which is the finest APNG granularity in common use.
pub fn ms_to_rational(ms: f64) -> (u16, u16) {
    let ms = ms.max(0.0).round() as u32;
    let gcd = |mut a: u32, mut b: u32| {
        while b != 0 {
            let t = b;
            b = a % b;
            a = t;
        }
        a.max(1)
    };
    let g = gcd(ms, 1000);
    let (mut num, mut den) = (ms / g, 1000 / g);
    // Both fields are u16; scale down if a pathological value overflows.
    while num > u16::MAX as u32 || den > u16::MAX as u32 {
        num /= 2;
        den = (den / 2).max(1);
    }
    (num as u16, den as u16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::capability::ResourceLimits;

    fn gray8(w: u32, h: u32) -> Raster {
        let data: Vec<u8> = (0..(w * h)).map(|i| (i % 251) as u8).collect();
        pixels::raster_u8(w, h, 1, data, ColorInfo::default()).unwrap()
    }

    fn rgba16(w: u32, h: u32) -> Raster {
        let data: Vec<u16> = (0..(w * h * 4))
            .map(|i| ((i * 7919) % 65536) as u16)
            .collect();
        pixels::raster_u16(w, h, 4, data, SamplePrecision::Int16, ColorInfo::default()).unwrap()
    }

    #[test]
    fn ms_rational_is_exact_for_common_delays() {
        assert_eq!(ms_to_rational(40.0), (1, 25));
        assert_eq!(ms_to_rational(100.0), (1, 10));
        assert_eq!(ms_to_rational(1000.0), (1, 1));
        assert_eq!(ms_to_rational(33.0), (33, 1000));
        assert_eq!(ms_to_rational(0.0), (0, 1));
    }

    #[test]
    fn write_then_decode_preserves_8_bit_gray_exactly() {
        let src = gray8(33, 17);
        let bytes = write(&src, &PngWriteOptions::default()).unwrap();
        let l = ResourceLimits::default();
        let (h, frames) = decode_frames(&bytes, &l, &|| false).unwrap();
        assert_eq!(h.color_type, png::ColorType::Grayscale);
        assert_eq!(h.bit_depth, png::BitDepth::Eight);
        assert_eq!(frames.len(), 1);
        let back = frame_to_raster(&h, &frames[0]).unwrap();
        assert_eq!(back.compare_exact(&src).unwrap(), (0, 0.0));
    }

    #[test]
    fn write_then_decode_preserves_16_bit_rgba_exactly() {
        let src = rgba16(33, 17);
        let bytes = write(&src, &PngWriteOptions::default()).unwrap();
        let l = ResourceLimits::default();
        let (h, frames) = decode_frames(&bytes, &l, &|| false).unwrap();
        assert_eq!(h.bit_depth, png::BitDepth::Sixteen);
        assert_eq!(h.color_type, png::ColorType::Rgba);
        let back = frame_to_raster(&h, &frames[0]).unwrap();
        assert_eq!(back.source_precision, SamplePrecision::Int16);
        assert_eq!(back.compare_exact(&src).unwrap(), (0, 0.0));
    }

    #[test]
    fn float_samples_are_refused_not_silently_quantized() {
        let mut r = gray8(2, 2).to_f32();
        r.source_precision = SamplePrecision::Float32;
        let e = write(&r, &PngWriteOptions::default()).unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedByFormat);
    }

    #[test]
    fn metadata_chunks_round_trip() {
        let src = gray8(4, 4);
        let opts = PngWriteOptions {
            icc: Some(b"fake-icc-profile-bytes".to_vec()),
            exif: Some(b"II*\0\x08\0\0\0".to_vec()),
            cicp: Some(Cicp {
                primaries: 9,
                transfer: 16,
                matrix: 0,
                full_range: true,
            }),
            density: Some(Density {
                x: 300.0,
                y: 300.0,
                unit: DensityUnit::PerInch,
            }),
            text: vec![("Author".into(), "tests".into())],
            xmp: Some(b"<x:xmpmeta/>".to_vec()),
            ..Default::default()
        };
        let bytes = write(&src, &opts).unwrap();
        let h = read_header(&bytes, &ResourceLimits::default()).unwrap();
        assert_eq!(h.icc.as_deref(), Some(b"fake-icc-profile-bytes".as_ref()));
        assert_eq!(h.exif.as_deref(), Some(b"II*\0\x08\0\0\0".as_ref()));
        assert_eq!(h.cicp.unwrap().primaries, 9);
        assert_eq!(h.cicp.unwrap().transfer, 16);
        // 300 dpi ≈ 11811 px/m
        let d = h.density.unwrap();
        assert_eq!(d.unit, DensityUnit::PerMeter);
        assert!((d.x - 11811.0).abs() < 1.0, "{d:?}");
        let md = header_metadata(&h);
        assert_eq!(md.xmp.as_deref(), Some(b"<x:xmpmeta/>".as_ref()));
        assert!(md
            .native_text
            .iter()
            .any(|(k, v)| k == "Author" && v == "tests"));
    }

    #[test]
    fn indexed_output_and_expansion_round_trip() {
        // 2 colours, one fully transparent, hidden RGB preserved in the palette.
        let indices = pixels::raster_u8(2, 1, 1, vec![0, 1], ColorInfo::default()).unwrap();
        let opts = PngWriteOptions {
            palette: Some((vec![255, 0, 0, 1, 2, 3], Some(vec![255, 0]))),
            ..Default::default()
        };
        let bytes = write(&indices, &opts).unwrap();
        let l = ResourceLimits::default();
        let (h, frames) = decode_frames(&bytes, &l, &|| false).unwrap();
        assert_eq!(h.color_type, png::ColorType::Indexed);
        assert_eq!(frames[0].channels, 4);
        assert_eq!(
            frames[0].samples,
            Samples::U8(vec![255, 0, 0, 255, 1, 2, 3, 0])
        );
    }

    #[test]
    fn apng_round_trip_preserves_timing_disposal_and_rectangles() {
        let f0 = pixels::raster_u8(2, 2, 4, vec![255; 16], ColorInfo::default()).unwrap();
        let f1 = pixels::raster_u8(1, 1, 4, vec![1, 2, 3, 4], ColorInfo::default()).unwrap();
        let frames = vec![
            ApngFrame {
                raster: &f0,
                x: 0,
                y: 0,
                duration_ms: 40.0,
                disposal: "none".into(),
                blend: "source".into(),
            },
            ApngFrame {
                raster: &f1,
                x: 1,
                y: 1,
                duration_ms: 250.0,
                disposal: "background".into(),
                blend: "over".into(),
            },
        ];
        let bytes = write_animated(2, 2, &frames, 3, false, &PngWriteOptions::default()).unwrap();
        assert_eq!(
            crate::sniff::sniff(&bytes),
            Some(do_types::format::Format::Apng)
        );
        let l = ResourceLimits::default();
        let (h, out) = decode_frames(&bytes, &l, &|| false).unwrap();
        assert_eq!(h.animation, Some((2, 3)));
        assert!(h.first_frame_is_animated);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].duration_ms, Some(40.0));
        assert_eq!(out[1].duration_ms, Some(250.0));
        assert_eq!(out[1].disposal.as_deref(), Some("background"));
        assert_eq!(out[1].blend.as_deref(), Some("over"));
        assert_eq!(
            (out[1].width, out[1].height, out[1].x, out[1].y),
            (1, 1, 1, 1)
        );
        assert_eq!(out[1].samples, Samples::U8(vec![1, 2, 3, 4]));
    }

    #[test]
    fn apng_frame_outside_canvas_is_rejected() {
        let f = pixels::raster_u8(2, 2, 4, vec![0; 16], ColorInfo::default()).unwrap();
        let frames = vec![ApngFrame {
            raster: &f,
            x: 1,
            y: 0,
            duration_ms: 10.0,
            disposal: "none".into(),
            blend: "source".into(),
        }];
        let e = write_animated(2, 2, &frames, 0, false, &PngWriteOptions::default()).unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
    }

    #[test]
    fn truncated_png_is_malformed_and_never_panics() {
        let src = gray8(16, 16);
        let bytes = write(&src, &PngWriteOptions::default()).unwrap();
        let l = ResourceLimits::default();
        // Cuts that remove image data must be reported as malformed.
        for cut in [8usize, 20, 33, bytes.len() / 2] {
            let r = decode_frames(&bytes[..cut], &l, &|| false);
            assert!(r.is_err(), "truncation at {cut} decoded successfully");
            let code = r.unwrap_err().code;
            assert!(
                matches!(
                    code,
                    ErrorCode::MalformedInput | ErrorCode::LimitExceeded | ErrorCode::Io
                ),
                "{code:?} at {cut}"
            );
        }
        // Dropping only the last byte truncates the IEND trailer, after every IDAT byte
        // has been read. libpng and the `png` crate both return the complete image in
        // that case; the contract here is only that it never panics and, if it does
        // fail, fails with a structured error.
        match decode_frames(&bytes[..bytes.len() - 1], &l, &|| false) {
            Ok((_, frames)) => assert_eq!(frames.len(), 1),
            Err(e) => assert!(matches!(e.code, ErrorCode::MalformedInput | ErrorCode::Io)),
        }
    }

    #[test]
    fn header_dimension_limit_is_enforced_before_decoding() {
        let src = gray8(64, 64);
        let bytes = write(&src, &PngWriteOptions::default()).unwrap();
        let tight = ResourceLimits {
            max_dimension: 32,
            ..Default::default()
        };
        let e = read_header(&bytes, &tight).unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded);
        let e = decode_frames(&bytes, &tight, &|| false).unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded);
    }

    #[test]
    fn cancellation_is_honoured() {
        let src = gray8(8, 8);
        let bytes = write(&src, &PngWriteOptions::default()).unwrap();
        let e = decode_frames(&bytes, &ResourceLimits::default(), &|| true).unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }
}
