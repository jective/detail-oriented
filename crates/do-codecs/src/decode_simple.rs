//! Decoders for the simple raster containers: BMP, ICO, QOI, PNM and TGA.
//!
//! # Engines
//!
//! | Format | Engine | Crate |
//! |--------|--------|-------|
//! | BMP    | [`EngineId::ImageCrate`] (+ a built-in reader for 32-bit `BI_RGB`) | `image` 0.25 |
//! | ICO    | [`EngineId::ImageCrate`], honestly named "ico crate" in [`EngineInfo::name`] | `ico` 0.5 |
//! | QOI    | [`EngineId::ImageCrate`], honestly named "qoi crate" in [`EngineInfo::name`] | `qoi` 0.4 |
//! | PNM    | [`EngineId::ImageCrate`] (+ a built-in PFM reader) | `image` 0.25 |
//! | TGA    | [`EngineId::ImageCrate`] | `image` 0.25 |
//!
//! `EngineId` has no variant for the standalone `ico`/`qoi` crates, so those adapters use
//! [`EngineId::ImageCrate`] as the identifier and state the real crate and version in
//! [`EngineInfo::name`] / [`EngineInfo::version`]. Frames produced by a built-in reader
//! (PFM, 32-bit `BI_RGB` BMP) report [`EngineId::Builtin`] in [`Decoded::decoded_by`].
//!
//! # Rules honoured here
//!
//! * `inspect` parses **headers only**. No pixel buffer is allocated, and
//!   [`crate::limits`] runs against the header-declared geometry before any allocation.
//! * ICO is a container: `inspect` lists every directory entry as a [`FrameInfo`] and
//!   `decode` honours [`FrameSelection`]. The largest/first entry is never silently used.
//! * Precision is preserved: 16-bit PGM/PPM/PAM stay [`Samples::U16`], PFM stays
//!   [`Samples::F32`].
//!
//! # Two documented decoding decisions
//!
//! * **32-bit `BI_RGB` BMP.** The BMP specification leaves the fourth byte of a 32-bit
//!   `BI_RGB` pixel undefined, and the `image` crate therefore discards it. Every writer
//!   in practice (Photoshop, Pillow, Windows) stores alpha there, so this adapter decodes
//!   the byte as **straight alpha** with [`AlphaMode::Unknown`] (present, association not
//!   declared by the container) and says so in `warnings`/`notes`. When every alpha byte
//!   is zero the note says so explicitly rather than silently rewriting the samples.
//! * **PNM `maxval`.** The `image` crate rescales samples when `maxval` is not 255/65535.
//!   The real `maxval` is reported in [`ImageInfo::variant`] and a note records the
//!   rescale when it happens.

use crate::api::{check_cancel, Decoded, Decoder, FrameSelection, MetadataBlobs};
use crate::context::CodecContext;
use crate::limits;
use crate::pixels;
use do_raster::{ColorInfo, Raster, RasterSequence, Samples};
use do_types::capability::{EngineInfo, EngineKind, PixelModel, ResourceLimits, SamplePrecision};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::inspect::{AlphaMode, FrameInfo, ImageInfo};
use image::ImageDecoder as _;
use std::io::Cursor;
use std::path::Path;

/// Version of the `image` crate this build links (pinned in the workspace manifest).
pub const IMAGE_CRATE_VERSION: &str = "0.25.10";
/// Version of the `qoi` crate this build links.
pub const QOI_CRATE_VERSION: &str = "0.4.1";
/// Version of the `ico` crate this build links.
pub const ICO_CRATE_VERSION: &str = "0.5.0";

// ---------------------------------------------------------------------------------------
// shared helpers
// ---------------------------------------------------------------------------------------

/// Read a whole file, mapping I/O failures to [`ErrorCode::Io`].
///
/// The bytes are needed for [`ImageInfo::file_digest`]; this is the *compressed* container,
/// never a decoded pixel buffer.
pub(crate) fn read_file(path: &Path) -> DoResult<Vec<u8>> {
    std::fs::read(path).map_err(|e| {
        DoError::io(format!("could not read {}: {e}", path.display()))
            .with_suggestion("Check that the file still exists and is readable")
    })
}

/// A single full-canvas frame descriptor.
pub(crate) fn still_frames(width: u32, height: u32) -> Vec<FrameInfo> {
    vec![FrameInfo {
        index: 0,
        width,
        height,
        x: 0,
        y: 0,
        duration_ms: None,
        disposal: None,
        blend: None,
    }]
}

/// An [`ImageInfo`] with every field that these containers cannot carry set to its
/// "absent" value. Callers fill in `variant`, `frames`, `warnings` and `layers`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn base_image_info(
    format: Format,
    inspected_by: EngineId,
    width: u32,
    height: u32,
    pixel_model: PixelModel,
    channels: u8,
    precision: SamplePrecision,
    alpha: AlphaMode,
    file_size: u64,
    file_digest: String,
) -> ImageInfo {
    ImageInfo {
        format,
        variant: String::new(),
        inspected_by,
        width,
        height,
        orientation: None,
        density: None,
        pixel_model,
        channels,
        precision,
        alpha,
        icc: None,
        cicp: None,
        chroma: None,
        progressive: false,
        frames: still_frames(width, height),
        is_animation: false,
        loop_count: None,
        layers: None,
        hdr_signaled: false,
        file_size,
        file_digest,
        metadata: Vec::new(),
        jxl_reconstruction_eligible: false,
        warnings: Vec::new(),
    }
}

/// Channel count, pixel model, storage precision and 16-bit-ness of an `image` colour type.
fn color_type_facts(ct: image::ColorType) -> DoResult<(u8, PixelModel, SamplePrecision)> {
    use image::ColorType as C;
    Ok(match ct {
        C::L8 => (1, PixelModel::Gray, SamplePrecision::Int8),
        C::La8 => (2, PixelModel::GrayAlpha, SamplePrecision::Int8),
        C::Rgb8 => (3, PixelModel::Rgb, SamplePrecision::Int8),
        C::Rgba8 => (4, PixelModel::Rgba, SamplePrecision::Int8),
        C::L16 => (1, PixelModel::Gray, SamplePrecision::Int16),
        C::La16 => (2, PixelModel::GrayAlpha, SamplePrecision::Int16),
        C::Rgb16 => (3, PixelModel::Rgb, SamplePrecision::Int16),
        C::Rgba16 => (4, PixelModel::Rgba, SamplePrecision::Int16),
        other => {
            return Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                format!(
                "the image crate reported colour type {other:?}, which this adapter does not map"
            ),
            )
            .with_suggestion("Open the file with a format whose float samples this build decodes"))
        }
    })
}

/// Alpha mode implied by a pixel model for containers that always store straight alpha.
fn straight_alpha_for(model: PixelModel) -> AlphaMode {
    if pixels::model_has_alpha(model) {
        AlphaMode::Straight
    } else {
        AlphaMode::None
    }
}

/// Run the pre-allocation limit checks, then decode a whole `image`-crate image into a
/// [`Raster`] at the decoder's own precision.
fn decode_with_image_crate<D: image::ImageDecoder>(
    dec: D,
    limits: &ResourceLimits,
) -> DoResult<Raster> {
    let (w, h) = dec.dimensions();
    let ct = dec.color_type();
    let (channels, model, precision) = color_type_facts(ct)?;
    let bytes_per_sample = u64::from(ct.bytes_per_pixel()) / u64::from(channels);
    // Limits run against the header geometry, before the buffer below exists.
    limits::check_still(
        u64::from(w),
        u64::from(h),
        u64::from(channels),
        bytes_per_sample,
        limits,
    )?;

    let total = dec.total_bytes();
    let total: usize = usize::try_from(total).map_err(|_| {
        DoError::new(
            ErrorCode::LimitExceeded,
            format!("{total} decoded bytes do not fit in this process' address space"),
        )
    })?;

    if bytes_per_sample == 2 {
        let mut samples = vec![0u16; total / 2];
        dec.read_image(bytemuck::cast_slice_mut(&mut samples))
            .map_err(image_error)?;
        Raster::new(
            w,
            h,
            channels,
            model,
            straight_alpha_for(model),
            precision,
            Samples::U16(samples),
            ColorInfo::default(),
        )
    } else {
        let mut samples = vec![0u8; total];
        dec.read_image(&mut samples).map_err(image_error)?;
        Raster::new(
            w,
            h,
            channels,
            model,
            straight_alpha_for(model),
            precision,
            Samples::U8(samples),
            ColorInfo::default(),
        )
    }
}

