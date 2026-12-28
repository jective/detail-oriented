//! AVIF decoding through the bundled `avifdec` helper, with libvips `heifload` as a
//! documented fallback.
//!
//! # Engines
//!
//! * **Primary — [`EngineId::LibavifTools`]** ([`crate::context::helpers::AVIFDEC`],
//!   [`EngineKind::HelperProcess`]). `avifdec --info` answers [`Decoder::inspect`] without
//!   this process ever allocating a pixel buffer, and `avifdec -d 8|16 --index …` produces
//!   PNG, which [`crate::png_io`] reads at native precision. 10- and 12-bit sources are
//!   requested as **16-bit** PNG so their samples survive; the *nominal* precision
//!   (`Int10`/`Int12`) is carried separately in [`do_raster::Raster::source_precision`].
//! * **Fallback — [`EngineId::Libvips`]**. The bundled libvips decodes AVIF through
//!   `heifload` (aom). It is used only when `avifdec` is absent from the installation, and
//!   it cannot report CICP code points, so a warning says so. Whichever engine ran is
//!   recorded in [`Decoded::decoded_by`].
//!
//! # Honesty rules this module keeps
//!
//! * An AVIF **image sequence** is never reduced to its first frame:
//!   [`FrameSelection::All`] decodes every frame, and a selection outside the real frame
//!   count is an error.
//! * XMP is reported when present but **not returned**: `avifdec` writes ICC (`iCCP`) and
//!   Exif (`eXIf`) into its PNG output but not XMP, so the packet cannot be recovered
//!   through this path. [`Decoded::notes`] says so rather than silently dropping it.
//! * [`do_types::inspect::ImageInfo::icc`] is left `None` by this adapter: an
//!   [`do_types::inspect::IccSummary`] asserts a LittleCMS parse result, which lives in
//!   `do-color`. The profile is reported as a [`MetadataBlock`] and its bytes are returned
//!   verbatim in [`MetadataBlobs::icc`].
//!
//! # Verified against the bundled build
//!
//! `avifenc/avifdec 1.4.2 (dav1d 1.5.3 decoder, aom 3.14.1 encoder)`. The `avifdec` flags
//! used here — `--info`, `-d`, `--index`, `-j`, `--no-strict`, `--size-limit`,
//! `--dimension-limit` — were read from this build's `--help`.

use crate::api::{check_cancel, Decoded, Decoder, FrameSelection, MetadataBlobs};
use crate::context::{helpers, CodecContext};
use crate::helper::{probe_version, HelperSpec};
use crate::limits;
use crate::pixels;
use crate::png_io;
use do_raster::{Raster, RasterSequence};
use do_types::capability::{
    EngineInfo, EngineKind, MetadataKind, PixelModel, ResourceLimits, SamplePrecision,
};
use do_types::color::Cicp;
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::inspect::{AlphaMode, ChromaSubsampling, FrameInfo, ImageInfo, MetadataBlock};
use std::ffi::OsString;
use std::path::Path;

/// SPDX licence of libavif as bundled.
pub const LIBAVIF_LICENSE: &str = "BSD-2-Clause";

/// AVIF decoder adapter.
#[derive(Debug, Clone)]
pub struct AvifDecoder {
    ctx: CodecContext,
}

impl AvifDecoder {
    /// Build against an explicit context.
    pub fn new(ctx: CodecContext) -> Self {
        Self { ctx }
    }

    /// Build against the discovered native bundle, or an empty one so [`Decoder::probe`]
    /// can honestly report the engine as unavailable.
    pub fn discover() -> Self {
        Self::new(CodecContext::discover_or_empty())
    }

    /// The context this adapter uses.
    pub fn context(&self) -> &CodecContext {
        &self.ctx
    }
}

impl Default for AvifDecoder {
    fn default() -> Self {
        Self::discover()
    }
}

// ---------------------------------------------------------------------------------------
// `avifdec --info` parsing
// ---------------------------------------------------------------------------------------

/// One frame as `avifdec --info` reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct AvifFrameSummary {
    /// Zero-based index.
    pub index: u32,
    /// Frame width.
    pub width: u32,
    /// Frame height.
    pub height: u32,
    /// Duration in milliseconds, from the `[duration S (T timescales)]` field.
    pub duration_ms: f64,
}

/// Everything `avifdec --info` states about a file.
#[derive(Debug, Clone, PartialEq)]
pub struct AvifSummary {
    /// Stored width.
    pub width: u32,
    /// Stored height.
    pub height: u32,
    /// 8, 10 or 12.
    pub bit_depth: u8,
    /// `YUV444` / `YUV422` / `YUV420` / `YUV400`.
    pub yuv_format: String,
    /// Alpha association.
    pub alpha: AlphaMode,
    /// True when the range line says `Full`.
    pub full_range: bool,
    /// CICP colour primaries.
    pub primaries: u8,
    /// CICP transfer characteristics.
    pub transfer: u8,
    /// CICP matrix coefficients.
    pub matrix: u8,
    /// ICC profile size in bytes, when present.
    pub icc_bytes: Option<u32>,
    /// XMP packet size in bytes, when present.
    pub xmp_bytes: Option<u32>,
    /// Exif block size in bytes, when present.
    pub exif_bytes: Option<u32>,
    /// True when the `Gain map` line says `Present`.
    pub gain_map: bool,
    /// True when the `Progressive` line does not say `Unavailable`.
    pub progressive: bool,
    /// True when the file is an image *sequence* rather than a still.
    pub is_sequence: bool,
    /// Repetition count for a sequence (0 = infinite), when stated.
    pub repeat_count: Option<u32>,
    /// Every frame the tool listed.
    pub frames: Vec<AvifFrameSummary>,
}

