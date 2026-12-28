//! TIFF decoding through libvips `tiffload` ([`EngineId::Libvips`]), with a small
//! read-only IFD reader for the facts libvips does not expose.
//!
//! # Multi-page is not optional
//!
//! A TIFF is a *sequence of IFDs*. This adapter reads `n-pages`, describes **every** page
//! in [`do_types::inspect::ImageInfo::frames`], and decodes every selected page. It never
//! returns page 0 as if it were the file: [`FrameSelection::All`] yields all pages, and a
//! selection outside the real page count is [`ErrorCode::ParameterOutOfRange`].
//!
//! Pages are pulled as a libvips "toilet roll" (`n=-1`, all pages stacked vertically) and
//! split with [`crate::vips_util::split_pages`] / [`crate::vips_util::extract_page`] when
//! every page shares one geometry — which is what `page-height` requires. A TIFF whose
//! pages differ in size cannot be a toilet roll, so those files fall back to one
//! `page=i,n=1` load per page. Both routes are reported in [`Decoded::notes`].
//!
//! # Precision
//!
//! Samples keep the source's precision tag: `bits-per-sample` from `tiffload` gives 1, 2,
//! 4, 8, 16 or 32, and that becomes [`do_raster::Raster::source_precision`] even though
//! libvips expands sub-byte data into `uchar` and float data into `float`. 32-bit *integer*
//! TIFF loads as libvips `uint`, which this crate's sample model does not carry, so it is
//! refused with [`ErrorCode::UnsupportedVariant`] rather than silently narrowed.
//!
//! # What the IFD reader adds
//!
//! libvips reports neither the compression scheme nor the photometric interpretation, and
//! both belong in the variant string. They are read directly out of the TIFF directory
//! here (classic and BigTIFF, both byte orders), together with per-page geometry, so a
//! multi-page file with differently sized pages is described correctly before anything is
//! decoded.

use crate::api::{check_cancel, Decoded, Decoder, FrameSelection, MetadataBlobs};
use crate::context::CodecContext;
use crate::decode_avif::{file_digest_and_size, require_magic};
use crate::decode_png::icc_summary;
use crate::limits;
use crate::pixels;
use crate::vips_util;
use do_raster::{Raster, RasterSequence};
use do_types::capability::{EngineInfo, EngineKind, MetadataKind, ResourceLimits, SamplePrecision};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::inspect::{AlphaMode, FrameInfo, ImageInfo, MetadataBlock};
use do_vips::ffi::BandFormat;
use do_vips::Image;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// SPDX licence of libvips as bundled.
pub const LIBVIPS_LICENSE: &str = "LGPL-2.1-or-later";

/// TIFF decoder adapter.
#[derive(Debug, Clone)]
pub struct TiffDecoder {
    ctx: CodecContext,
}

impl TiffDecoder {
    /// Build against an explicit context.
    pub fn new(ctx: CodecContext) -> Self {
        Self { ctx }
    }
    /// Build against the discovered native bundle.
    pub fn discover() -> Self {
        Self::new(CodecContext::discover_or_empty())
    }
    /// The context this adapter uses.
    pub fn context(&self) -> &CodecContext {
        &self.ctx
    }
}

impl Default for TiffDecoder {
    fn default() -> Self {
        Self::discover()
    }
}

// ---------------------------------------------------------------------------------------
// Minimal read-only TIFF directory reader
// ---------------------------------------------------------------------------------------

/// TIFF tag numbers this module reads.
mod tag {
    /// ImageWidth.
    pub const WIDTH: u16 = 256;
    /// ImageLength.
    pub const HEIGHT: u16 = 257;
    /// BitsPerSample.
    pub const BITS_PER_SAMPLE: u16 = 258;
    /// Compression.
    pub const COMPRESSION: u16 = 259;
    /// PhotometricInterpretation.
    pub const PHOTOMETRIC: u16 = 262;
    /// Orientation.
    pub const ORIENTATION: u16 = 274;
    /// SamplesPerPixel.
    pub const SAMPLES_PER_PIXEL: u16 = 277;
    /// PlanarConfiguration.
    pub const PLANAR: u16 = 284;
    /// Predictor.
    pub const PREDICTOR: u16 = 317;
    /// TileWidth (its presence means the page is tiled).
    pub const TILE_WIDTH: u16 = 322;
    /// SampleFormat.
    pub const SAMPLE_FORMAT: u16 = 339;
}

/// One TIFF directory (page), reduced to the fields this crate reports.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TiffDirectory {
    /// ImageWidth.
    pub width: u32,
    /// ImageLength.
    pub height: u32,
    /// BitsPerSample, one entry per sample.
    pub bits_per_sample: Vec<u16>,
    /// SamplesPerPixel (default 1).
    pub samples_per_pixel: u16,
    /// SampleFormat (1 = unsigned, 2 = signed, 3 = IEEE float).
    pub sample_format: Vec<u16>,
    /// Compression tag value.
    pub compression: u16,
    /// PhotometricInterpretation tag value.
    pub photometric: u16,
    /// Predictor tag value (1 = none, 2 = horizontal, 3 = float).
    pub predictor: u16,
    /// PlanarConfiguration (1 = chunky, 2 = planar).
    pub planar: u16,
    /// True when the page stores tiles rather than strips.
    pub tiled: bool,
    /// Orientation tag value (1–8), defaulted to 1 as the TIFF specification does.
    pub orientation: u16,
    /// `Some` only when the page really carries tag 274.
    ///
    /// `orientation` above defaults to 1 so the layout logic has a value to work with, but
    /// "the file states nothing" and "the file states 1" are different facts and the
    /// metadata inspector shows which. libvips cannot tell them apart either — its
    /// `orientation` field comes back as 1 for an untagged page — so
    /// [`ImageInfo::orientation`] is filled from this instead.
    pub orientation_tagged: Option<u16>,
}