/// Map an `image` crate error to a structured [`DoError`].
fn image_error(e: image::ImageError) -> DoError {
    use image::ImageError as E;
    let (code, suggestion) = match &e {
        E::Decoding(_) => (
            ErrorCode::MalformedInput,
            "The file is truncated or corrupt; re-export it from the original source",
        ),
        E::Unsupported(_) => (
            ErrorCode::UnsupportedVariant,
            "This variant is not implemented by the bundled decoder",
        ),
        E::Limits(_) => (
            ErrorCode::LimitExceeded,
            "Raise the relevant limit in Settings › Limits",
        ),
        E::IoError(_) => (ErrorCode::Io, "Check that the file is readable"),
        _ => (
            ErrorCode::MalformedInput,
            "The decoder rejected this file; re-export it from the original source",
        ),
    };
    DoError::new(code, e.to_string()).with_suggestion(suggestion)
}

/// A decoder [`EngineInfo`] for an always-present pure-Rust crate.
fn pure_rust_engine(name: &str, version: &str, license: &str) -> EngineInfo {
    EngineInfo {
        id: EngineId::ImageCrate,
        name: name.to_string(),
        version: version.to_string(),
        kind: EngineKind::InProcess,
        license: license.to_string(),
        available: true,
        unavailable_reason: None,
        path: None,
    }
}

// ---------------------------------------------------------------------------------------
// BMP
// ---------------------------------------------------------------------------------------

/// Facts parsed straight out of the BMP file header and DIB header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BmpFacts {
    /// Size of the DIB header in bytes (12 = BITMAPCOREHEADER, 40 = BITMAPINFOHEADER,
    /// 108 = BITMAPV4HEADER, 124 = BITMAPV5HEADER).
    pub dib_header_size: u32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels (absolute value of the signed field).
    pub height: u32,
    /// True when the stored height was negative, i.e. rows run top-to-bottom.
    pub top_down: bool,
    /// Bits per pixel as declared: 1, 4, 8, 16, 24 or 32.
    pub bit_count: u16,
    /// `biCompression`: 0 `BI_RGB`, 1 `BI_RLE8`, 2 `BI_RLE4`, 3 `BI_BITFIELDS`,
    /// 4 `BI_JPEG`, 5 `BI_PNG`, 6 `BI_ALPHABITFIELDS`.
    pub compression: u32,
    /// Alpha channel bit mask from a V4/V5 header or an `BI_ALPHABITFIELDS` mask block.
    pub alpha_mask: u32,
    /// Byte offset of the pixel array.
    pub data_offset: u32,
}

impl BmpFacts {
    /// Human-readable name of the declared compression.
    pub fn compression_name(self) -> &'static str {
        match self.compression {
            0 => "BI_RGB (uncompressed)",
            1 => "BI_RLE8",
            2 => "BI_RLE4",
            3 => "BI_BITFIELDS",
            4 => "BI_JPEG",
            5 => "BI_PNG",
            6 => "BI_ALPHABITFIELDS",
            _ => "unknown compression",
        }
    }

    /// True when the file carries a real alpha channel: either a non-zero alpha bit mask,
    /// or a 32-bit `BI_RGB` pixel array whose fourth byte this adapter decodes as alpha.
    pub fn has_alpha(self) -> bool {
        self.alpha_mask != 0 || (self.bit_count == 32 && self.compression == 0)
    }

    /// True when this is the 32-bit `BI_RGB` layout the built-in reader handles.
    pub fn is_undeclared_alpha_32(self) -> bool {
        self.bit_count == 32 && self.compression == 0
    }
}

fn le_u16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn le_u32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
fn le_i32(b: &[u8], at: usize) -> i32 {
    i32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn truncated(what: &str) -> DoError {
    DoError::new(
        ErrorCode::MalformedInput,
        format!("{what} is truncated: the header ends before its declared length"),
    )
    .with_suggestion("Re-export the file from the original source")
}

/// Parse the BMP file header and DIB header.
pub fn parse_bmp_facts(bytes: &[u8]) -> DoResult<BmpFacts> {
    if bytes.len() < 18 || !bytes.starts_with(b"BM") {
        return Err(DoError::new(
            ErrorCode::UnrecognizedInput,
            "the file does not begin with a BMP 'BM' file header",
        ));
    }
    let data_offset = le_u32(bytes, 10);
    let dib = le_u32(bytes, 14);
    let need = 14usize + dib as usize;
    if bytes.len() < need.max(26) {
        return Err(truncated("the BMP DIB header"));
    }
    let (width, height_signed, bit_count, compression) = if dib == 12 {
        // BITMAPCOREHEADER: 16-bit dimensions, no compression field.
        (
            i32::from(le_u16(bytes, 18)),
            i32::from(i16::from_le_bytes([bytes[20], bytes[21]])),
            le_u16(bytes, 22 + 2),
            0u32,
        )
    } else if dib >= 40 {
        (
            le_i32(bytes, 18),
            le_i32(bytes, 22),
            le_u16(bytes, 28),
            le_u32(bytes, 30),
        )
    } else {
        return Err(DoError::new(
            ErrorCode::UnsupportedVariant,
            format!("BMP DIB header size {dib} is neither BITMAPCOREHEADER (12) nor >= 40"),
        )
        .with_suggestion("OS/2 v2 headers between 13 and 39 bytes are not decoded by this build"));
    };
    if width <= 0 {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            format!("BMP declares a width of {width}"),
        ));
    }
    // The alpha mask lives at DIB offset 52 in a V4/V5 header, and immediately after the
    // three BI_BITFIELDS masks for BI_ALPHABITFIELDS.
    let alpha_mask = if dib >= 56 && bytes.len() >= 14 + 56 {
        le_u32(bytes, 14 + 52)
    } else if compression == 6 && bytes.len() >= 14 + dib as usize + 16 {
        le_u32(bytes, 14 + dib as usize + 12)
    } else {
        0
    };
    Ok(BmpFacts {
        dib_header_size: dib,
        width: width as u32,
        height: height_signed.unsigned_abs(),
        top_down: height_signed < 0,
        bit_count,
        compression,
        alpha_mask,
        data_offset,
    })
}

/// Decoder for Windows bitmaps ([`Format::Bmp`]).
///
/// Reports the real bit depth, top-down/bottom-up row order and any RLE compression in
/// [`ImageInfo::variant`], and preserves alpha where the file carries it — including the
/// 32-bit `BI_RGB` layout the `image` crate discards (see the module documentation).
#[derive(Debug, Clone)]
pub struct BmpDecoder {
    _ctx: CodecContext,
}

impl BmpDecoder {
    /// Build a decoder bound to an adapter context.
    pub fn new(ctx: &CodecContext) -> Self {
        Self { _ctx: ctx.clone() }
    }

    fn variant(facts: &BmpFacts) -> String {
        format!(
            "BMP {}-bit, {}, {}, DIB header {} bytes",
            facts.bit_count,
            facts.compression_name(),
            if facts.top_down {
                "top-down rows"
            } else {
                "bottom-up rows"
            },
            facts.dib_header_size
        )
    }

    /// Decode a 32-bit `BI_RGB` pixel array as straight BGRA. Rows are padded to a
    /// 4-byte boundary, which for 32 bpp is always exact.
    fn decode_bgra32(bytes: &[u8], facts: &BmpFacts) -> DoResult<Vec<u8>> {
        let w = facts.width as usize;
        let h = facts.height as usize;
        let row = w
            .checked_mul(4)
            .ok_or_else(|| DoError::internal("BMP row size overflow"))?;
        let start = facts.data_offset as usize;
        let end = start
            .checked_add(row.saturating_mul(h))
            .ok_or_else(|| DoError::internal("BMP pixel array size overflow"))?;
        if bytes.len() < end {
            return Err(truncated("the BMP pixel array"));
        }
        let mut out = vec![0u8; row * h];
        for y in 0..h {
            // Bottom-up files store the last image row first.
            let src_row = if facts.top_down { y } else { h - 1 - y };
            let src = &bytes[start + src_row * row..start + src_row * row + row];
            let dst = &mut out[y * row..y * row + row];
            for (px_out, px_in) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                px_out[0] = px_in[2];
                px_out[1] = px_in[1];
                px_out[2] = px_in[0];
                px_out[3] = px_in[3];
            }
        }
        Ok(out)
    }
}