impl AvifSummary {
    /// Chroma subsampling implied by the YUV format string.
    pub fn chroma(&self) -> DoResult<ChromaSubsampling> {
        Ok(match self.yuv_format.as_str() {
            "YUV444" => ChromaSubsampling::Yuv444,
            "YUV422" => ChromaSubsampling::Yuv422,
            "YUV420" => ChromaSubsampling::Yuv420,
            "YUV400" => ChromaSubsampling::Mono,
            other => {
                return Err(DoError::new(
                    ErrorCode::UnsupportedVariant,
                    format!("avifdec reported an unknown pixel format '{other}'"),
                ))
            }
        })
    }

    /// True when the samples are stored as a single luma plane.
    pub fn is_monochrome(&self) -> bool {
        self.yuv_format == "YUV400"
    }

    /// True when the alpha plane is present.
    pub fn has_alpha(&self) -> bool {
        !matches!(self.alpha, AlphaMode::None)
    }

    /// Channels the decoded raster will carry.
    pub fn decoded_channels(&self) -> u8 {
        let base = if self.is_monochrome() { 1 } else { 3 };
        base + u8::from(self.has_alpha())
    }

    /// Pixel model as coded in the container.
    pub fn pixel_model(&self) -> PixelModel {
        if self.is_monochrome() {
            if self.has_alpha() {
                PixelModel::GrayAlpha
            } else {
                PixelModel::Gray
            }
        } else if self.matrix == 0 {
            // Identity matrix: the samples are GBR, i.e. RGB without a colour transform.
            if self.has_alpha() {
                PixelModel::Rgba
            } else {
                PixelModel::Rgb
            }
        } else {
            PixelModel::Ycbcr
        }
    }

    /// CICP code points as stated by the container.
    pub fn cicp(&self) -> Cicp {
        Cicp {
            primaries: self.primaries,
            transfer: self.transfer,
            matrix: self.matrix,
            full_range: self.full_range,
        }
    }

    /// True when the transfer function is PQ (16) or HLG (18).
    pub fn hdr_signaled(&self) -> bool {
        matches!(self.transfer, 16 | 18)
    }

    /// Sample precision as stored.
    pub fn precision(&self) -> SamplePrecision {
        pixels::precision_for_bits(self.bit_depth)
    }

    /// Variant string for [`ImageInfo::variant`].
    pub fn variant(&self) -> String {
        let mut s = format!(
            "AVIF {}-bit {}, {} range, CICP {}/{}/{}",
            self.bit_depth,
            self.yuv_format,
            if self.full_range { "full" } else { "limited" },
            self.primaries,
            self.transfer,
            self.matrix
        );
        if self.has_alpha() {
            s.push_str(if matches!(self.alpha, AlphaMode::Premultiplied) {
                ", premultiplied alpha"
            } else {
                ", alpha"
            });
        }
        if self.is_sequence {
            s.push_str(&format!(", image sequence of {} frames", self.frames.len()));
        } else {
            s.push_str(", still image");
        }
        if self.gain_map {
            s.push_str(", gain map present");
        }
        if self.progressive {
            s.push_str(", progressive layers");
        }
        s
    }
}

fn parse_kv(line: &str) -> Option<(&str, &str)> {
    // Every information line is `" * Key            : Value"`.
    let l = line.trim_start();
    let l = l.strip_prefix("* ")?;
    let (k, v) = l.split_once(':')?;
    Some((k.trim(), v.trim()))
}

fn present_bytes(v: &str) -> Option<u32> {
    // `Present (180 bytes)` / `Absent`.
    let rest = v.strip_prefix("Present")?.trim();
    let inner = rest.strip_prefix('(')?.strip_suffix(')')?;
    inner.split_whitespace().next()?.parse().ok()
}