impl TiffDirectory {
    /// Bits of the first sample, defaulting to 1 as the TIFF specification does.
    pub fn bits(&self) -> u16 {
        *self.bits_per_sample.first().unwrap_or(&1)
    }

    /// True when the samples are IEEE floats.
    pub fn is_float(&self) -> bool {
        self.sample_format.first().copied() == Some(3)
    }

    /// Human name of the compression scheme.
    pub fn compression_name(&self) -> &'static str {
        match self.compression {
            1 => "uncompressed",
            2 => "CCITT modified Huffman",
            3 => "CCITT Group 3 fax",
            4 => "CCITT Group 4 fax",
            5 => "LZW",
            6 => "old-style JPEG",
            7 => "JPEG",
            8 => "Adobe Deflate",
            9 => "JBIG T.85",
            10 => "JBIG T.43",
            32773 => "PackBits",
            32946 => "Deflate",
            34712 => "JPEG 2000",
            34887 => "LERC",
            34925 => "LZMA",
            50000 => "ZSTD",
            50001 => "WebP",
            50002 => "JPEG XL",
            _ => "unknown compression",
        }
    }

    /// Human name of the photometric interpretation.
    pub fn photometric_name(&self) -> &'static str {
        match self.photometric {
            0 => "min-is-white",
            1 => "min-is-black",
            2 => "RGB",
            3 => "palette",
            4 => "transparency mask",
            5 => "CMYK (separated)",
            6 => "YCbCr",
            8 => "CIE L*a*b*",
            9 => "ICC L*a*b*",
            10 => "ITU L*a*b*",
            32844 => "LogL",
            32845 => "LogLuv",
            _ => "unknown photometric interpretation",
        }
    }

    /// True when this page uses a lossy compression scheme.
    pub fn is_lossy(&self) -> bool {
        matches!(self.compression, 6 | 7 | 34712 | 50001)
    }
}

struct TiffReader {
    file: File,
    big_endian: bool,
    bigtiff: bool,
}

impl TiffReader {
    fn open(path: &Path) -> DoResult<Self> {
        let mut file = File::open(path)
            .map_err(|e| DoError::io(format!("could not open {}: {e}", path.display())))?;
        let mut head = [0u8; 16];
        file.read_exact(&mut head[..8]).map_err(|e| {
            DoError::new(ErrorCode::MalformedInput, "TIFF header is truncated")
                .with_detail(e.to_string())
        })?;
        let big_endian = match &head[..2] {
            b"II" => false,
            b"MM" => true,
            _ => {
                return Err(DoError::new(
                    ErrorCode::MalformedInput,
                    "TIFF byte-order mark is neither 'II' nor 'MM'",
                ))
            }
        };
        let magic = if big_endian {
            u16::from_be_bytes([head[2], head[3]])
        } else {
            u16::from_le_bytes([head[2], head[3]])
        };
        let bigtiff = match magic {
            42 => false,
            43 => true,
            other => {
                return Err(DoError::new(
                    ErrorCode::MalformedInput,
                    format!("TIFF magic number {other} is neither 42 nor 43 (BigTIFF)"),
                ))
            }
        };
        Ok(Self {
            file,
            big_endian,
            bigtiff,
        })
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> DoResult<()> {
        self.file
            .seek(SeekFrom::Start(offset))
            .map_err(|e| DoError::io(e.to_string()))?;
        self.file.read_exact(buf).map_err(|_| {
            DoError::new(
                ErrorCode::MalformedInput,
                format!("TIFF directory points past the end of the file (offset {offset})"),
            )
        })
    }

    fn u16(&self, b: &[u8]) -> u16 {
        let a = [b[0], b[1]];
        if self.big_endian {
            u16::from_be_bytes(a)
        } else {
            u16::from_le_bytes(a)
        }
    }
    fn u32(&self, b: &[u8]) -> u32 {
        let a = [b[0], b[1], b[2], b[3]];
        if self.big_endian {
            u32::from_be_bytes(a)
        } else {
            u32::from_le_bytes(a)
        }
    }
    fn u64(&self, b: &[u8]) -> u64 {
        let mut a = [0u8; 8];
        a.copy_from_slice(&b[..8]);
        if self.big_endian {
            u64::from_be_bytes(a)
        } else {
            u64::from_le_bytes(a)
        }
    }

    fn first_ifd(&mut self) -> DoResult<u64> {
        if self.bigtiff {
            let mut b = [0u8; 8];
            self.read_at(8, &mut b)?;
            Ok(self.u64(&b))
        } else {
            let mut b = [0u8; 4];
            self.read_at(4, &mut b)?;
            Ok(self.u32(&b) as u64)
        }
    }
}

fn type_size(t: u16) -> u64 {
    match t {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 => 4,
        5 | 10 | 12 | 16 | 17 | 18 => 8,
        _ => 0,
    }
}

/// Read every image file directory in a TIFF.
///
/// Stops at `max_pages` and refuses a directory chain that loops back on itself, so a
/// hostile file cannot make this run forever. Only the tags in [`tag`] are decoded; the
/// rest of each entry is skipped without being interpreted.
pub fn read_directories(path: &Path, max_pages: u32) -> DoResult<Vec<TiffDirectory>> {
    let mut r = TiffReader::open(path)?;
    let entry_size: u64 = if r.bigtiff { 20 } else { 12 };
    let inline: u64 = if r.bigtiff { 8 } else { 4 };
    let mut next = r.first_ifd()?;
    let mut seen: Vec<u64> = Vec::new();
    let mut out = Vec::new();

    while next != 0 {
        if seen.contains(&next) {
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                "TIFF directory chain loops back on itself",
            ));
        }
        seen.push(next);
        if out.len() as u64 >= max_pages as u64 {
            return Err(DoError::new(
                ErrorCode::LimitExceeded,
                format!("TIFF has more than the {max_pages} pages this limit allows"),
            )
            .with_suggestion("Raise the frame limit in Settings › Limits"));
        }