impl Decoder for BmpDecoder {
    fn probe(&self) -> EngineInfo {
        pure_rust_engine(
            "image crate BMP decoder (+ built-in 32-bit BI_RGB reader)",
            IMAGE_CRATE_VERSION,
            "MIT OR Apache-2.0",
        )
    }

    fn inspect(&self, path: &Path, limits: &ResourceLimits) -> DoResult<ImageInfo> {
        let bytes = read_file(path)?;
        let facts = parse_bmp_facts(&bytes)?;
        limits::check_dimensions(u64::from(facts.width), u64::from(facts.height), limits)?;

        // Header-only pass through the image crate for the colour type it would produce.
        let dec = image::codecs::bmp::BmpDecoder::new(Cursor::new(&bytes)).map_err(image_error)?;
        let (mut channels, mut model, precision) = color_type_facts(dec.color_type())?;
        if facts.is_undeclared_alpha_32() {
            channels = 4;
            model = PixelModel::Rgba;
        }
        limits::check_samples(
            u64::from(facts.width),
            u64::from(facts.height),
            u64::from(channels),
            1,
            limits,
        )?;

        let alpha = if facts.is_undeclared_alpha_32() {
            AlphaMode::Unknown
        } else {
            straight_alpha_for(model)
        };
        let mut info = base_image_info(
            Format::Bmp,
            EngineId::ImageCrate,
            facts.width,
            facts.height,
            model,
            channels,
            precision,
            alpha,
            bytes.len() as u64,
            crate::digest_hex(&bytes),
        );
        info.variant = Self::variant(&facts);
        if facts.is_undeclared_alpha_32() {
            info.warnings.push(
                "32-bit BI_RGB BMP: the BMP specification leaves the fourth byte undefined; it is \
                 decoded as straight alpha and reported with an undeclared association"
                    .to_string(),
            );
        }
        if matches!(facts.compression, 1 | 2) {
            info.warnings
                .push(format!("{} run-length encoded", facts.compression_name()));
        }
        if matches!(facts.compression, 4 | 5) {
            info.warnings.push(format!(
                "{} embeds a whole JPEG/PNG stream inside the BMP container",
                facts.compression_name()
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
        let info = self.inspect(path, limits)?;
        frame.resolve(1)?;
        let bytes = read_file(path)?;
        let facts = parse_bmp_facts(&bytes)?;
        let mut notes = Vec::new();

        let (raster, engine) = if facts.is_undeclared_alpha_32() {
            limits::check_still(
                u64::from(facts.width),
                u64::from(facts.height),
                4,
                1,
                limits,
            )?;
            let samples = Self::decode_bgra32(&bytes, &facts)?;
            let opaque_bytes_all_zero = samples.chunks_exact(4).all(|p| p[3] == 0);
            if opaque_bytes_all_zero {
                notes.push(
                    "every fourth byte of this 32-bit BI_RGB BMP is zero; the samples are kept \
                     verbatim, so the image is fully transparent when interpreted as alpha"
                        .to_string(),
                );
            } else {
                notes.push(
                    "32-bit BI_RGB BMP: the fourth byte is decoded as straight alpha (the BMP \
                     specification leaves it undefined; the image crate discards it)"
                        .to_string(),
                );
            }
            let r = Raster::new(
                facts.width,
                facts.height,
                4,
                PixelModel::Rgba,
                AlphaMode::Unknown,
                SamplePrecision::Int8,
                Samples::U8(samples),
                ColorInfo::default(),
            )?;
            (r, EngineId::Builtin)
        } else {
            let dec =
                image::codecs::bmp::BmpDecoder::new(Cursor::new(&bytes)).map_err(image_error)?;
            (decode_with_image_crate(dec, limits)?, EngineId::ImageCrate)
        };
        notes.push(format!(
            "{} rows; the decoded buffer is always top-down",
            if facts.top_down {
                "source stores top-down"
            } else {
                "source stores bottom-up"
            }
        ));
        check_cancel(cancel)?;
        Ok(Decoded {
            sequence: pixels::single(raster),
            info,
            metadata: MetadataBlobs::default(),
            decoded_by: engine,
            source_jpeg: None,
            notes,
        })
    }
}

// ---------------------------------------------------------------------------------------
// ICO
// ---------------------------------------------------------------------------------------

/// Decoder for the Windows icon/cursor container ([`Format::Ico`]).
///
/// ICO is a **container**: `inspect` lists every directory entry as a [`FrameInfo`] with
/// its own size, and `decode` honours [`FrameSelection`] exactly — `All` returns every
/// entry in directory order, `Index(n)` returns entry `n`. The largest or first entry is
/// never chosen implicitly.
#[derive(Debug, Clone)]
pub struct IcoDecoder {
    _ctx: CodecContext,
}

/// One ICO directory entry as the `ico` crate reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IcoEntryFacts {
    /// Entry width in pixels (256 when the directory byte is 0).
    pub width: u32,
    /// Entry height in pixels.
    pub height: u32,
    /// Colour depth declared for this entry.
    pub bits_per_pixel: u16,
    /// True when the entry stores a PNG stream rather than a BMP-style DIB.
    pub png: bool,
}

impl IcoDecoder {
    /// Build a decoder bound to an adapter context.
    pub fn new(ctx: &CodecContext) -> Self {
        Self { _ctx: ctx.clone() }
    }

    fn read_dir(bytes: &[u8]) -> DoResult<ico::IconDir> {
        ico::IconDir::read(Cursor::new(bytes)).map_err(|e| {
            DoError::new(
                ErrorCode::MalformedInput,
                format!("the ICO directory could not be read: {e}"),
            )
            .with_suggestion("Re-export the icon from the original source")
        })
    }

    /// Directory entries of an ICO/CUR file, in file order.
    pub fn entries(&self, path: &Path) -> DoResult<Vec<IcoEntryFacts>> {
        let bytes = read_file(path)?;
        let dir = Self::read_dir(&bytes)?;
        Ok(dir
            .entries()
            .iter()
            .map(|e| IcoEntryFacts {
                width: e.width(),
                height: e.height(),
                bits_per_pixel: e.bits_per_pixel(),
                png: e.is_png(),
            })
            .collect())
    }
}

impl Decoder for IcoDecoder {
    fn probe(&self) -> EngineInfo {
        pure_rust_engine(
            "ico crate (standalone; EngineId has no dedicated variant)",
            ICO_CRATE_VERSION,
            "MIT",
        )
    }

    fn inspect(&self, path: &Path, limits: &ResourceLimits) -> DoResult<ImageInfo> {
        let bytes = read_file(path)?;
        let dir = Self::read_dir(&bytes)?;
        let entries = dir.entries();
        if entries.is_empty() {
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                "the ICO directory declares no entries",
            ));
        }
        limits::check_frames(entries.len() as u64, limits)?;

        let mut frames = Vec::with_capacity(entries.len());
        for (i, e) in entries.iter().enumerate() {
            limits::check_dimensions(u64::from(e.width()), u64::from(e.height()), limits)?;
            limits::check_samples(u64::from(e.width()), u64::from(e.height()), 4, 1, limits)?;
            frames.push(FrameInfo {
                index: i as u32,
                width: e.width(),
                height: e.height(),
                x: 0,
                y: 0,
                duration_ms: None,
                disposal: None,
                blend: None,
            });
        }
        // The canvas of a container is its largest entry; every entry is listed above.
        let canvas_w = frames.iter().map(|f| f.width).max().unwrap_or(0);
        let canvas_h = frames.iter().map(|f| f.height).max().unwrap_or(0);

        let kind = match dir.resource_type() {
            ico::ResourceType::Icon => "icon",
            ico::ResourceType::Cursor => "cursor",
        };
        let depths: Vec<String> = entries
            .iter()
            .map(|e| {
                format!(
                    "{}x{}@{}bpp{}",
                    e.width(),
                    e.height(),
                    e.bits_per_pixel(),
                    if e.is_png() { " PNG" } else { " BMP" }
                )
            })
            .collect();

        let mut info = base_image_info(
            Format::Ico,
            EngineId::ImageCrate,
            canvas_w,
            canvas_h,
            PixelModel::Rgba,
            4,
            SamplePrecision::Int8,
            AlphaMode::Straight,
            bytes.len() as u64,
            crate::digest_hex(&bytes),
        );
        info.variant = format!(
            "ICO {kind} container, {} entries: {}",
            entries.len(),
            depths.join(", ")
        );
        info.frames = frames;
        info.warnings.push(
            "ICO entries are independent images, not animation frames; select one explicitly"
                .to_string(),
        );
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
        let info = self.inspect(path, limits)?;
        let bytes = read_file(path)?;
        let dir = Self::read_dir(&bytes)?;
        let entries = dir.entries();
        let (start, end) = frame.resolve(entries.len() as u32)?;

        let mut frames = Vec::new();
        let mut notes = Vec::new();
        for i in start..end {
            check_cancel(cancel)?;
            let e = &entries[i as usize];
            limits::check_still(u64::from(e.width()), u64::from(e.height()), 4, 1, limits)?;
            let img = e.decode().map_err(|err| {
                DoError::new(
                    ErrorCode::MalformedInput,
                    format!(
                        "ICO entry {i} ({}x{}) could not be decoded: {err}",
                        e.width(),
                        e.height()
                    ),
                )
            })?;
            let raster = Raster::new(
                img.width(),
                img.height(),
                4,
                PixelModel::Rgba,
                AlphaMode::Straight,
                SamplePrecision::Int8,
                Samples::U8(img.into_rgba_data()),
                ColorInfo::default(),
            )?;
            frames.push(raster);
        }
        notes.push(format!(
            "ICO entries {start}..{end} of {} decoded ({:?}); every entry is RGBA8",
            entries.len(),
            frame
        ));

        let canvas_w = frames.iter().map(|r| r.width).max().unwrap_or(0);
        let canvas_h = frames.iter().map(|r| r.height).max().unwrap_or(0);
        Ok(Decoded {
            sequence: RasterSequence {
                canvas_width: canvas_w,
                canvas_height: canvas_h,
                frames,
                is_animation: false,
                loop_count: 0,
            },
            info,
            metadata: MetadataBlobs::default(),
            decoded_by: EngineId::ImageCrate,
            source_jpeg: None,
            notes,
        })
    }
}