/// Parse the output of `avifdec --info`.
///
/// Only fields this build actually prints are read; an unparseable required field is an
/// error rather than a default, so a future tool change cannot silently produce wrong
/// metadata.
pub fn parse_avifdec_info(text: &str) -> DoResult<AvifSummary> {
    let bad = |what: &str| {
        DoError::new(
            ErrorCode::MalformedInput,
            format!("avifdec --info did not report {what}"),
        )
        .with_detail(text.to_owned())
    };

    let mut width = None;
    let mut height = None;
    let mut bit_depth = None;
    let mut yuv_format = None;
    let mut alpha = None;
    let mut full_range = None;
    let (mut primaries, mut transfer, mut matrix) = (None, None, None);
    let (mut icc_bytes, mut xmp_bytes, mut exif_bytes) = (None, None, None);
    let mut gain_map = false;
    let mut progressive = false;
    let mut is_sequence = false;
    let mut repeat_count = None;
    let mut frames = Vec::new();

    for line in text.lines() {
        if line.contains("Image Sequence Frames") {
            is_sequence = true;
        }
        if let Some(f) = parse_frame_line(line) {
            frames.push(f);
            continue;
        }
        let Some((k, v)) = parse_kv(line) else {
            continue;
        };
        match k {
            "Resolution" => {
                if let Some((w, h)) = v.split_once('x') {
                    width = w.trim().parse::<u32>().ok();
                    height = h.trim().parse::<u32>().ok();
                }
            }
            "Bit Depth" => bit_depth = v.parse::<u8>().ok(),
            "Format" => yuv_format = Some(v.to_owned()),
            "Alpha" => {
                alpha = Some(match v {
                    "Absent" => AlphaMode::None,
                    "Premultiplied" => AlphaMode::Premultiplied,
                    "Not premultiplied" => AlphaMode::Straight,
                    _ => AlphaMode::Unknown,
                })
            }
            "Range" => full_range = Some(v.eq_ignore_ascii_case("Full")),
            "Color Primaries" => primaries = v.parse::<u8>().ok(),
            "Transfer Char." => transfer = v.parse::<u8>().ok(),
            "Matrix Coeffs." => matrix = v.parse::<u8>().ok(),
            "ICC Profile" => icc_bytes = present_bytes(v),
            "XMP Metadata" => xmp_bytes = present_bytes(v),
            "Exif Metadata" => exif_bytes = present_bytes(v),
            "Gain map" => gain_map = v.starts_with("Present"),
            "Progressive" => progressive = !v.starts_with("Unavailable"),
            "Repeat Count" => {
                repeat_count = if v.eq_ignore_ascii_case("Infinite") {
                    Some(0)
                } else {
                    v.parse::<u32>().ok()
                }
            }
            _ => {}
        }
    }

    if frames.is_empty() {
        return Err(bad("any decoded frame"));
    }
    Ok(AvifSummary {
        width: width.ok_or_else(|| bad("a resolution"))?,
        height: height.ok_or_else(|| bad("a resolution"))?,
        bit_depth: bit_depth.ok_or_else(|| bad("a bit depth"))?,
        yuv_format: yuv_format.ok_or_else(|| bad("a pixel format"))?,
        alpha: alpha.ok_or_else(|| bad("an alpha state"))?,
        full_range: full_range.ok_or_else(|| bad("a range"))?,
        primaries: primaries.ok_or_else(|| bad("colour primaries"))?,
        transfer: transfer.ok_or_else(|| bad("transfer characteristics"))?,
        matrix: matrix.ok_or_else(|| bad("matrix coefficients"))?,
        icc_bytes,
        xmp_bytes,
        exif_bytes,
        gain_map,
        progressive,
        is_sequence,
        repeat_count,
        frames,
    })
}

/// Parse `   * Decoded frame [0] [pts 0.00 (0 timescales)] [duration 1.00 (1 timescales)] [33x17]`.
fn parse_frame_line(line: &str) -> Option<AvifFrameSummary> {
    let l = line.trim_start().strip_prefix("* Decoded frame ")?;
    let g = bracket_groups(l);
    // [index] [pts …] [duration …] [WxH]
    if g.len() < 4 {
        return None;
    }
    let index: u32 = g[0].parse().ok()?;
    let seconds: f64 = g[2]
        .strip_prefix("duration ")?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let (w, h) = g[3].split_once('x')?;
    Some(AvifFrameSummary {
        index,
        width: w.trim().parse().ok()?,
        height: h.trim().parse().ok()?,
        duration_ms: seconds * 1000.0,
    })
}

/// Every top-level `[...]` group in `s`, in order. The reports parsed here never nest
/// brackets, so a single forward scan is exact.
fn bracket_groups(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            match s[i + 1..].find(']') {
                Some(rel) => {
                    out.push(&s[i + 1..i + 1 + rel]);
                    i = i + rel + 2;
                }
                None => break,
            }
        } else {
            i += 1;
        }
    }
    out
}

// ---------------------------------------------------------------------------------------

/// BLAKE3 digest and byte length of a file, streamed so a large file is never held whole.
pub(crate) fn file_digest_and_size(path: &Path) -> DoResult<(String, u64)> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)
        .map_err(|e| DoError::io(format!("could not open {}: {e}", path.display())))?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 128 * 1024];
    let mut total = 0u64;
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| DoError::io(format!("could not read {}: {e}", path.display())))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((hasher.finalize().to_hex().to_string(), total))
}

/// Confirm by magic bytes that `path` really is `expected`, so a mislabelled file gets a
/// structured error instead of a helper crash.
pub(crate) fn require_magic(path: &Path, expected: Format) -> DoResult<()> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)
        .map_err(|e| DoError::io(format!("could not open {}: {e}", path.display())))?;
    let mut head = [0u8; 256];
    let n = f
        .read(&mut head)
        .map_err(|e| DoError::io(format!("could not read {}: {e}", path.display())))?;
    match crate::sniff::sniff(&head[..n]) {
        Some(f) if f == expected => Ok(()),
        Some(other) => Err(DoError::new(
            ErrorCode::UnrecognizedInput,
            format!(
                "{} is a {} file, not {}",
                path.display(),
                other.display_name(),
                expected.display_name()
            ),
        )),
        None => Err(DoError::new(
            ErrorCode::UnrecognizedInput,
            format!("{} is not a recognised image file", path.display()),
        )),
    }
}

impl AvifDecoder {
    fn helper_available(&self) -> bool {
        self.ctx.helper(helpers::AVIFDEC).is_some()
    }

    fn run_info(&self, path: &Path, cancel: &dyn Fn() -> bool) -> DoResult<AvifSummary> {
        let exe = self.ctx.require_helper(helpers::AVIFDEC)?;
        let out = HelperSpec::new(exe, cancel)
            .arg("--info")
            .arg(path)
            .timeout(self.ctx.helper_timeout)
            .run()?;
        parse_avifdec_info(&out.stdout_text())
    }