        let count = if r.bigtiff {
            let mut b = [0u8; 8];
            r.read_at(next, &mut b)?;
            r.u64(&b)
        } else {
            let mut b = [0u8; 2];
            r.read_at(next, &mut b)?;
            r.u16(&b) as u64
        };
        if count > 65_535 {
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                format!("TIFF directory declares {count} entries"),
            ));
        }
        let header = if r.bigtiff { 8u64 } else { 2u64 };
        let mut dir = TiffDirectory {
            samples_per_pixel: 1,
            compression: 1,
            photometric: u16::MAX,
            predictor: 1,
            planar: 1,
            orientation: 1,
            ..Default::default()
        };

        let mut entry = vec![0u8; entry_size as usize];
        for i in 0..count {
            let at = next + header + i * entry_size;
            r.read_at(at, &mut entry)?;
            let tag_id = r.u16(&entry[0..2]);
            let ty = r.u16(&entry[2..4]);
            let n = if r.bigtiff {
                r.u64(&entry[4..12])
            } else {
                r.u32(&entry[4..8]) as u64
            };
            let value_pos = at + if r.bigtiff { 12 } else { 8 };
            let ts = type_size(ty);
            if ts == 0 {
                continue;
            }

            let want = matches!(
                tag_id,
                tag::WIDTH
                    | tag::HEIGHT
                    | tag::BITS_PER_SAMPLE
                    | tag::COMPRESSION
                    | tag::PHOTOMETRIC
                    | tag::ORIENTATION
                    | tag::SAMPLES_PER_PIXEL
                    | tag::PLANAR
                    | tag::PREDICTOR
                    | tag::TILE_WIDTH
                    | tag::SAMPLE_FORMAT
            );
            if !want {
                continue;
            }

            // Read at most 8 values: every tag here is a scalar or a short per-sample list.
            let take = n.min(8);
            let total = ts.saturating_mul(n);
            let base = if total <= inline {
                value_pos
            } else if r.bigtiff {
                r.u64(&entry[12..20])
            } else {
                r.u32(&entry[8..12]) as u64
            };
            let mut values: Vec<u64> = Vec::with_capacity(take as usize);
            let mut buf = vec![0u8; (ts * take) as usize];
            if !buf.is_empty() {
                r.read_at(base, &mut buf)?;
                for k in 0..take as usize {
                    let s = &buf[k * ts as usize..];
                    values.push(match ts {
                        1 => s[0] as u64,
                        2 => r.u16(s) as u64,
                        4 => r.u32(s) as u64,
                        _ => r.u64(s),
                    });
                }
            }
            let first = values.first().copied().unwrap_or(0);
            match tag_id {
                tag::WIDTH => dir.width = first as u32,
                tag::HEIGHT => dir.height = first as u32,
                tag::BITS_PER_SAMPLE => {
                    dir.bits_per_sample = values.iter().map(|&v| v as u16).collect()
                }
                tag::COMPRESSION => dir.compression = first as u16,
                tag::PHOTOMETRIC => dir.photometric = first as u16,
                tag::ORIENTATION => {
                    dir.orientation = first as u16;
                    dir.orientation_tagged = Some(first as u16);
                }
                tag::SAMPLES_PER_PIXEL => dir.samples_per_pixel = first as u16,
                tag::PLANAR => dir.planar = first as u16,
                tag::PREDICTOR => dir.predictor = first as u16,
                tag::TILE_WIDTH => dir.tiled = true,
                tag::SAMPLE_FORMAT => {
                    dir.sample_format = values.iter().map(|&v| v as u16).collect()
                }
                _ => {}
            }
        }
        if dir.bits_per_sample.is_empty() {
            dir.bits_per_sample = vec![1];
        }
        out.push(dir);

        let link_at = next + header + count * entry_size;
        next = if r.bigtiff {
            let mut b = [0u8; 8];
            r.read_at(link_at, &mut b)?;
            r.u64(&b)
        } else {
            let mut b = [0u8; 4];
            r.read_at(link_at, &mut b)?;
            r.u32(&b) as u64
        };
    }

    if out.is_empty() {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            "TIFF contains no image file directory",
        ));
    }
    Ok(out)
}