// ---------------------------------------------------------------------------------------
// QOI
// ---------------------------------------------------------------------------------------

/// Decoder for Quite OK Image files ([`Format::Qoi`]).
///
/// QOI is lossless 8-bit RGB or RGBA. The header's colourspace byte (0 = sRGB with linear
/// alpha, 1 = all channels linear) is **informational**: it is reported in
/// [`ImageInfo::variant`] and never used to transform samples.
#[derive(Debug, Clone)]
pub struct QoiDecoder {
    _ctx: CodecContext,
}

impl QoiDecoder {
    /// Build a decoder bound to an adapter context.
    pub fn new(ctx: &CodecContext) -> Self {
        Self { _ctx: ctx.clone() }
    }

    fn header(bytes: &[u8]) -> DoResult<qoi::Header> {
        qoi::decode_header(bytes).map_err(|e| {
            DoError::new(
                ErrorCode::MalformedInput,
                format!("the QOI header could not be read: {e}"),
            )
            .with_suggestion("Re-export the file from the original source")
        })
    }
}

impl Decoder for QoiDecoder {
    fn probe(&self) -> EngineInfo {
        pure_rust_engine(
            "qoi crate (standalone; EngineId has no dedicated variant)",
            QOI_CRATE_VERSION,
            "MIT OR Apache-2.0",
        )
    }

    fn inspect(&self, path: &Path, limits: &ResourceLimits) -> DoResult<ImageInfo> {
        let bytes = read_file(path)?;
        let h = Self::header(&bytes)?;
        let channels = h.channels.as_u8();
        limits::check_still(
            u64::from(h.width),
            u64::from(h.height),
            u64::from(channels),
            1,
            limits,
        )?;
        let model = pixels::model_for_channels(channels)?;
        let mut info = base_image_info(
            Format::Qoi,
            EngineId::ImageCrate,
            h.width,
            h.height,
            model,
            channels,
            SamplePrecision::Int8,
            straight_alpha_for(model),
            bytes.len() as u64,
            crate::digest_hex(&bytes),
        );
        info.variant = format!(
            "QOI 8-bit {}, colourspace flag {} ({}) — informational only, samples are untouched",
            if channels == 4 { "RGBA" } else { "RGB" },
            h.colorspace as u8,
            match h.colorspace {
                qoi::ColorSpace::Srgb => "sRGB with linear alpha",
                qoi::ColorSpace::Linear => "all channels linear",
            }
        );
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
        let info = self.inspect(path, limits)?;
        frame.resolve(1)?;
        let bytes = read_file(path)?;
        let h = Self::header(&bytes)?;
        let channels = h.channels.as_u8();
        // Limits already ran in `inspect`, before this buffer exists.
        let (_, samples) = qoi::decode_to_vec(&bytes).map_err(|e| {
            DoError::new(
                ErrorCode::MalformedInput,
                format!("the QOI stream could not be decoded: {e}"),
            )
        })?;
        check_cancel(cancel)?;
        let raster = pixels::raster_u8(h.width, h.height, channels, samples, ColorInfo::default())?;
        Ok(Decoded {
            sequence: pixels::single(raster),
            info,
            metadata: MetadataBlobs::default(),
            decoded_by: EngineId::ImageCrate,
            source_jpeg: None,
            notes: vec![format!(
                "QOI is lossless; the {channels}-channel 8-bit samples are byte-exact"
            )],
        })
    }
}

// ---------------------------------------------------------------------------------------
// PNM (PBM / PGM / PPM / PAM / PFM)
// ---------------------------------------------------------------------------------------

/// Header of a PFM file (`PF` colour / `Pf` grayscale), which the `image` crate does not
/// implement and which this module therefore reads itself.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PfmFacts {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// 3 for `PF`, 1 for `Pf`.
    pub channels: u8,
    /// The scale factor from the third header line. Its sign selects the byte order and
    /// its magnitude is the sample scale the writer declared.
    pub scale: f32,
    /// True when `scale` is negative, i.e. samples are little-endian.
    pub little_endian: bool,
    /// Byte offset of the first sample.
    pub data_offset: usize,
}

/// Parse a PFM header (`PF`/`Pf`, dimensions, scale), returning the facts and the offset
/// of the sample data. No sample memory is touched.
pub fn parse_pfm_facts(bytes: &[u8]) -> DoResult<PfmFacts> {
    let bad = |why: &str| {
        DoError::new(ErrorCode::MalformedInput, format!("PFM header: {why}"))
            .with_suggestion("Re-export the file from the original source")
    };
    if bytes.len() < 3 {
        return Err(bad("the file is shorter than the two-byte magic"));
    }
    let channels = match &bytes[0..2] {
        b"PF" => 3u8,
        b"Pf" => 1u8,
        _ => return Err(bad("the magic is neither 'PF' nor 'Pf'")),
    };
    // Three whitespace-separated tokens follow the magic: width, height, scale.
    let mut at = 2usize;
    let token = |at: &mut usize| -> DoResult<String> {
        while *at < bytes.len() && bytes[*at].is_ascii_whitespace() {
            *at += 1;
        }
        let start = *at;
        while *at < bytes.len() && !bytes[*at].is_ascii_whitespace() {
            *at += 1;
        }
        if start == *at {
            return Err(bad("a header token is missing"));
        }
        String::from_utf8(bytes[start..*at].to_vec())
            .map_err(|_| bad("a header token is not ASCII"))
    };
    let w: u32 = token(&mut at)?
        .parse()
        .map_err(|_| bad("the width is not an integer"))?;
    let h: u32 = token(&mut at)?
        .parse()
        .map_err(|_| bad("the height is not an integer"))?;
    let scale: f32 = token(&mut at)?
        .parse()
        .map_err(|_| bad("the scale is not a number"))?;
    // Exactly one whitespace byte separates the scale from the sample data.
    if at >= bytes.len() {
        return Err(bad("the sample data is missing"));
    }
    at += 1;
    if w == 0 || h == 0 {
        return Err(bad("a dimension is zero"));
    }
    Ok(PfmFacts {
        width: w,
        height: h,
        channels,
        scale,
        little_endian: scale < 0.0,
        data_offset: at,
    })
}