    /// libvips fallback: read the header only (no pixels) and describe what it can.
    fn vips_info(&self, path: &Path, limits: &ResourceLimits) -> DoResult<ImageInfo> {
        let vips = self.ctx.vips()?;
        let img = vips.image_from_file(path, "")?;
        let bits = img
            .get_int(crate::vips_util::fields::BITS_PER_SAMPLE)
            .unwrap_or(8) as u8;
        limits::check_dimensions(img.width() as u64, img.height() as u64, limits)?;
        let (digest, size) = file_digest_and_size(path)?;
        let channels = img.bands().clamp(1, 4) as u8;
        let model = pixels::model_for_channels(channels)?;
        Ok(ImageInfo {
            format: Format::Avif,
            variant: format!(
                "AVIF {bits}-bit, {} channels, decoded by libvips heifload ({})",
                channels,
                img.get_string(crate::vips_util::fields::HEIF_COMPRESSION)
                    .unwrap_or_else(|| "av1".into())
            ),
            inspected_by: EngineId::Libvips,
            width: img.width() as u32,
            height: img.height() as u32,
            orientation: crate::vips_util::orientation_of(&img),
            density: crate::vips_util::density_of(&img),
            pixel_model: model,
            channels,
            precision: pixels::precision_for_bits(bits),
            alpha: if img.has_alpha() {
                AlphaMode::Straight
            } else {
                AlphaMode::None
            },
            icc: None,
            cicp: None,
            chroma: None,
            progressive: false,
            frames: vec![FrameInfo {
                index: 0,
                width: img.width() as u32,
                height: img.height() as u32,
                x: 0,
                y: 0,
                duration_ms: None,
                disposal: None,
                blend: None,
            }],
            is_animation: false,
            loop_count: None,
            layers: None,
            hdr_signaled: false,
            file_size: size,
            file_digest: digest,
            metadata: metadata_blocks_from_vips(&img),
            jxl_reconstruction_eligible: false,
            warnings: vec![
                "the 'avifdec' helper is absent; libvips heifload cannot report CICP code \
                 points, chroma subsampling or image-sequence frames for this file"
                    .to_string(),
            ],
        })
    }
}

fn metadata_blocks_from_vips(img: &do_vips::Image) -> Vec<MetadataBlock> {
    let blobs = crate::vips_util::metadata_of(img);
    let mut v = Vec::new();
    for (kind, bytes) in [
        (MetadataKind::Icc, blobs.icc.as_ref()),
        (MetadataKind::Exif, blobs.exif.as_ref()),
        (MetadataKind::Xmp, blobs.xmp.as_ref()),
        (MetadataKind::Iptc, blobs.iptc.as_ref()),
    ] {
        if let Some(b) = bytes {
            v.push(MetadataBlock {
                kind,
                bytes: b.len() as u32,
                preview: Vec::new(),
            });
        }
    }
    v
}

/// Build [`ImageInfo`] from a parsed `avifdec --info` report.
pub fn info_from_summary(s: &AvifSummary, path: &Path) -> DoResult<ImageInfo> {
    let (digest, size) = file_digest_and_size(path)?;
    let mut metadata = Vec::new();
    for (kind, bytes) in [
        (MetadataKind::Icc, s.icc_bytes),
        (MetadataKind::Exif, s.exif_bytes),
        (MetadataKind::Xmp, s.xmp_bytes),
    ] {
        if let Some(b) = bytes {
            metadata.push(MetadataBlock {
                kind,
                bytes: b,
                preview: Vec::new(),
            });
        }
    }
    metadata.push(MetadataBlock {
        kind: MetadataKind::Cicp,
        bytes: 4,
        preview: vec![
            ("primaries".into(), s.primaries.to_string()),
            ("transfer".into(), s.transfer.to_string()),
            ("matrix".into(), s.matrix.to_string()),
            ("full_range".into(), s.full_range.to_string()),
        ],
    });
    if s.gain_map {
        metadata.push(MetadataBlock {
            kind: MetadataKind::GainMap,
            bytes: 0,
            preview: Vec::new(),
        });
    }

    let mut warnings = Vec::new();
    if s.xmp_bytes.is_some() {
        warnings.push(
            "an XMP packet is present; avifdec does not export it, so decode() reports it \
             but cannot return its bytes"
                .to_string(),
        );
    }
    if s.gain_map {
        warnings.push(
            "a gain map auxiliary image is present; it is not decoded and not re-encoded"
                .to_string(),
        );
    }
    if s.is_sequence {
        warnings.push(format!(
            "this is an AVIF image sequence with {} frames",
            s.frames.len()
        ));
    }

    Ok(ImageInfo {
        format: Format::Avif,
        variant: s.variant(),
        inspected_by: EngineId::LibavifTools,
        width: s.width,
        height: s.height,
        // AVIF carries orientation as irot/imir properties, which `avifdec --info` prints
        // only as "Transformations"; it does not state an EXIF-style orientation number,
        // so none is invented here.
        orientation: None,
        density: None,
        pixel_model: s.pixel_model(),
        channels: s.decoded_channels(),
        precision: s.precision(),
        alpha: s.alpha,
        icc: None,
        cicp: Some(s.cicp()),
        chroma: Some(s.chroma()?),
        progressive: s.progressive,
        frames: s
            .frames
            .iter()
            .map(|f| FrameInfo {
                index: f.index,
                width: f.width,
                height: f.height,
                x: 0,
                y: 0,
                duration_ms: if s.is_sequence {
                    Some(f.duration_ms)
                } else {
                    None
                },
                disposal: None,
                blend: None,
            })
            .collect(),
        is_animation: s.is_sequence,
        loop_count: if s.is_sequence { s.repeat_count } else { None },
        layers: None,
        hdr_signaled: s.hdr_signaled(),
        file_size: size,
        file_digest: digest,
        metadata,
        jxl_reconstruction_eligible: false,
        warnings,
    })
}