/// Variant string describing the whole file.
pub fn variant_of(dirs: &[TiffDirectory]) -> String {
    let d = &dirs[0];
    let bits: Vec<String> = d.bits_per_sample.iter().map(|b| b.to_string()).collect();
    let mut s = format!(
        "TIFF {} {}-bit{}, {} channel(s), {} photometric",
        d.compression_name(),
        bits.join("/"),
        if d.is_float() { " float" } else { "" },
        d.samples_per_pixel,
        d.photometric_name()
    );
    if d.tiled {
        s.push_str(", tiled");
    }
    if d.planar == 2 {
        s.push_str(", planar");
    }
    if d.predictor == 2 {
        s.push_str(", horizontal predictor");
    } else if d.predictor == 3 {
        s.push_str(", floating-point predictor");
    }
    s.push_str(&format!(
        ", {} page{}",
        dirs.len(),
        if dirs.len() == 1 { "" } else { "s" }
    ));
    if dirs.len() > 1
        && dirs
            .iter()
            .any(|p| p.width != d.width || p.height != d.height)
    {
        s.push_str(" of differing sizes");
    }
    if d.is_lossy() {
        s.push_str(" (lossy compression)");
    }
    s
}

/// Sample precision for a directory, honouring float and sub-byte storage.
pub fn precision_of(d: &TiffDirectory) -> SamplePrecision {
    if d.is_float() {
        return match d.bits() {
            16 => SamplePrecision::Float16,
            _ => SamplePrecision::Float32,
        };
    }
    pixels::precision_for_bits(d.bits() as u8)
}

impl TiffDecoder {
    fn load(&self, path: &Path, options: &str) -> DoResult<Image> {
        let vips = self.ctx.vips()?;
        vips.image_from_file(path, options)
    }

    fn describe(&self, path: &Path, dirs: &[TiffDirectory], img: &Image) -> DoResult<ImageInfo> {
        let (digest, size) = file_digest_and_size(path)?;
        let d = &dirs[0];
        let bands = img.bands().clamp(1, 4) as u8;
        let model = vips_util::model_of(img.interpretation(), img.bands(), img.has_alpha())?;
        let blobs = vips_util::metadata_of(img);
        let mut metadata = Vec::new();
        for (kind, b) in [
            (MetadataKind::Icc, blobs.icc.as_ref()),
            (MetadataKind::Exif, blobs.exif.as_ref()),
            (MetadataKind::Xmp, blobs.xmp.as_ref()),
            (MetadataKind::Iptc, blobs.iptc.as_ref()),
        ] {
            if let Some(v) = b {
                metadata.push(MetadataBlock {
                    kind,
                    bytes: v.len() as u32,
                    preview: Vec::new(),
                });
            }
        }

        let mut warnings = Vec::new();
        if d.planar == 2 {
            warnings.push(
                "the file stores planar (separate-plane) samples; libvips interleaves them \
                 on load"
                    .to_string(),
            );
        }
        if d.is_lossy() {
            warnings.push(format!(
                "the samples were stored with {}, which is a lossy scheme — re-saving them \
                 losslessly cannot recover what was discarded",
                d.compression_name()
            ));
        }
        if img.format() == BandFormat::UInt || img.format() == BandFormat::Int {
            warnings.push(
                "32-bit integer samples are reported but not decodable by this build".to_string(),
            );
        }

        Ok(ImageInfo {
            format: Format::Tiff,
            variant: variant_of(dirs),
            inspected_by: EngineId::Libvips,
            width: d.width,
            height: d.height,
            // From the file's own IFD, not from libvips: `tiffload` reports `orientation:
            // 1` for a page that carries no tag 274 at all, which would turn "not tagged"
            // into a claim the file never made.
            orientation: d
                .orientation_tagged
                .and_then(|v| u8::try_from(v).ok())
                .map(do_types::geometry::Orientation)
                .filter(|o| o.is_valid()),
            density: vips_util::density_of(img),
            pixel_model: model,
            channels: bands,
            precision: precision_of(d),
            alpha: if img.has_alpha() {
                AlphaMode::Straight
            } else {
                AlphaMode::None
            },
            // The profile is reported here as well as in `metadata`: listing an ICC
            // block and then saying `icc: None` would leave the colour layer unable to
            // tell "no profile" from "a profile we did not describe".
            icc: blobs.icc.as_deref().map(icc_summary),
            cicp: None,
            chroma: None,
            progressive: false,
            frames: dirs
                .iter()
                .enumerate()
                .map(|(i, p)| FrameInfo {
                    index: i as u32,
                    width: p.width,
                    height: p.height,
                    x: 0,
                    y: 0,
                    duration_ms: None,
                    disposal: None,
                    blend: None,
                })
                .collect(),
            // TIFF pages are independent images, not timed frames.
            is_animation: false,
            loop_count: None,
            layers: None,
            hdr_signaled: false,
            file_size: size,
            file_digest: digest,
            metadata,
            jxl_reconstruction_eligible: false,
            warnings,
        })
    }
}

impl Decoder for TiffDecoder {
    fn probe(&self) -> EngineInfo {
        match self.ctx.vips() {
            Ok(v) if v.has_operation("tiffload") => EngineInfo {
                id: EngineId::Libvips,
                name: "libvips (tiffload)".into(),
                version: v.version_string(),
                kind: EngineKind::InProcess,
                license: LIBVIPS_LICENSE.into(),
                available: true,
                unavailable_reason: None,
                path: Some(v.library_path().display().to_string()),
            },
            Ok(v) => EngineInfo {
                id: EngineId::Libvips,
                name: "libvips (tiffload)".into(),
                version: v.version_string(),
                kind: EngineKind::InProcess,
                license: LIBVIPS_LICENSE.into(),
                available: false,
                unavailable_reason: Some(
                    "this libvips build has no 'tiffload' operation".to_string(),
                ),
                path: Some(v.library_path().display().to_string()),
            },
            Err(e) => EngineInfo {
                id: EngineId::Libvips,
                name: "libvips (tiffload)".into(),
                version: String::new(),
                kind: EngineKind::InProcess,
                license: LIBVIPS_LICENSE.into(),
                available: false,
                unavailable_reason: Some(format!(
                    "libvips could not be loaded from {}: {}",
                    self.ctx.native_bin_dir.display(),
                    e.message
                )),
                path: None,
            },
        }
    }