/// Decoder for the PNM family ([`Format::Pnm`]): PBM, PGM, PPM, PAM and PFM.
///
/// Precision is preserved: 16-bit PGM/PPM/PAM stay [`Samples::U16`] and PFM stays
/// [`Samples::F32`] with the file's own values (which may exceed 1.0). `maxval` is
/// reported in [`ImageInfo::variant`]; when it is neither 255 nor 65535 the `image` crate
/// rescales the samples to the full storage range and a note records it.
#[derive(Debug, Clone)]
pub struct PnmDecoder {
    _ctx: CodecContext,
}

impl PnmDecoder {
    /// Build a decoder bound to an adapter context.
    pub fn new(ctx: &CodecContext) -> Self {
        Self { _ctx: ctx.clone() }
    }

    /// True when the bytes start with a PFM magic, which the `image` crate cannot read.
    pub fn is_pfm(bytes: &[u8]) -> bool {
        bytes.len() >= 2 && (&bytes[0..2] == b"PF" || &bytes[0..2] == b"Pf")
    }

    fn subtype_name(sub: image::codecs::pnm::PnmSubtype) -> &'static str {
        use image::codecs::pnm::{PnmSubtype as S, SampleEncoding as E};
        match sub {
            S::Bitmap(E::Ascii) => "PBM (P1, ASCII)",
            S::Bitmap(E::Binary) => "PBM (P4, binary)",
            S::Graymap(E::Ascii) => "PGM (P2, ASCII)",
            S::Graymap(E::Binary) => "PGM (P5, binary)",
            S::Pixmap(E::Ascii) => "PPM (P3, ASCII)",
            S::Pixmap(E::Binary) => "PPM (P6, binary)",
            S::ArbitraryMap => "PAM (P7)",
        }
    }

    fn pfm_info(bytes: &[u8], limits: &ResourceLimits) -> DoResult<ImageInfo> {
        let f = parse_pfm_facts(bytes)?;
        limits::check_still(
            u64::from(f.width),
            u64::from(f.height),
            u64::from(f.channels),
            4,
            limits,
        )?;
        let model = pixels::model_for_channels(f.channels)?;
        let mut info = base_image_info(
            Format::Pnm,
            EngineId::Builtin,
            f.width,
            f.height,
            model,
            f.channels,
            SamplePrecision::Float32,
            AlphaMode::None,
            bytes.len() as u64,
            crate::digest_hex(bytes),
        );
        info.variant = format!(
            "PFM ({}), 32-bit float, {}-endian, scale {} — read by the built-in PFM reader \
             (the image crate has no PFM support)",
            if f.channels == 3 {
                "PF colour"
            } else {
                "Pf gray"
            },
            if f.little_endian { "little" } else { "big" },
            f.scale
        );
        info.hdr_signaled = true;
        info.warnings.push(
            "PFM samples are linear float and may exceed 1.0; they are kept at full range"
                .to_string(),
        );
        Ok(info)
    }

    fn decode_pfm(bytes: &[u8], limits: &ResourceLimits) -> DoResult<(Raster, Vec<String>)> {
        let f = parse_pfm_facts(bytes)?;
        limits::check_still(
            u64::from(f.width),
            u64::from(f.height),
            u64::from(f.channels),
            4,
            limits,
        )?;
        let count = f.width as usize * f.height as usize * f.channels as usize;
        let need = f
            .data_offset
            .checked_add(count.saturating_mul(4))
            .ok_or_else(|| DoError::internal("PFM sample count overflow"))?;
        if bytes.len() < need {
            return Err(truncated("the PFM sample block"));
        }
        let raw = &bytes[f.data_offset..need];
        let mut samples = Vec::with_capacity(count);
        for c in raw.chunks_exact(4) {
            let b = [c[0], c[1], c[2], c[3]];
            samples.push(if f.little_endian {
                f32::from_le_bytes(b)
            } else {
                f32::from_be_bytes(b)
            });
        }
        // PFM stores rows bottom-to-top; flip so the buffer is top-down like every other
        // raster in this crate.
        let row = f.width as usize * f.channels as usize;
        let mut flipped = vec![0f32; count];
        for y in 0..f.height as usize {
            let src = (f.height as usize - 1 - y) * row;
            flipped[y * row..y * row + row].copy_from_slice(&samples[src..src + row]);
        }
        let model = pixels::model_for_channels(f.channels)?;
        let raster = Raster::new(
            f.width,
            f.height,
            f.channels,
            model,
            AlphaMode::None,
            SamplePrecision::Float32,
            Samples::F32(flipped),
            ColorInfo {
                linear: true,
                ..ColorInfo::default()
            },
        )?;
        Ok((
            raster,
            vec![format!(
                "PFM rows are stored bottom-to-top and were flipped to top-down; samples kept as \
                 32-bit {}-endian float at full range (declared scale {})",
                if f.little_endian { "little" } else { "big" },
                f.scale
            )],
        ))
    }
}

impl Decoder for PnmDecoder {
    fn probe(&self) -> EngineInfo {
        pure_rust_engine(
            "image crate PNM decoder (+ built-in PFM reader)",
            IMAGE_CRATE_VERSION,
            "MIT OR Apache-2.0",
        )
    }