impl Decoder for AvifDecoder {
    fn probe(&self) -> EngineInfo {
        let path = self.ctx.helper_path(helpers::AVIFDEC);
        match self.ctx.helper(helpers::AVIFDEC) {
            Some(p) => {
                let version =
                    probe_version(&p, &["--version"]).unwrap_or_else(|_| "unknown".to_string());
                EngineInfo {
                    id: EngineId::LibavifTools,
                    name: "libavif tools (avifdec)".into(),
                    version,
                    kind: EngineKind::HelperProcess,
                    license: LIBAVIF_LICENSE.into(),
                    available: true,
                    unavailable_reason: None,
                    path: Some(p.display().to_string()),
                }
            }
            // The helper is absent, but this adapter has a *real* second path:
            // `inspect` and `decode` both route to `vips_info` / `decode_with_vips`. So
            // the probe must describe that path — reporting `available: false` here made
            // `registry::decoders_for` drop the adapter and the capability matrix claim
            // AVIF could not be read at all, when in fact it could.
            //
            // The engine identity changes with the path, because that is what actually
            // ran: `Decoded::decoded_by` on the fallback is `EngineId::Libvips`, and
            // `verify` and the registry both key off `probe().id`.
            None => match self.ctx.vips_opt() {
                Some(v) if v.has_operation("heifload") => EngineInfo {
                    id: EngineId::Libvips,
                    name: "libvips (heifload, aom) — the 'avifdec' fallback".into(),
                    version: v.version_string(),
                    kind: EngineKind::InProcess,
                    license: "LGPL-2.1-or-later".into(),
                    available: true,
                    unavailable_reason: None,
                    path: Some(v.library_path().display().to_string()),
                },
                _ => EngineInfo {
                    id: EngineId::LibavifTools,
                    name: "libavif tools (avifdec)".into(),
                    version: String::new(),
                    kind: EngineKind::HelperProcess,
                    license: LIBAVIF_LICENSE.into(),
                    available: false,
                    unavailable_reason: Some(format!(
                        "looked for {}; no libvips heifload fallback is available either",
                        path.display()
                    )),
                    path: None,
                },
            },
        }
    }

    fn inspect(&self, path: &Path, limits: &ResourceLimits) -> DoResult<ImageInfo> {
        require_magic(path, Format::Avif)?;
        if !self.helper_available() {
            return self.vips_info(path, limits);
        }
        let never = || false;
        let s = self.run_info(path, &never)?;
        limits::check_sequence(
            s.width as u64,
            s.height as u64,
            s.decoded_channels() as u64,
            if s.bit_depth > 8 { 2 } else { 1 },
            s.frames.len() as u64,
            limits,
        )?;
        for (kind, bytes) in [
            ("ICC profile", s.icc_bytes),
            ("Exif block", s.exif_bytes),
            ("XMP packet", s.xmp_bytes),
        ] {
            if let Some(b) = bytes {
                limits::check_metadata_bytes(b as u64, limits, kind)?;
            }
        }
        info_from_summary(&s, path)
    }