    fn inspect(&self, path: &Path, limits: &ResourceLimits) -> DoResult<ImageInfo> {
        require_magic(path, Format::Tiff)?;
        let dirs = read_directories(path, limits.max_frames.saturating_add(1))?;
        limits::check_frames(dirs.len() as u64, limits)?;
        for d in &dirs {
            limits::check_dimensions(d.width as u64, d.height as u64, limits)?;
        }
        let img = self.load(path, "page=0,n=1")?;
        let info = self.describe(path, &dirs, &img)?;
        for m in &info.metadata {
            limits::check_metadata_bytes(m.bytes as u64, limits, "TIFF metadata block")?;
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
        require_magic(path, Format::Tiff)?;
        check_cancel(cancel)?;
        let dirs = read_directories(path, limits.max_frames.saturating_add(1))?;
        limits::check_frames(dirs.len() as u64, limits)?;
        let count = dirs.len() as u32;
        let (start, end) = frame.resolve(count)?;

        let d = &dirs[0];
        let bytes_per_sample = match precision_of(d) {
            SamplePrecision::Float32 | SamplePrecision::Int32 => 4,
            SamplePrecision::Int16
            | SamplePrecision::Int10
            | SamplePrecision::Int12
            | SamplePrecision::Float16 => 2,
            _ => 1,
        };
        for p in &dirs[start as usize..end as usize] {
            limits::check_still(
                p.width as u64,
                p.height as u64,
                p.samples_per_pixel.max(1) as u64,
                bytes_per_sample,
                limits,
            )?;
        }
        limits::check_samples(
            d.width as u64,
            d.height as u64,
            d.samples_per_pixel.max(1) as u64,
            (end - start) as u64,
            limits,
        )?;

        let uniform = dirs
            .iter()
            .all(|p| p.width == d.width && p.height == d.height);
        let mut notes = Vec::new();
        let mut frames: Vec<Raster> = Vec::new();
        let mut metadata = MetadataBlobs::default();
        let mut first_img: Option<Image> = None;

        if uniform && end - start > 1 {
            // One load of the whole toilet roll, then one extract per selected page.
            let roll = self.load(path, "n=-1")?;
            let page_height = if roll.page_height() > 0 {
                roll.page_height()
            } else {
                roll.height() / count.max(1) as i32
            };
            let pages = vips_util::split_pages(&roll, page_height)?;
            if pages.len() as u32 != count {
                return Err(DoError::internal(format!(
                    "libvips produced {} pages for a {count}-page TIFF",
                    pages.len()
                )));
            }
            metadata = vips_util::metadata_of(&roll);
            for (i, page) in pages.into_iter().enumerate() {
                if (i as u32) < start || (i as u32) >= end {
                    continue;
                }
                check_cancel(cancel)?;
                frames.push(self.page_to_raster(&page, &dirs[i])?);
                if first_img.is_none() {
                    first_img = Some(page);
                }
            }
            notes.push(format!(
                "decoded pages {start}..{end} of {count} through libvips' page-height \
                 (toilet-roll) representation"
            ));
        } else {
            if !uniform {
                notes.push(
                    "the pages of this TIFF do not share one geometry, so each was loaded \
                     on its own instead of as a page-height stack"
                        .to_string(),
                );
            }
            for i in start..end {
                check_cancel(cancel)?;
                let img = self.load(path, &format!("page={i},n=1"))?;
                if metadata.is_empty() {
                    metadata = vips_util::metadata_of(&img);
                }
                frames.push(self.page_to_raster(&img, &dirs[i as usize])?);
                if first_img.is_none() {
                    first_img = Some(img);
                }
            }
            if count > 1 {
                notes.push(format!("decoded pages {start}..{end} of {count}"));
            }
        }

        let describe_img = match first_img {
            Some(i) => i,
            None => self.load(path, "page=0,n=1")?,
        };
        let info = self.describe(path, &dirs, &describe_img)?;
        if d.is_lossy() {
            notes.push(format!(
                "the source pages are compressed with {}, a lossy scheme",
                d.compression_name()
            ));
        }
        if dirs[0].orientation > 1 {
            notes.push(format!(
                "EXIF orientation {} is reported, not applied to the samples",
                dirs[0].orientation
            ));
        }

        Ok(Decoded {
            sequence: RasterSequence {
                canvas_width: d.width,
                canvas_height: d.height,
                frames,
                is_animation: false,
                loop_count: 0,
            },
            info,
            metadata,
            decoded_by: EngineId::Libvips,
            source_jpeg: None,
            notes,
        })
    }
}

impl TiffDecoder {
    fn page_to_raster(&self, img: &Image, d: &TiffDirectory) -> DoResult<Raster> {
        if matches!(img.format(), BandFormat::UInt | BandFormat::Int) {
            return Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                format!(
                    "TIFF pages with {}-bit integer samples are not decodable by this build",
                    d.bits()
                ),
            )
            .with_suggestion(
                "Convert the file to 16-bit or floating-point samples with a TIFF tool first",
            ));
        }
        // libvips expands 1/2/4-bit data into `uchar`; the *source* precision tag is kept
        // so nothing downstream mistakes a bilevel scan for an 8-bit image.
        let nominal = precision_of(d);
        vips_util::image_to_raster(img, Some(nominal))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::capability::PixelModel;
    use std::path::PathBuf;