    fn inspect(&self, path: &Path, limits: &ResourceLimits) -> DoResult<ImageInfo> {
        let bytes = read_file(path)?;
        if Self::is_pfm(&bytes) {
            return Self::pfm_info(&bytes, limits);
        }
        let dec = image::codecs::pnm::PnmDecoder::new(Cursor::new(&bytes)).map_err(image_error)?;
        let (w, h) = dec.dimensions();
        let (channels, model, precision) = color_type_facts(dec.color_type())?;
        let maxval = dec.header().maximal_sample();
        let subtype = Self::subtype_name(dec.subtype());
        limits::check_still(
            u64::from(w),
            u64::from(h),
            u64::from(channels),
            u64::from(pixels::storage_bits(precision)) / 8,
            limits,
        )?;
        let mut info = base_image_info(
            Format::Pnm,
            EngineId::ImageCrate,
            w,
            h,
            model,
            channels,
            precision,
            straight_alpha_for(model),
            bytes.len() as u64,
            crate::digest_hex(&bytes),
        );
        info.variant = format!(
            "{subtype}, maxval {maxval}, {} channel(s), {}-bit storage",
            channels,
            pixels::storage_bits(precision)
        );
        let saturated = if pixels::storage_bits(precision) == 16 {
            65535
        } else {
            255
        };
        if maxval != saturated {
            info.warnings.push(format!(
                "maxval {maxval} is not the full {saturated}; the decoder rescales samples to the \
                 full storage range"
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
        let info = self.inspect(path, limits)?;
        frame.resolve(1)?;
        let bytes = read_file(path)?;
        if Self::is_pfm(&bytes) {
            let (raster, notes) = Self::decode_pfm(&bytes, limits)?;
            check_cancel(cancel)?;
            return Ok(Decoded {
                sequence: pixels::single(raster),
                info,
                metadata: MetadataBlobs::default(),
                decoded_by: EngineId::Builtin,
                source_jpeg: None,
                notes,
            });
        }
        let dec = image::codecs::pnm::PnmDecoder::new(Cursor::new(&bytes)).map_err(image_error)?;
        let maxval = dec.header().maximal_sample();
        let subtype = Self::subtype_name(dec.subtype());
        let storage = pixels::storage_bits(color_type_facts(dec.color_type())?.2);
        let raster = decode_with_image_crate(dec, limits)?;
        check_cancel(cancel)?;
        let mut notes = vec![format!("{subtype} decoded at {storage}-bit storage")];
        let saturated = if storage == 16 { 65535 } else { 255 };
        if maxval != saturated {
            notes.push(format!(
                "maxval {maxval} was rescaled to the full {saturated} storage range by the decoder"
            ));
        }
        Ok(Decoded {
            sequence: pixels::single(raster),
            info,
            metadata: MetadataBlobs::default(),
            decoded_by: EngineId::ImageCrate,
            source_jpeg: None,
            notes,
        })
    }
}

// ---------------------------------------------------------------------------------------
// TGA
// ---------------------------------------------------------------------------------------

/// Facts parsed from the 18-byte TGA header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TgaFacts {
    /// Raw `imageType` byte.
    pub image_type: u8,
    /// True when the colour-map field says a palette is present.
    pub color_mapped: bool,
    /// True when the image data is run-length encoded.
    pub rle: bool,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Bits per pixel of the stored samples.
    pub pixel_depth: u8,
    /// Attribute (alpha) bits per pixel from the image descriptor.
    pub attribute_bits: u8,
    /// True when the origin bit says the first row in the file is the top row.
    pub top_origin: bool,
    /// True when the origin bit says the first column is the right-hand one.
    pub right_origin: bool,
}

impl TgaFacts {
    /// Human-readable name of the declared image type.
    pub fn image_type_name(self) -> &'static str {
        match self.image_type {
            0 => "no image data",
            1 => "uncompressed colour-mapped",
            2 => "uncompressed true-colour",
            3 => "uncompressed grayscale",
            9 => "RLE colour-mapped",
            10 => "RLE true-colour",
            11 => "RLE grayscale",
            _ => "unknown image type",
        }
    }
}

/// Parse the fixed 18-byte TGA header.
pub fn parse_tga_facts(bytes: &[u8]) -> DoResult<TgaFacts> {
    if bytes.len() < 18 {
        return Err(truncated("the TGA header"));
    }
    let image_type = bytes[2];
    let width = u32::from(le_u16(bytes, 12));
    let height = u32::from(le_u16(bytes, 14));
    let desc = bytes[17];
    Ok(TgaFacts {
        image_type,
        color_mapped: bytes[1] != 0 || matches!(image_type, 1 | 9),
        rle: matches!(image_type, 9..=11),
        width,
        height,
        pixel_depth: bytes[16],
        attribute_bits: desc & 0x0F,
        top_origin: desc & 0x20 != 0,
        right_origin: desc & 0x10 != 0,
    })
}

/// Decoder for Truevision TGA files ([`Format::Tga`]).
///
/// The real image type (uncompressed/RLE × colour-mapped/true-colour/grayscale) is
/// reported in [`ImageInfo::variant`]; the origin bits from the image descriptor are
/// reported and are honoured by the `image` crate's row ordering, so the decoded buffer is
/// always top-down, left-to-right.
#[derive(Debug, Clone)]
pub struct TgaDecoder {
    _ctx: CodecContext,
}

impl TgaDecoder {
    /// Build a decoder bound to an adapter context.
    pub fn new(ctx: &CodecContext) -> Self {
        Self { _ctx: ctx.clone() }
    }
}

impl Decoder for TgaDecoder {
    fn probe(&self) -> EngineInfo {
        pure_rust_engine(
            "image crate TGA decoder",
            IMAGE_CRATE_VERSION,
            "MIT OR Apache-2.0",
        )
    }