    fn decode(
        &self,
        path: &Path,
        frame: FrameSelection,
        limits: &ResourceLimits,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Decoded> {
        require_magic(path, Format::Avif)?;
        check_cancel(cancel)?;
        if !self.helper_available() {
            return self.decode_with_vips(path, frame, limits, cancel);
        }
        let s = self.run_info(path, cancel)?;
        let info = info_from_summary(&s, path)?;
        let count = s.frames.len() as u32;
        let (start, end) = frame.resolve(count)?;

        limits::check_sequence(
            s.width as u64,
            s.height as u64,
            s.decoded_channels() as u64,
            if s.bit_depth > 8 { 2 } else { 1 },
            (end - start) as u64,
            limits,
        )?;

        let exe = self.ctx.require_helper(helpers::AVIFDEC)?;
        let dir = self.ctx.temp_dir()?;
        let depth = if s.bit_depth > 8 { "16" } else { "8" };
        let mut notes = Vec::new();

        let mut frames: Vec<Raster> = Vec::new();
        let mut metadata = MetadataBlobs::default();

        if end - start > 1 {
            // One `--index all` pass; avifdec writes `<stem>-%010d.png` for every frame.
            let stem = dir.path().join("f.png");
            let out = HelperSpec::new(&exe, cancel)
                .args([
                    OsString::from("-d"),
                    OsString::from(depth),
                    OsString::from("--index"),
                    OsString::from("all"),
                    OsString::from("-j"),
                    OsString::from("all"),
                ])
                .arg(path)
                .arg(&stem)
                .timeout(self.ctx.helper_timeout)
                .run()?;
            let _ = out;
            for i in start..end {
                check_cancel(cancel)?;
                let f = dir.path().join(format!("f-{i:010}.png"));
                let (r, md) = read_png_frame(&f, &s, limits, cancel)?;
                if metadata.is_empty() {
                    metadata = md;
                }
                frames.push(r);
            }
            notes.push(format!(
                "decoded frames {start}..{end} of {count} in this AVIF image sequence"
            ));
        } else {
            let outfile = dir.path().join("f.png");
            HelperSpec::new(&exe, cancel)
                .args([
                    OsString::from("-d"),
                    OsString::from(depth),
                    OsString::from("--index"),
                    OsString::from(start.to_string()),
                    OsString::from("-j"),
                    OsString::from("all"),
                ])
                .arg(path)
                .arg(&outfile)
                .timeout(self.ctx.helper_timeout)
                .run()?;
            let (r, md) = read_png_frame(&outfile, &s, limits, cancel)?;
            metadata = md;
            frames.push(r);
            if count > 1 {
                notes.push(format!(
                    "AVIF image sequence with {count} frames; frame {start} was selected explicitly"
                ));
            }
        }

        if s.bit_depth > 8 {
            notes.push(format!(
                "{}-bit samples were read through a 16-bit PNG; values are scaled to the \
                 full 16-bit range and the nominal precision is reported as {:?}",
                s.bit_depth,
                s.precision()
            ));
        }
        if let Some(b) = s.xmp_bytes {
            notes.push(format!(
                "an XMP packet of {b} bytes is present in the container; avifdec does not \
                 export XMP, so its bytes are not carried"
            ));
        }
        if s.gain_map {
            notes.push("a gain map auxiliary image is present and was not decoded".to_string());
        }

        Ok(Decoded {
            sequence: RasterSequence {
                canvas_width: s.width,
                canvas_height: s.height,
                frames,
                is_animation: s.is_sequence,
                loop_count: s.repeat_count.unwrap_or(0),
            },
            info,
            metadata,
            decoded_by: EngineId::LibavifTools,
            source_jpeg: None,
            notes,
        })
    }
}

/// Read one PNG that `avifdec` wrote and turn it into a raster at the source's nominal
/// precision.
fn read_png_frame(
    file: &Path,
    s: &AvifSummary,
    limits: &ResourceLimits,
    cancel: &dyn Fn() -> bool,
) -> DoResult<(Raster, MetadataBlobs)> {
    let bytes = std::fs::read(file).map_err(|e| {
        DoError::new(
            ErrorCode::HelperFailed,
            format!("avifdec did not produce {}", file.display()),
        )
        .with_detail(e.to_string())
    })?;
    let (header, decoded) = png_io::decode_frames(&bytes, limits, cancel)?;
    let f = decoded.first().ok_or_else(|| {
        DoError::new(
            ErrorCode::MalformedInput,
            "avifdec produced a PNG with no image data",
        )
    })?;
    let mut r = png_io::frame_to_raster(&header, f)?;
    // Keep the *container's* nominal precision (Int10/Int12) rather than the PNG's storage
    // width, so a 10-bit source is never reported as 16-bit.
    r.source_precision = s.precision();
    if matches!(s.alpha, AlphaMode::Premultiplied) && r.channels % 2 == 0 {
        r.alpha = AlphaMode::Premultiplied;
    }
    r.color.cicp = Some(s.cicp());
    let md = png_io::header_metadata(&header);
    Ok((r, md))
}

impl AvifDecoder {
    fn decode_with_vips(
        &self,
        path: &Path,
        frame: FrameSelection,
        limits: &ResourceLimits,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Decoded> {
        let info = self.vips_info(path, limits)?;
        let (start, end) = frame.resolve(1)?;
        debug_assert_eq!((start, end), (0, 1));
        let vips = self.ctx.vips()?;
        let img = vips.image_from_file(path, "")?;
        let bits = img
            .get_int(crate::vips_util::fields::BITS_PER_SAMPLE)
            .unwrap_or(8) as u8;
        limits::check_still(
            img.width() as u64,
            img.height() as u64,
            img.bands() as u64,
            if bits > 8 { 2 } else { 1 },
            limits,
        )?;
        check_cancel(cancel)?;
        let nominal = if bits > 8 {
            Some(pixels::precision_for_bits(bits))
        } else {
            None
        };
        let r = crate::vips_util::image_to_raster(&img, nominal)?;
        let metadata = crate::vips_util::metadata_of(&img);
        Ok(Decoded {
            sequence: pixels::single(r),
            info,
            metadata,
            decoded_by: EngineId::Libvips,
            source_jpeg: None,
            notes: vec![
                "decoded by the libvips heifload fallback because the 'avifdec' helper is \
                 absent; CICP code points and image-sequence frames are not available on \
                 this path"
                    .to_string(),
            ],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::capability::ResourceLimits;
    use std::path::PathBuf;

    fn fixtures() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/generated")
            .canonicalize()
            .expect("fixtures directory")
    }

    fn dec() -> AvifDecoder {
        AvifDecoder::discover()
    }

    fn have_helper() -> bool {
        CodecContext::discover_or_empty()
            .helper(helpers::AVIFDEC)
            .is_some()
    }

    const SAMPLE_INFO: &str = "\
Decoding with codec 'dav1d' (12 worker threads), please wait...
Image decoded: x.avif
 * Resolution     : 1024x64
 * Bit Depth      : 10
 * Format         : YUV444
 * Alpha          : Not premultiplied
 * Range          : Full
 * Color Primaries: 9
 * Transfer Char. : 16
 * Matrix Coeffs. : 9
 * ICC Profile    : Present (132 bytes)
 * XMP Metadata   : Absent
 * Exif Metadata  : Present (180 bytes)
 * Transformations: None
 * Progressive    : Unavailable
 * Gain map       : Absent
 * 1 timescales per second, 1.00 seconds (1 timescales), 1 frame
 * Frame:
   * Decoded frame [0] [pts 0.00 (0 timescales)] [duration 1.00 (1 timescales)] [1024x64]
";

    #[test]
    fn parses_every_field_of_a_real_info_report() {
        let s = parse_avifdec_info(SAMPLE_INFO).unwrap();
        assert_eq!((s.width, s.height), (1024, 64));
        assert_eq!(s.bit_depth, 10);
        assert_eq!(s.yuv_format, "YUV444");
        assert_eq!(s.alpha, AlphaMode::Straight);
        assert!(s.full_range);
        assert_eq!((s.primaries, s.transfer, s.matrix), (9, 16, 9));
        assert_eq!(s.icc_bytes, Some(132));
        assert_eq!(s.exif_bytes, Some(180));
        assert_eq!(s.xmp_bytes, None);
        assert!(!s.is_sequence);
        assert!(s.hdr_signaled());
        assert_eq!(s.frames.len(), 1);
        assert_eq!(s.frames[0].width, 1024);
        assert_eq!(s.precision(), SamplePrecision::Int10);
        assert_eq!(s.decoded_channels(), 4);
    }

    #[test]
    fn a_truncated_report_is_an_error_not_a_default() {
        let e = parse_avifdec_info(" * Resolution     : 10x10\n").unwrap_err();
        assert_eq!(e.code, ErrorCode::MalformedInput);
    }

    #[test]
    fn frame_lines_carry_index_size_and_duration() {
        let f = parse_frame_line(
            "   * Decoded frame [3] [pts 0.10 (3 timescales)] [duration 0.03 (1 timescales)] [33x17]",
        )
        .unwrap();
        assert_eq!(f.index, 3);
        assert_eq!((f.width, f.height), (33, 17));
        assert!((f.duration_ms - 30.0).abs() < 1.0, "{f:?}");
    }

    #[test]
    fn probe_describes_the_path_that_would_actually_run() {
        let d = AvifDecoder::new(CodecContext::new("Z:/no/such/dir"));
        let p = d.probe();
        // libvips is a process-wide singleton, so a bogus bundle path does not unload it.
        // With `heifload` present the adapter really does decode AVIF (through
        // `decode_with_vips`), and the probe must say so — and say it is libvips, because
        // that is the engine `decoded_by` will name.
        match do_vips::Vips::get().filter(|v| v.has_operation("heifload")) {
            Some(v) => {
                assert_eq!(p.id, EngineId::Libvips);
                assert!(p.available);
                assert_eq!(p.version, v.version_string());
                assert!(p.name.contains("heifload"));
            }
            None => {
                assert_eq!(p.id, EngineId::LibavifTools);
                assert!(!p.available);
                assert!(p.unavailable_reason.unwrap().contains("avifdec"));
            }
        }
    }

    #[test]
    fn missing_helper_decode_is_unsupported_by_engine_naming_the_path() {
        let d = AvifDecoder::new(CodecContext::new("Z:/no/such/dir"));
        let f = fixtures().join("avif_8bit_420_q60.avif");
        let e = d
            .decode(&f, FrameSelection::All, &ResourceLimits::default(), &|| {
                false
            })
            .unwrap_err();
        // With no bundle at all there is no libvips either, so the fallback also refuses.
        assert!(
            matches!(
                e.code,
                ErrorCode::UnsupportedByEngine | ErrorCode::Internal | ErrorCode::Io
            ),
            "{e:?}"
        );
    }

    #[test]
    fn inspect_reports_cicp_depth_and_chroma_without_allocating_pixels() {
        if !have_helper() {
            eprintln!("skipped: avifdec not present");
            return;
        }
        let d = dec();
        let f = fixtures().join("avif_hdr_pq_rec2020_10bit.avif");
        let i = d.inspect(&f, &ResourceLimits::default()).unwrap();
        assert_eq!(i.format, Format::Avif);
        assert_eq!(i.inspected_by, EngineId::LibavifTools);
        assert_eq!(i.precision, SamplePrecision::Int10);
        assert_eq!(i.chroma, Some(ChromaSubsampling::Yuv444));
        let c = i.cicp.expect("CICP reported");
        assert_eq!((c.primaries, c.transfer, c.matrix), (9, 16, 9));
        assert!(c.full_range);
        assert!(i.hdr_signaled);
        assert_eq!(i.frames.len(), 1);
        assert!(i.file_size > 0 && i.file_digest.len() == 64);
        assert!(i
            .metadata
            .iter()
            .any(|m| m.kind == MetadataKind::Exif && m.bytes == 180));
    }

    #[test]
    fn ten_bit_avif_survives_as_sixteen_bit_samples() {
        if !have_helper() {
            eprintln!("skipped: avifdec not present");
            return;
        }
        let d = dec();
        let f = fixtures().join("avif_10bit_444.avif");
        let out = d
            .decode(&f, FrameSelection::All, &ResourceLimits::default(), &|| {
                false
            })
            .unwrap();
        assert_eq!(out.decoded_by, EngineId::LibavifTools);
        let r = out.first().unwrap();
        assert_eq!(r.source_precision, SamplePrecision::Int10);
        match &r.samples {
            do_raster::Samples::U16(v) => {
                // Quantised-to-8-bit data would only ever hold multiples of 257.
                assert!(
                    v.iter().any(|s| s % 257 != 0),
                    "samples look like 8-bit data promoted to 16-bit"
                );
                assert!(v.iter().any(|&s| s > 255));
            }
            other => panic!("expected 16-bit samples, got {:?}", other.format()),
        }
        assert!(out.notes.iter().any(|n| n.contains("16-bit PNG")));
    }

    #[test]
    fn alpha_monochrome_and_lossless_fixtures_decode_with_the_right_shape() {
        if !have_helper() {
            eprintln!("skipped: avifdec not present");
            return;
        }
        let d = dec();
        let f = fixtures().join("avif_alpha.avif");
        let out = d
            .decode(&f, FrameSelection::All, &ResourceLimits::default(), &|| {
                false
            })
            .unwrap();
        let r = out.first().unwrap();
        assert_eq!(r.channels, 4);
        assert_eq!(r.alpha, AlphaMode::Straight);

        let f = fixtures().join("avif_lossless_8bit.avif");
        let i = d.inspect(&f, &ResourceLimits::default()).unwrap();
        // Lossless AVIF uses the identity matrix, so the samples are RGB, not YCbCr.
        assert_eq!(i.cicp.unwrap().matrix, 0);
        assert_eq!(i.pixel_model, PixelModel::Rgba);
    }

    #[test]
    fn an_image_sequence_is_reported_and_every_frame_is_decoded() {
        let ctx = CodecContext::discover_or_empty();
        let (Some(enc), Some(_)) = (ctx.helper(helpers::AVIFENC), ctx.helper(helpers::AVIFDEC))
        else {
            eprintln!("skipped: avifenc/avifdec not present");
            return;
        };
        let dir = ctx.temp_dir().unwrap();
        let seq = dir.path().join("seq.avif");
        let src = fixtures().join("odd_33x17_rgb.png");
        let never = || false;
        HelperSpec::new(enc, &never)
            .args(["-q", "60", "-s", "10"])
            .arg(&src)
            .arg(&src)
            .arg(&src)
            .arg("-o")
            .arg(&seq)
            .run()
            .expect("avifenc built a 3-frame sequence");

        let d = dec();
        let i = d.inspect(&seq, &ResourceLimits::default()).unwrap();
        assert!(i.is_animation, "{}", i.variant);
        assert_eq!(i.frames.len(), 3);
        assert!(i.frames.iter().all(|f| f.duration_ms.is_some()));

        let out = d
            .decode(
                &seq,
                FrameSelection::All,
                &ResourceLimits::default(),
                &|| false,
            )
            .unwrap();
        assert_eq!(out.sequence.frames.len(), 3, "no frame may be dropped");
        assert!(out.sequence.is_animation);
        // `into_single` must refuse so no caller can quietly take frame 0.
        assert_eq!(
            out.clone().into_single().unwrap_err().code,
            ErrorCode::IncompatibleParameters
        );
        // An explicit index still works and says which frame it took.
        let one = d
            .decode(
                &seq,
                FrameSelection::Index(2),
                &ResourceLimits::default(),
                &|| false,
            )
            .unwrap();
        assert_eq!(one.sequence.frames.len(), 1);
        assert!(one.notes.iter().any(|n| n.contains("frame 2")));
        // Out-of-range selection is an error, not a clamp.
        assert_eq!(
            d.decode(
                &seq,
                FrameSelection::Index(9),
                &ResourceLimits::default(),
                &|| false
            )
            .unwrap_err()
            .code,
            ErrorCode::ParameterOutOfRange
        );
    }

    #[test]
    fn limits_fire_before_any_allocation() {
        if !have_helper() {
            eprintln!("skipped: avifdec not present");
            return;
        }
        let d = dec();
        let f = fixtures().join("avif_8bit_420_q60.avif");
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
    }

    #[test]
    fn malformed_and_mislabelled_inputs_give_structured_errors() {
        let d = dec();
        let l = ResourceLimits::default();
        let png = fixtures().join("odd_33x17_rgb.png");
        assert_eq!(
            d.inspect(&png, &l).unwrap_err().code,
            ErrorCode::UnrecognizedInput
        );
        let missing = fixtures().join("definitely-not-here.avif");
        assert!(matches!(
            d.inspect(&missing, &l).unwrap_err().code,
            ErrorCode::Io
        ));

        if !have_helper() {
            return;
        }
        // A file with a real AVIF signature but a truncated body must fail cleanly.
        let ctx = CodecContext::discover_or_empty();
        let dir = ctx.temp_dir().unwrap();
        let good = std::fs::read(fixtures().join("avif_8bit_420_q60.avif")).unwrap();
        let cut = dir.path().join("cut.avif");
        std::fs::write(&cut, &good[..good.len() / 3]).unwrap();
        let e = d.inspect(&cut, &l).unwrap_err();
        assert!(
            matches!(
                e.code,
                ErrorCode::HelperFailed | ErrorCode::MalformedInput | ErrorCode::WorkerCrashed
            ),
            "{e:?}"
        );
    }

    #[test]
    fn cancellation_is_honoured() {
        if !have_helper() {
            eprintln!("skipped: avifdec not present");
            return;
        }
        let d = dec();
        let f = fixtures().join("avif_8bit_420_q60.avif");
        let e = d
            .decode(&f, FrameSelection::All, &ResourceLimits::default(), &|| {
                true
            })
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }
}