    fn fixtures() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/generated")
            .canonicalize()
            .expect("fixtures directory")
    }

    fn have_vips() -> bool {
        CodecContext::discover_or_empty()
            .vips_opt()
            .map(|v| v.has_operation("tiffload"))
            .unwrap_or(false)
    }

    fn dec() -> TiffDecoder {
        TiffDecoder::discover()
    }

    /// An untagged TIFF states no orientation, and none is invented.
    ///
    /// TIFF's `Orientation` (tag 274) defaults to 1 when absent, and the directory parser
    /// in this module carries that default so the rest of it can reason about layout — but
    /// `ImageInfo::orientation` must stay `None`, because "the file says nothing" and "the
    /// file says 1" are different facts and the metadata inspector shows which. The value
    /// comes from libvips' own `orientation` field, which is unset for an untagged file.
    #[test]
    fn an_untagged_tiff_reports_no_orientation() {
        if !have_vips() {
            eprintln!("skipped: libvips not present");
            return;
        }
        let f = fixtures().join("multipage_3pages.tif");
        let info = dec().inspect(&f, &ResourceLimits::default()).unwrap();
        assert_eq!(
            info.orientation, None,
            "multipage_3pages.tif carries no Orientation tag"
        );
        assert_eq!((info.width, info.height), (300, 200));
        assert_eq!(info.frames.len(), 3);
    }

    #[test]
    fn probe_reports_libvips_or_says_why_not() {
        // libvips is a *process-wide* singleton: `Vips::load` returns the already-loaded
        // instance whatever directory it is handed, so a bogus bundle path cannot make
        // the probe report "unavailable" once any other adapter in this process has
        // loaded it. The invariant that actually holds — and the one the capability
        // registry depends on — is that `available` tracks the process's real libvips.
        let p = TiffDecoder::new(CodecContext::new("Z:/no/such/dir")).probe();
        assert_eq!(p.id, EngineId::Libvips);
        match do_vips::Vips::get() {
            Some(v) => {
                assert!(p.available, "libvips is loaded but the probe denies it");
                assert_eq!(p.version, v.version_string());
                assert!(p.path.is_some());
                assert!(p.unavailable_reason.is_none());
            }
            None => {
                assert!(!p.available);
                assert!(p.unavailable_reason.unwrap().contains("libvips"));
            }
        }
    }

    #[test]
    fn the_directory_reader_finds_compression_and_photometric() {
        let dirs = read_directories(&fixtures().join("rgb16_deflate.tif"), 1000).unwrap();
        assert_eq!(dirs.len(), 1);
        let d = &dirs[0];
        assert_eq!((d.width, d.height), (1024, 64));
        assert_eq!(d.bits_per_sample, vec![16, 16, 16]);
        assert_eq!(d.samples_per_pixel, 3);
        assert_eq!(d.photometric, 2);
        assert_eq!(d.photometric_name(), "RGB");
        assert!(
            matches!(d.compression, 8 | 32946),
            "expected a Deflate variant, got {}",
            d.compression
        );
        assert!(d.compression_name().contains("Deflate"));
        assert!(!d.is_lossy());

        let dirs = read_directories(&fixtures().join("cmyk_photo.tif"), 1000).unwrap();
        assert_eq!(dirs[0].photometric, 5);
        assert_eq!(dirs[0].samples_per_pixel, 4);

        // The corpus fixture deliberately gives each page a *different* size
        // (fixtures/manifest.json: 300x200, 200x300, 128x128), which is what makes the
        // per-page load fallback reachable — a toilet roll needs one geometry.
        let dirs = read_directories(&fixtures().join("multipage_3pages.tif"), 1000).unwrap();
        assert_eq!(dirs.len(), 3);
        let sizes: Vec<(u32, u32)> = dirs.iter().map(|d| (d.width, d.height)).collect();
        assert_eq!(sizes, vec![(300, 200), (200, 300), (128, 128)]);
    }

    #[test]
    fn an_embedded_icc_profile_is_summarised_not_merely_counted() {
        if !have_vips() {
            eprintln!("skipped: libvips not present");
            return;
        }
        // No corpus TIFF carries an ICC profile, so one is written here with this crate's
        // own TIFF encoder (whose `attach_metadata` path is covered by its own tests) and
        // read back. A round trip through two independent halves of the same crate is the
        // strongest statement available without a fixture.
        use crate::api::{EncodeInput, Encoder, MetadataBlobs};
        use do_types::capability::MetadataKind;

        let profile = std::fs::read(fixtures().join("srgb_tagged.png")).unwrap();
        let (header, frames) = crate::png_io::decode_frames(
            &profile,
            &ResourceLimits::default(),
            &crate::api::never_cancel(),
        )
        .unwrap();
        let raster = crate::png_io::frame_to_raster(&header, &frames[0]).unwrap();
        let icc = raster
            .color
            .icc
            .clone()
            .expect("srgb_tagged.png must carry an ICC profile");

        let blobs = MetadataBlobs {
            icc: Some(icc.clone()),
            ..Default::default()
        };
        let seq = crate::pixels::single(raster);
        let out = crate::encode_tiff::TiffEncoder::discover()
            .encode(
                &EncodeInput::new(&seq, &blobs),
                &do_types::params::EncodeParams::Tiff(Default::default()),
                &crate::api::never_cancel(),
            )
            .unwrap();
        assert!(
            out.embedded.contains(&MetadataKind::Icc),
            "the encoder did not report writing the profile: {:?}",
            out.not_embedded
        );

        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("tagged.tif");
        std::fs::write(&f, &out.bytes).unwrap();
        let info = dec().inspect(&f, &ResourceLimits::default()).unwrap();
        let summary = info
            .icc
            .expect("an embedded ICC profile must be summarised, not left as None");
        assert_eq!(summary.bytes as usize, icc.len());
        assert_eq!(summary.digest, crate::digest_hex(&icc));
        assert!(
            info.metadata
                .iter()
                .any(|m| m.kind == MetadataKind::Icc && m.bytes as usize == icc.len()),
            "the metadata list and the summary must agree"
        );
    }

    #[test]
    fn a_page_limit_and_a_bad_header_are_structured_errors() {
        let e = read_directories(&fixtures().join("multipage_3pages.tif"), 2).unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded);
        let e = read_directories(&fixtures().join("noise_rgb_512.png"), 10).unwrap_err();
        assert_eq!(e.code, ErrorCode::MalformedInput);
    }

    #[test]
    fn inspect_reports_every_page_and_the_compression_scheme() {
        if !have_vips() {
            eprintln!("skipped: libvips not present");
            return;
        }
        let i = dec()
            .inspect(
                &fixtures().join("multipage_3pages.tif"),
                &ResourceLimits::default(),
            )
            .unwrap();
        assert_eq!(i.format, Format::Tiff);
        assert_eq!(i.inspected_by, EngineId::Libvips);
        assert_eq!(i.frames.len(), 3, "every page must be described");
        assert!(!i.is_animation, "TIFF pages are not timed frames");
        assert!(i.variant.contains("3 pages"), "{}", i.variant);
        assert!(i.variant.contains("photometric"), "{}", i.variant);
        assert!(i.file_digest.len() == 64 && i.file_size > 0);
    }

    #[test]
    fn every_page_is_decoded_and_page_two_is_really_page_two() {
        if !have_vips() {
            eprintln!("skipped: libvips not present");
            return;
        }
        let f = fixtures().join("multipage_3pages.tif");
        let d = dec();
        let all = d
            .decode(&f, FrameSelection::All, &ResourceLimits::default(), &|| {
                false
            })
            .unwrap();
        assert_eq!(all.sequence.frames.len(), 3, "no page may be dropped");
        assert_eq!(
            all.clone().into_single().unwrap_err().code,
            ErrorCode::IncompatibleParameters
        );
        // The three pages differ in geometry as well as content, so a sample-by-sample
        // comparison between them is not even defined — asserting the sizes is the
        // stronger statement that no page was substituted for another.
        let sizes: Vec<(u32, u32)> = all
            .sequence
            .frames
            .iter()
            .map(|f| (f.width, f.height))
            .collect();
        assert_eq!(
            sizes,
            vec![(300, 200), (200, 300), (128, 128)],
            "the pages came back in the wrong order, or one was substituted"
        );
        assert_eq!(
            all.sequence.frames[0]
                .compare_exact(&all.sequence.frames[1])
                .unwrap_err()
                .code,
            ErrorCode::VerificationFailed,
            "pages of different sizes cannot be compared sample-wise"
        );

        let one = d
            .decode(
                &f,
                FrameSelection::Index(1),
                &ResourceLimits::default(),
                &|| false,
            )
            .unwrap();
        assert_eq!(one.sequence.frames.len(), 1);
        assert_eq!(
            one.sequence.frames[0]
                .compare_exact(&all.sequence.frames[1])
                .unwrap(),
            (0, 0.0),
            "index 1 must return the second page, byte for byte"
        );

        let range = d
            .decode(
                &f,
                FrameSelection::Range { start: 1, end: 3 },
                &ResourceLimits::default(),
                &|| false,
            )
            .unwrap();
        assert_eq!(range.sequence.frames.len(), 2);
        assert_eq!(
            range.sequence.frames[0]
                .compare_exact(&all.sequence.frames[1])
                .unwrap(),
            (0, 0.0)
        );

        assert_eq!(
            d.decode(
                &f,
                FrameSelection::Index(3),
                &ResourceLimits::default(),
                &|| false
            )
            .unwrap_err()
            .code,
            ErrorCode::ParameterOutOfRange
        );
    }

    #[test]
    fn sixteen_bit_and_float_precision_survive() {
        if !have_vips() {
            eprintln!("skipped: libvips not present");
            return;
        }
        let d = dec();
        for (name, channels) in [("rgb16_deflate.tif", 3u8), ("gray16_ramp.tif", 1)] {
            let out = d
                .decode(
                    &fixtures().join(name),
                    FrameSelection::All,
                    &ResourceLimits::default(),
                    &|| false,
                )
                .unwrap();
            let r = out.first().unwrap();
            assert_eq!(r.channels, channels, "{name}");
            assert_eq!(r.source_precision, SamplePrecision::Int16, "{name}");
            match &r.samples {
                do_raster::Samples::U16(v) => assert!(v.iter().any(|&s| s > 255), "{name}"),
                other => panic!("{name}: expected 16-bit samples, got {:?}", other.format()),
            }
        }
    }

    #[test]
    fn cmyk_stays_four_channel() {
        if !have_vips() {
            eprintln!("skipped: libvips not present");
            return;
        }
        let out = dec()
            .decode(
                &fixtures().join("cmyk_photo.tif"),
                FrameSelection::All,
                &ResourceLimits::default(),
                &|| false,
            )
            .unwrap();
        let r = out.first().unwrap();
        assert_eq!(r.channels, 4);
        assert_eq!(r.model, PixelModel::Cmyk);
        assert_eq!(
            r.alpha,
            AlphaMode::None,
            "CMYK's fourth channel is K, not alpha"
        );
        assert!(out.info.variant.contains("CMYK"), "{}", out.info.variant);
    }

    #[test]
    fn sub_byte_and_float_pages_keep_their_source_precision_tag() {
        if !have_vips() {
            eprintln!("skipped: libvips not present");
            return;
        }
        let c = CodecContext::discover_or_empty();
        let vips = c.vips().unwrap();
        let dir = c.temp_dir().unwrap();

        // 1-bit bilevel, written with libvips so the fixture is real TIFF data.
        let src = vips
            .image_from_file(&fixtures().join("gray_photo_1024x768.png"), "")
            .unwrap();
        let bw = dir.path().join("bw.tif");
        src.to_file(&bw, "compression=ccittfax4,bitdepth=1")
            .unwrap();
        let dirs = read_directories(&bw, 100).unwrap();
        assert_eq!(dirs[0].bits(), 1);
        assert_eq!(dirs[0].compression_name(), "CCITT Group 4 fax");
        let out = dec()
            .decode(
                &bw,
                FrameSelection::All,
                &ResourceLimits::default(),
                &|| false,
            )
            .unwrap();
        let r = out.first().unwrap();
        assert_eq!(r.source_precision, SamplePrecision::Int1);
        assert_eq!(r.samples.format(), do_types::preview::SampleFormat::U8);

        // 32-bit float.
        let f32tif = dir.path().join("f32.tif");
        let asfloat = src.op("cast", &[], "format=float").unwrap();
        asfloat.to_file(&f32tif, "compression=none").unwrap();
        let dirs = read_directories(&f32tif, 100).unwrap();
        assert!(dirs[0].is_float());
        assert_eq!(precision_of(&dirs[0]), SamplePrecision::Float32);
        let out = dec()
            .decode(
                &f32tif,
                FrameSelection::All,
                &ResourceLimits::default(),
                &|| false,
            )
            .unwrap();
        assert_eq!(
            out.first().unwrap().source_precision,
            SamplePrecision::Float32
        );

        // 32-bit unsigned integer is refused, not narrowed.
        let u32tif = dir.path().join("u32.tif");
        let asuint = src.op("cast", &[], "format=uint").unwrap();
        asuint.to_file(&u32tif, "compression=none").unwrap();
        let e = dec()
            .decode(
                &u32tif,
                FrameSelection::All,
                &ResourceLimits::default(),
                &|| false,
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedVariant);
    }

    #[test]
    fn limits_fire_before_allocation() {
        if !have_vips() {
            eprintln!("skipped: libvips not present");
            return;
        }
        let f = fixtures().join("multipage_3pages.tif");
        let d = dec();
        let tight = ResourceLimits {
            max_dimension: 64,
            ..Default::default()
        };
        assert_eq!(
            d.inspect(&f, &tight).unwrap_err().code,
            ErrorCode::LimitExceeded
        );
        assert_eq!(
            d.decode(&f, FrameSelection::All, &tight, &|| false)
                .unwrap_err()
                .code,
            ErrorCode::LimitExceeded
        );
        let few = ResourceLimits {
            max_frames: 2,
            ..Default::default()
        };
        assert_eq!(
            d.inspect(&f, &few).unwrap_err().code,
            ErrorCode::LimitExceeded
        );
    }

    #[test]
    fn malformed_inputs_give_structured_errors_and_never_panic() {
        let d = dec();
        let l = ResourceLimits::default();
        assert_eq!(
            d.inspect(&fixtures().join("noise_rgb_512.png"), &l)
                .unwrap_err()
                .code,
            ErrorCode::UnrecognizedInput
        );
        let c = CodecContext::discover_or_empty();
        let Ok(dir) = c.temp_dir() else { return };
        // A valid TIFF header pointing at nothing.
        let stub = dir.path().join("stub.tif");
        std::fs::write(&stub, b"II\x2a\x00\xff\xff\xff\x7f").unwrap();
        let e = d.inspect(&stub, &l).unwrap_err();
        assert_eq!(e.code, ErrorCode::MalformedInput);

        // A truncated copy of a real TIFF.
        let good = std::fs::read(fixtures().join("rgb16_deflate.tif")).unwrap();
        let cut = dir.path().join("cut.tif");
        std::fs::write(&cut, &good[..good.len() / 5]).unwrap();
        let r = d.decode(&cut, FrameSelection::All, &l, &|| false);
        if let Err(e) = r {
            assert!(
                matches!(
                    e.code,
                    ErrorCode::MalformedInput
                        | ErrorCode::UnsupportedVariant
                        | ErrorCode::Io
                        | ErrorCode::Internal
                        | ErrorCode::LimitExceeded
                        | ErrorCode::UnrecognizedInput
                ),
                "{e:?}"
            );
        }
    }

    #[test]
    fn cancellation_is_honoured() {
        if !have_vips() {
            eprintln!("skipped: libvips not present");
            return;
        }
        let e = dec()
            .decode(
                &fixtures().join("multipage_3pages.tif"),
                FrameSelection::All,
                &ResourceLimits::default(),
                &|| true,
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }
}