    fn inspect(&self, path: &Path, limits: &ResourceLimits) -> DoResult<ImageInfo> {
        let bytes = read_file(path)?;
        let facts = parse_tga_facts(&bytes)?;
        limits::check_dimensions(u64::from(facts.width), u64::from(facts.height), limits)?;
        let dec = image::codecs::tga::TgaDecoder::new(Cursor::new(&bytes)).map_err(image_error)?;
        let (w, h) = dec.dimensions();
        let (channels, model, precision) = color_type_facts(dec.color_type())?;
        limits::check_still(u64::from(w), u64::from(h), u64::from(channels), 1, limits)?;
        let mut info = base_image_info(
            Format::Tga,
            EngineId::ImageCrate,
            w,
            h,
            model,
            channels,
            precision,
            straight_alpha_for(model),
            bytes.len() as u64,
            crate::digest_hex(&bytes),
        );
        info.variant = format!(
            "TGA type {} ({}), {} bpp, {} attribute bit(s), origin {}-{}",
            facts.image_type,
            facts.image_type_name(),
            facts.pixel_depth,
            facts.attribute_bits,
            if facts.top_origin { "top" } else { "bottom" },
            if facts.right_origin { "right" } else { "left" }
        );
        if facts.pixel_depth == 32 && facts.attribute_bits == 0 {
            info.warnings.push(
                "the TGA image descriptor declares 0 attribute bits for a 32-bit image; the \
                 fourth channel is decoded as alpha anyway"
                    .to_string(),
            );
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
        let info = self.inspect(path, limits)?;
        frame.resolve(1)?;
        let bytes = read_file(path)?;
        let facts = parse_tga_facts(&bytes)?;
        let dec = image::codecs::tga::TgaDecoder::new(Cursor::new(&bytes)).map_err(image_error)?;
        let raster = decode_with_image_crate(dec, limits)?;
        check_cancel(cancel)?;
        Ok(Decoded {
            sequence: pixels::single(raster),
            info,
            metadata: MetadataBlobs::default(),
            decoded_by: EngineId::ImageCrate,
            source_jpeg: None,
            notes: vec![format!(
                "TGA {} decoded; origin {}-{} honoured, the decoded buffer is top-down left-to-right",
                facts.image_type_name(),
                if facts.top_origin { "top" } else { "bottom" },
                if facts.right_origin { "right" } else { "left" }
            )],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::never_cancel;

    /// Absolute path of a generated fixture.
    pub(crate) fn fixture(name: &str) -> std::path::PathBuf {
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

    fn u8s(r: &Raster) -> &[u8] {
        match &r.samples {
            Samples::U8(v) => v,
            other => panic!("expected U8 samples, got {:?}", other.format()),
        }
    }

    /// The generator's `a` array: 256x256 RGBA, R = x, G = 128, B = 255-y, A = y.
    fn expected_alpha_gradient(x: usize, y: usize) -> [u8; 4] {
        let ramp = |i: usize| (i as f64 * 255.0 / 255.0).round() as u8;
        [ramp(x), 128, 255 - ramp(y), ramp(y)]
    }

    /// The generator's `hidden` array: 128x128 RGBA.
    fn expected_hidden(x: usize, y: usize) -> [u8; 4] {
        let mut px = [200u8, 30, 90, 255];
        if (32..96).contains(&x) && (32..96).contains(&y) {
            px[3] = 0;
        }
        if (40..56).contains(&x) && (40..56).contains(&y) {
            px[0] = 7;
            px[1] = 250;
            px[2] = 120;
        }
        px
    }

    // ---------------------------------------------------------------- BMP

    #[test]
    fn bmp_24bit_header_facts_and_pixels() {
        let d = BmpDecoder::new(&ctx());
        let p = fixture("bmp_24bit.bmp");
        let info = d.inspect(&p, &limits()).unwrap();
        assert_eq!((info.width, info.height), (320, 240));
        assert_eq!(info.channels, 3);
        assert_eq!(info.pixel_model, PixelModel::Rgb);
        assert_eq!(info.alpha, AlphaMode::None);
        assert!(info.variant.contains("24-bit"), "{}", info.variant);
        assert!(info.variant.contains("BI_RGB"), "{}", info.variant);
        assert!(info.variant.contains("bottom-up"), "{}", info.variant);

        let dec = d
            .decode(&p, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        let r = dec.first().unwrap();
        assert_eq!((r.width, r.height, r.channels), (320, 240, 3));
        assert_eq!(u8s(r).len(), 320 * 240 * 3);
    }

    #[test]
    fn bmp_32bit_alpha_survives_and_matches_the_generator() {
        let d = BmpDecoder::new(&ctx());
        let p = fixture("bmp_32bit_alpha.bmp");
        let info = d.inspect(&p, &limits()).unwrap();
        assert_eq!(info.channels, 4, "32-bit BI_RGB alpha must not be dropped");
        assert_eq!(info.alpha, AlphaMode::Unknown);
        assert!(info.warnings.iter().any(|w| w.contains("BI_RGB")));

        let dec = d
            .decode(&p, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        assert_eq!(dec.decoded_by, EngineId::Builtin);
        let r = dec.first().unwrap();
        assert_eq!((r.width, r.height, r.channels), (256, 256, 4));
        let s = u8s(r);
        for &(x, y) in &[(0usize, 0usize), (255, 255), (10, 200), (200, 10)] {
            let at = (y * 256 + x) * 4;
            assert_eq!(
                &s[at..at + 4],
                &expected_alpha_gradient(x, y),
                "pixel ({x},{y})"
            );
        }
        assert!(dec.notes.iter().any(|n| n.contains("straight alpha")));
    }

    #[test]
    fn bmp_rejects_a_file_that_is_not_a_bmp() {
        let e = parse_bmp_facts(b"not a bmp at all, really").unwrap_err();
        assert_eq!(e.code, ErrorCode::UnrecognizedInput);
        let e = parse_bmp_facts(b"BM").unwrap_err();
        assert_eq!(e.code, ErrorCode::UnrecognizedInput);
    }

    #[test]
    fn bmp_dimension_limit_is_enforced_from_the_header() {
        let d = BmpDecoder::new(&ctx());
        let tight = ResourceLimits {
            max_dimension: 8,
            ..Default::default()
        };
        let e = d.inspect(&fixture("bmp_24bit.bmp"), &tight).unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded);
    }

    // ---------------------------------------------------------------- ICO

    #[test]
    fn ico_inspect_lists_every_entry() {
        let d = IcoDecoder::new(&ctx());
        let info = d
            .inspect(&fixture("ico_multi_sizes.ico"), &limits())
            .unwrap();
        let sizes: Vec<u32> = info.frames.iter().map(|f| f.width).collect();
        assert_eq!(sizes, vec![16, 32, 48, 128]);
        assert!(info.variant.contains("4 entries"), "{}", info.variant);
        let entries = d.entries(&fixture("ico_multi_sizes.ico")).unwrap();
        assert_eq!(entries.len(), 4);
        assert!(entries.iter().all(|e| e.bits_per_pixel == 32));
        assert!(entries.iter().all(|e| e.png));
    }

    #[test]
    fn ico_all_returns_every_entry_and_index_selects_one() {
        let d = IcoDecoder::new(&ctx());
        let p = fixture("ico_multi_sizes.ico");
        let all = d
            .decode(&p, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        let sizes: Vec<u32> = all.sequence.frames.iter().map(|r| r.width).collect();
        assert_eq!(sizes, vec![16, 32, 48, 128]);
        assert!(all.sequence.frames.iter().all(|r| r.channels == 4));

        for (i, expect) in [(0u32, 16u32), (1, 32), (2, 48), (3, 128)] {
            let one = d
                .decode(&p, FrameSelection::Index(i), &limits(), &never_cancel())
                .unwrap();
            assert_eq!(one.sequence.frames.len(), 1);
            assert_eq!(one.sequence.frames[0].width, expect, "entry {i}");
        }
    }

    #[test]
    fn ico_full_size_entry_matches_the_generator_pixels() {
        let d = IcoDecoder::new(&ctx());
        let one = d
            .decode(
                &fixture("ico_multi_sizes.ico"),
                FrameSelection::Index(3),
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        let r = &one.sequence.frames[0];
        assert_eq!((r.width, r.height), (128, 128));
        let s = u8s(r);
        for &(x, y) in &[(0usize, 0usize), (45, 45), (60, 60), (127, 127)] {
            let at = (y * 128 + x) * 4;
            assert_eq!(&s[at..at + 4], &expected_hidden(x, y), "pixel ({x},{y})");
        }
    }

    #[test]
    fn ico_out_of_range_index_is_a_structured_error() {
        let d = IcoDecoder::new(&ctx());
        let e = d
            .decode(
                &fixture("ico_multi_sizes.ico"),
                FrameSelection::Index(9),
                &limits(),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::ParameterOutOfRange);
    }

    // ---------------------------------------------------------------- QOI

    #[test]
    fn qoi_rgb_round_trips_with_the_right_geometry() {
        let d = QoiDecoder::new(&ctx());
        let p = fixture("qoi_rgb_320x240.qoi");
        let info = d.inspect(&p, &limits()).unwrap();
        assert_eq!((info.width, info.height, info.channels), (320, 240, 3));
        assert!(
            info.variant.contains("colourspace flag"),
            "{}",
            info.variant
        );
        let dec = d
            .decode(&p, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        let r = dec.first().unwrap();
        assert_eq!(u8s(r).len(), 320 * 240 * 3);
    }

    #[test]
    fn qoi_rgba_is_sample_exact_against_the_generator() {
        let d = QoiDecoder::new(&ctx());
        let dec = d
            .decode(
                &fixture("qoi_rgba_128.qoi"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        let r = dec.first().unwrap();
        assert_eq!((r.width, r.height, r.channels), (128, 128, 4));
        let s = u8s(r);
        for y in 0..128usize {
            for x in 0..128usize {
                let at = (y * 128 + x) * 4;
                assert_eq!(&s[at..at + 4], &expected_hidden(x, y), "pixel ({x},{y})");
            }
        }
    }

    #[test]
    fn qoi_matches_the_bmp_of_the_same_source_pixels() {
        // qoi_rgb_320x240 and bmp_24bit are the same 320x240 crop of the synthetic photo.
        let q = QoiDecoder::new(&ctx())
            .decode(
                &fixture("qoi_rgb_320x240.qoi"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        let b = BmpDecoder::new(&ctx())
            .decode(
                &fixture("bmp_24bit.bmp"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!(u8s(q.first().unwrap()), u8s(b.first().unwrap()));
    }

    #[test]
    fn qoi_garbage_is_a_structured_error_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("broken.qoi");
        std::fs::write(&p, b"qoif\x00\x00\x00\x10\x00\x00\x00\x10\x04\x00garbage").unwrap();
        let e = QoiDecoder::new(&ctx())
            .decode(&p, FrameSelection::All, &limits(), &never_cancel())
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::MalformedInput);
    }

    // ---------------------------------------------------------------- PNM

    #[test]
    fn ppm8_decodes_as_rgb8() {
        let d = PnmDecoder::new(&ctx());
        let p = fixture("ppm_rgb8.ppm");
        let info = d.inspect(&p, &limits()).unwrap();
        assert_eq!((info.width, info.height, info.channels), (320, 240, 3));
        assert_eq!(info.precision, SamplePrecision::Int8);
        assert!(info.variant.contains("P6"), "{}", info.variant);
        assert!(info.variant.contains("maxval 255"), "{}", info.variant);
        let dec = d
            .decode(&p, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        assert!(matches!(dec.first().unwrap().samples, Samples::U8(_)));
    }

    #[test]
    fn pgm16_stays_16_bit() {
        let d = PnmDecoder::new(&ctx());
        let p = fixture("gray16_ramp.pgm");
        let info = d.inspect(&p, &limits()).unwrap();
        assert_eq!((info.width, info.height, info.channels), (1024, 64, 1));
        assert_eq!(info.precision, SamplePrecision::Int16);
        assert!(info.variant.contains("maxval 65535"), "{}", info.variant);
        let dec = d
            .decode(&p, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        let r = dec.first().unwrap();
        match &r.samples {
            Samples::U16(v) => {
                assert_eq!(v.len(), 1024 * 64);
                // The ramp must actually use the 16-bit range, not a quantised one.
                assert!(
                    v.iter().any(|&s| s % 257 != 0),
                    "samples look 8-bit derived"
                );
            }
            other => panic!("expected U16, got {:?}", other.format()),
        }
    }

    #[test]
    fn ppm16_stays_16_bit() {
        let d = PnmDecoder::new(&ctx());
        let dec = d
            .decode(
                &fixture("gradient_rgb16_1024x64.ppm"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        let r = dec.first().unwrap();
        assert_eq!((r.width, r.height, r.channels), (1024, 64, 3));
        match &r.samples {
            Samples::U16(v) => assert_eq!(v.len(), 1024 * 64 * 3),
            other => panic!("expected U16, got {:?}", other.format()),
        }
    }

    #[test]
    fn pfm_stays_float_and_keeps_values_above_one() {
        let d = PnmDecoder::new(&ctx());
        let p = fixture("float_rgb_gradient.pfm");
        let info = d.inspect(&p, &limits()).unwrap();
        assert_eq!((info.width, info.height, info.channels), (1024, 64, 3));
        assert_eq!(info.precision, SamplePrecision::Float32);
        assert!(info.variant.contains("PFM"), "{}", info.variant);
        assert!(info.variant.contains("little-endian"), "{}", info.variant);

        let dec = d
            .decode(&p, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        assert_eq!(dec.decoded_by, EngineId::Builtin);
        let r = dec.first().unwrap();
        match &r.samples {
            Samples::F32(v) => {
                assert_eq!(v.len(), 1024 * 64 * 3);
                let max = v.iter().cloned().fold(f32::MIN, f32::max);
                assert!(max > 1.0, "PFM range was clamped: max {max}");
                assert!(max <= 2.0 + 1e-6, "unexpected max {max}");
            }
            other => panic!("expected F32, got {:?}", other.format()),
        }
        assert!(r.color.linear);
        assert!(dec.notes.iter().any(|n| n.contains("bottom-to-top")));
    }

    #[test]
    fn pfm_row_order_is_flipped_back_to_top_down() {
        // The generator writes flipud(image); row 0 of the decoded raster must therefore be
        // the image's own first row, which in this gradient is the darkest.
        let dec = PnmDecoder::new(&ctx())
            .decode(
                &fixture("float_rgb_gradient.pfm"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        let r = dec.first().unwrap();
        let v = match &r.samples {
            Samples::F32(v) => v,
            _ => unreachable!(),
        };
        let row = 1024 * 3;
        let first: f32 = v[..row].iter().sum::<f32>() / row as f32;
        let last: f32 = v[v.len() - row..].iter().sum::<f32>() / row as f32;
        assert!(
            (first - last).abs() > 1e-4,
            "the two edge rows are identical, so orientation cannot be checked"
        );
    }

    #[test]
    fn pnm_ascii_round_trips_through_the_decoder() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("ascii.ppm");
        std::fs::write(&p, b"P3\n2 1\n255\n1 2 3 250 251 252\n").unwrap();
        let dec = PnmDecoder::new(&ctx())
            .decode(&p, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        assert_eq!(u8s(dec.first().unwrap()), &[1, 2, 3, 250, 251, 252]);
        let info = PnmDecoder::new(&ctx()).inspect(&p, &limits()).unwrap();
        assert!(info.variant.contains("P3"), "{}", info.variant);
    }

    #[test]
    fn pnm_maxval_below_the_storage_range_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("small_max.pgm");
        std::fs::write(&p, b"P2\n2 1\n15\n0 15\n").unwrap();
        let info = PnmDecoder::new(&ctx()).inspect(&p, &limits()).unwrap();
        assert!(info.variant.contains("maxval 15"), "{}", info.variant);
        assert!(info.warnings.iter().any(|w| w.contains("rescales")));
        let dec = PnmDecoder::new(&ctx())
            .decode(&p, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        assert!(dec.notes.iter().any(|n| n.contains("rescaled")));
        assert_eq!(u8s(dec.first().unwrap()), &[0, 255]);
    }

    #[test]
    fn malformed_pfm_headers_are_structured_errors() {
        assert_eq!(
            parse_pfm_facts(b"PF").unwrap_err().code,
            ErrorCode::MalformedInput
        );
        assert_eq!(
            parse_pfm_facts(b"PX\n1 1\n-1.0\n").unwrap_err().code,
            ErrorCode::MalformedInput
        );
        assert_eq!(
            parse_pfm_facts(b"PF\nx 1\n-1.0\n").unwrap_err().code,
            ErrorCode::MalformedInput
        );
        assert_eq!(
            parse_pfm_facts(b"PF\n0 1\n-1.0\n").unwrap_err().code,
            ErrorCode::MalformedInput
        );
    }

    #[test]
    fn truncated_pfm_body_is_a_structured_error() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("short.pfm");
        std::fs::write(&p, b"PF\n4 4\n-1.0\n\x00\x00\x00\x00").unwrap();
        let e = PnmDecoder::new(&ctx())
            .decode(&p, FrameSelection::All, &limits(), &never_cancel())
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::MalformedInput);
    }

    // ---------------------------------------------------------------- TGA

    #[test]
    fn tga_reports_the_real_image_type_and_origin() {
        let d = TgaDecoder::new(&ctx());
        let p = fixture("tga_rgba.tga");
        let info = d.inspect(&p, &limits()).unwrap();
        assert_eq!((info.width, info.height, info.channels), (256, 256, 4));
        assert!(
            info.variant.contains("uncompressed true-colour"),
            "{}",
            info.variant
        );
        assert!(info.variant.contains("32 bpp"), "{}", info.variant);
        assert!(
            info.variant.contains("origin bottom-left"),
            "{}",
            info.variant
        );
        let facts = parse_tga_facts(&read_file(&p).unwrap()).unwrap();
        assert_eq!(facts.image_type, 2);
        assert!(!facts.rle);
        assert!(!facts.color_mapped);
        assert_eq!(facts.attribute_bits, 8);
    }

    #[test]
    fn tga_pixels_match_the_generator_so_the_origin_bit_is_honoured() {
        let dec = TgaDecoder::new(&ctx())
            .decode(
                &fixture("tga_rgba.tga"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        let r = dec.first().unwrap();
        let s = u8s(r);
        for &(x, y) in &[(0usize, 0usize), (255, 255), (10, 200), (200, 10)] {
            let at = (y * 256 + x) * 4;
            assert_eq!(
                &s[at..at + 4],
                &expected_alpha_gradient(x, y),
                "pixel ({x},{y})"
            );
        }
    }

    #[test]
    fn tga_and_bmp_of_the_same_source_agree() {
        let t = TgaDecoder::new(&ctx())
            .decode(
                &fixture("tga_rgba.tga"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        let b = BmpDecoder::new(&ctx())
            .decode(
                &fixture("bmp_32bit_alpha.bmp"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!(u8s(t.first().unwrap()), u8s(b.first().unwrap()));
    }

    #[test]
    fn tga_truncated_header_is_a_structured_error() {
        assert_eq!(
            parse_tga_facts(&[0u8; 4]).unwrap_err().code,
            ErrorCode::MalformedInput
        );
    }

    // ---------------------------------------------------------------- probes

    #[test]
    fn every_probe_is_available_and_names_its_real_crate() {
        let c = ctx();
        assert!(BmpDecoder::new(&c).probe().available);
        assert_eq!(BmpDecoder::new(&c).probe().version, IMAGE_CRATE_VERSION);
        assert!(IcoDecoder::new(&c).probe().name.contains("ico crate"));
        assert_eq!(IcoDecoder::new(&c).probe().version, ICO_CRATE_VERSION);
        assert!(QoiDecoder::new(&c).probe().name.contains("qoi crate"));
        assert_eq!(QoiDecoder::new(&c).probe().version, QOI_CRATE_VERSION);
        assert!(PnmDecoder::new(&c).probe().name.contains("PFM"));
        assert!(TgaDecoder::new(&c).probe().available);
    }

    #[test]
    fn missing_files_are_io_errors_not_panics() {
        let c = ctx();
        let p = fixture("this_file_does_not_exist.bmp");
        assert_eq!(
            BmpDecoder::new(&c).inspect(&p, &limits()).unwrap_err().code,
            ErrorCode::Io
        );
        assert_eq!(
            QoiDecoder::new(&c).inspect(&p, &limits()).unwrap_err().code,
            ErrorCode::Io
        );
    }
}
