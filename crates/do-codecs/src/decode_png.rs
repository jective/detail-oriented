//! PNG and APNG decoding through the `png` crate.
//!
//! One adapter serves both [`Format::Png`] and [`Format::Apng`]: the two are the same
//! container and [`crate::sniff`] separates them by looking for an `acTL` chunk before the
//! first `IDAT` ([`crate::sniff::has_actl`]).
//!
//! # What this module guarantees
//!
//! * [`PngDecoder::inspect`] reads **no pixels**. It uses [`png_io::read_header`] for the
//!   `IHDR` and every ancillary chunk that precedes `IDAT`, plus a bounded chunk walk for
//!   the per-frame `fcTL` records, so an animation is described completely without
//!   inflating a single scanline. The resource limits are enforced there, before any
//!   buffer larger than the file itself is allocated.
//! * [`PngDecoder::decode`] returns **every** selected frame. An APNG sub-rectangle frame
//!   is composited onto the canvas honouring its disposal (`none` / `background` /
//!   `previous`) and blend (`source` / `over`) operations, so the caller receives full
//!   canvas frames in presentation order. The first frame is never used as a stand-in for
//!   an animation.
//! * A PNG whose `IDAT` is *outside* the animation (`acTL` present, no `fcTL` before
//!   `IDAT`) carries one more readable image than `acTL` declares. That default image is
//!   reported as frame 0, decoded, and called out in the notes — it is never dropped.
//!
//! # Honest reporting
//!
//! * Bit depth is reported as stored: 1, 2, 4, 8 or 16. Sub-byte grayscale is expanded to
//!   8-bit samples for the [`Raster`], and the variant string says so.
//! * An indexed PNG keeps [`PixelModel::Indexed`] in [`ImageInfo`] because that is what the
//!   file stores, while `decode` expands the palette to RGB/RGBA 8-bit (PNG palettes are
//!   8-bit by definition). The variant string states the expansion explicitly.
//! * ICC profiles are summarised from the profile's own 128-byte header and tag table.
//!   Full validation is the colour engine's job; `IccSummary::parseable` here means "the
//!   structure is self-consistent", and a warning records that.
//!
//! # 16-bit animations
//!
//! [`crate::pixels::Compositor`] composites 8-bit canvases, which covers every APNG this
//! build has seen in the wild. A 16-bit APNG is composited by [`Compositor16`], a private
//! sibling in this module that applies the *same* source-over and disposal rules at 16-bit
//! precision so no 16-bit animation is silently reduced to 8-bit.

use crate::api::{check_cancel, Decoded, Decoder};
use crate::context::CodecContext;
use crate::limits;
use crate::pixels::{self, Compositor};
use crate::png_io::{self, DecodedPngFrame, PngHeader};
use crate::sniff;
use crate::FrameSelection;
use do_raster::{FrameTiming, Raster, RasterSequence, Samples};
use do_types::capability::{
    EngineInfo, EngineKind, MetadataKind, PixelModel, ResourceLimits, SamplePrecision,
};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::inspect::{AlphaMode, FrameInfo, IccSummary, ImageInfo, MetadataBlock};
use std::path::Path;

/// Version of the `png` crate this adapter is built against.
///
/// The workspace pins `png` with an exact (`=`) requirement, and
/// `png_crate_version_matches_the_workspace_pin` fails if the pin and this constant ever
/// drift apart, so the string reported to users is never a stale guess.
pub const PNG_CRATE_VERSION: &str = "0.18.1";

/// SPDX expression for the `png` crate as vendored.
pub const PNG_CRATE_LICENSE: &str = "MIT OR Apache-2.0";

/// Decoder for PNG and APNG.
#[derive(Debug, Clone)]
pub struct PngDecoder {
    context: CodecContext,
}

impl PngDecoder {
    /// Build a decoder bound to an installation.
    ///
    /// The `png` crate is compiled into the worker, so nothing is looked up on disk; the
    /// context is retained so callers can read the limits this adapter was configured with.
    pub fn new(ctx: &CodecContext) -> Self {
        Self {
            context: ctx.clone(),
        }
    }

    /// The context this decoder was built from.
    pub fn context(&self) -> &CodecContext {
        &self.context
    }

    /// Describe already-loaded bytes (used by `inspect` and by verification paths that
    /// already hold the buffer).
    pub fn inspect_bytes(&self, bytes: &[u8], limits: &ResourceLimits) -> DoResult<ImageInfo> {
        if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err(DoError::new(
                ErrorCode::UnrecognizedInput,
                "the file does not start with the PNG signature",
            )
            .with_suggestion("Check the file extension against its actual content"));
        }
        let header = png_io::read_header(bytes, limits)?;
        let frames = frame_infos(&header, bytes);
        limits::check_frames(frames.len() as u64, limits)?;

        let mut warnings = Vec::new();
        let mut metadata = Vec::new();
        let icc = header.icc.as_ref().map(|p| {
            metadata.push(MetadataBlock {
                kind: MetadataKind::Icc,
                bytes: p.len() as u32,
                preview: Vec::new(),
            });
            let s = icc_summary(p);
            if !s.parseable {
                warnings.push(
                    "the embedded ICC profile's header is not self-consistent; it is carried \
                     verbatim but not summarised"
                        .to_string(),
                );
            } else {
                warnings.push(
                    "ICC details are summarised from the profile header; full validation \
                     happens in the colour engine"
                        .to_string(),
                );
            }
            s
        });
        // An `eXIf` chunk carries a TIFF stream, so it can carry `Orientation` (0x0112).
        // PNG has no orientation of its own and the samples are never rotated here — but
        // the value is *reported*, so the geometry section can say which way round the
        // pixels will end up. Unreadable stays unknown.
        let mut orientation = None;
        if let Some(e) = &header.exif {
            metadata.push(MetadataBlock {
                kind: MetadataKind::Exif,
                bytes: e.len() as u32,
                preview: Vec::new(),
            });
            orientation = crate::exif_orientation::orientation_from_exif(e);
            warnings.push(match orientation {
                Some(o) => format!(
                    "an eXIf block states orientation {}; it is reported by the metadata layer, \
                     not applied to these samples",
                    o.0
                ),
                None => "an eXIf block is present but states no readable orientation tag; the \
                         samples are described as stored"
                    .to_string(),
            });
        }
        let blobs = png_io::header_metadata(&header);
        if let Some(x) = &blobs.xmp {
            metadata.push(MetadataBlock {
                kind: MetadataKind::Xmp,
                bytes: x.len() as u32,
                preview: Vec::new(),
            });
        }
        if !blobs.native_text.is_empty() {
            let bytes_total: usize = blobs
                .native_text
                .iter()
                .map(|(k, v)| k.len() + v.len())
                .sum();
            metadata.push(MetadataBlock {
                kind: MetadataKind::NativeText,
                bytes: bytes_total as u32,
                preview: blobs.native_text.iter().take(16).cloned().collect(),
            });
        }
        if header.cicp.is_some() {
            metadata.push(MetadataBlock {
                kind: MetadataKind::Cicp,
                bytes: 4,
                preview: Vec::new(),
            });
        }
        if header.color_type == png::ColorType::Indexed {
            warnings.push(format!(
                "indexed PNG: {} palette entries are expanded to {} 8-bit channels on decode",
                header.palette.as_ref().map(|p| p.len() / 3).unwrap_or(0),
                header.decoded_channels()
            ));
        }
        if header.bit_depth as u8 == 16 {
            warnings.push("16-bit samples are kept at source precision".to_string());
        }

        let hdr_signaled = header
            .cicp
            .map(|c| matches!(c.transfer, 16 | 18))
            .unwrap_or(false);

        Ok(ImageInfo {
            format: if header.animation.is_some() {
                Format::Apng
            } else {
                Format::Png
            },
            variant: variant_string(&header),
            inspected_by: EngineId::PngCrate,
            width: header.width,
            height: header.height,
            // PNG has no orientation tag of its own; an `eXIf` block may carry one, read
            // above. Nothing is invented here.
            orientation,
            density: header.density,
            pixel_model: pixel_model(&header),
            channels: header.decoded_channels(),
            precision: header.precision(),
            alpha: alpha_mode(&header),
            icc,
            cicp: header.cicp,
            // PNG stores RGB/gray samples directly; there is no chroma subsampling.
            chroma: None,
            progressive: header.interlaced,
            is_animation: header.animation.is_some(),
            loop_count: header.animation.map(|(_, plays)| plays),
            frames,
            layers: None,
            hdr_signaled,
            file_size: bytes.len() as u64,
            file_digest: crate::digest_hex(bytes),
            metadata,
            jxl_reconstruction_eligible: false,
            warnings,
        })
    }
}

/// Variant text for a PNG header, extended with the facts `png_io` does not know about
/// this adapter's expansion policy.
fn variant_string(h: &PngHeader) -> String {
    let mut s = h.variant();
    if h.color_type == png::ColorType::Indexed {
        s.push_str(if h.trns.is_some() {
            ", palette expanded to 8-bit RGBA on decode (model reported as indexed)"
        } else {
            ", palette expanded to 8-bit RGB on decode (model reported as indexed)"
        });
    } else if (h.bit_depth as u8) < 8 {
        s.push_str(", sub-byte grayscale scaled to 8-bit samples on decode");
    }
    s
}

/// Pixel model as **stored**: an indexed PNG stays indexed here even though `decode`
/// expands it, because that is what the container holds.
fn pixel_model(h: &PngHeader) -> PixelModel {
    match h.color_type {
        png::ColorType::Grayscale => PixelModel::Gray,
        png::ColorType::GrayscaleAlpha => PixelModel::GrayAlpha,
        png::ColorType::Rgb => PixelModel::Rgb,
        png::ColorType::Rgba => PixelModel::Rgba,
        png::ColorType::Indexed => PixelModel::Indexed,
    }
}

fn alpha_mode(h: &PngHeader) -> AlphaMode {
    match h.color_type {
        png::ColorType::GrayscaleAlpha | png::ColorType::Rgba => AlphaMode::Straight,
        // A tRNS chunk gives an indexed or truecolour PNG per-entry / keyed transparency.
        _ if h.trns.is_some() => AlphaMode::Straight,
        _ => AlphaMode::None,
    }
}

/// One `fcTL` record, parsed without touching pixel data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FrameControl {
    width: u32,
    height: u32,
    x: u32,
    y: u32,
    delay_num: u16,
    delay_den: u16,
    dispose_op: u8,
    blend_op: u8,
}

impl FrameControl {
    fn duration_ms(&self) -> f64 {
        // APNG stores a rational in seconds; delay_den == 0 means 1/100 s per the spec.
        let den = if self.delay_den == 0 {
            100.0
        } else {
            self.delay_den as f64
        };
        self.delay_num as f64 * 1000.0 / den
    }
    fn disposal(&self) -> &'static str {
        match self.dispose_op {
            1 => "background",
            2 => "previous",
            _ => "none",
        }
    }
    fn blend(&self) -> &'static str {
        match self.blend_op {
            1 => "over",
            _ => "source",
        }
    }
}

/// Walk the chunk stream and collect every `fcTL` record.
///
/// Chunk lengths come from a hostile file, so every advance is checked; a malformed length
/// stops the scan instead of panicking or looping.
fn scan_frame_controls(bytes: &[u8]) -> Vec<FrameControl> {
    let mut out = Vec::new();
    let mut pos = 8usize; // after the 8-byte signature
    while pos + 8 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let data_start = pos + 8;
        if kind == b"fcTL" && len >= 26 && data_start + 26 <= bytes.len() {
            let d = &bytes[data_start..data_start + 26];
            let be32 = |o: usize| u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]);
            let be16 = |o: usize| u16::from_be_bytes([d[o], d[o + 1]]);
            out.push(FrameControl {
                // bytes 0..4 are the sequence number, which this adapter does not need:
                // the `png` crate validates ordering while decoding.
                width: be32(4),
                height: be32(8),
                x: be32(12),
                y: be32(16),
                delay_num: be16(20),
                delay_den: be16(22),
                dispose_op: d[24],
                blend_op: d[25],
            });
        }
        if kind == b"IEND" {
            break;
        }
        let Some(next) = pos.checked_add(12).and_then(|p| p.checked_add(len)) else {
            break;
        };
        if next <= pos {
            break;
        }
        pos = next;
    }
    out
}

/// Per-frame description for `ImageInfo`.
///
/// A default image outside the animation is frame 0 with no timing; the animated frames
/// follow it. For a still PNG this is a single full-canvas entry.
fn frame_infos(h: &PngHeader, bytes: &[u8]) -> Vec<FrameInfo> {
    if h.animation.is_none() {
        return vec![FrameInfo {
            index: 0,
            width: h.width,
            height: h.height,
            x: 0,
            y: 0,
            duration_ms: None,
            disposal: None,
            blend: None,
        }];
    }
    let fcs = scan_frame_controls(bytes);
    let mut out = Vec::with_capacity(fcs.len() + 1);
    if !h.first_frame_is_animated {
        out.push(FrameInfo {
            index: 0,
            width: h.width,
            height: h.height,
            x: 0,
            y: 0,
            duration_ms: None,
            disposal: None,
            blend: None,
        });
    }
    for fc in &fcs {
        out.push(FrameInfo {
            index: out.len() as u32,
            width: fc.width,
            height: fc.height,
            x: fc.x,
            y: fc.y,
            duration_ms: Some(fc.duration_ms()),
            disposal: Some(fc.disposal().to_string()),
            blend: Some(fc.blend().to_string()),
        });
    }
    if out.is_empty() {
        // `acTL` present but no `fcTL` found: report the default image honestly.
        out.push(FrameInfo {
            index: 0,
            width: h.width,
            height: h.height,
            x: 0,
            y: 0,
            duration_ms: None,
            disposal: None,
            blend: None,
        });
    }
    out
}

/// 16-bit sibling of [`Compositor`].
///
/// Applies exactly the rules [`Compositor`] applies — `source` replaces (alpha included),
/// `over` is straight-alpha source-over, disposal happens *after* presentation — but on
/// `u16` samples, so a 16-bit APNG keeps its precision through compositing.
struct Compositor16 {
    width: u32,
    height: u32,
    channels: usize,
    canvas: Vec<u16>,
    previous: Vec<u16>,
}

impl Compositor16 {
    fn new(width: u32, height: u32, channels: usize) -> Self {
        let n = width as usize * height as usize * channels;
        Self {
            width,
            height,
            channels,
            canvas: vec![0u16; n],
            previous: vec![0u16; n],
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw(
        &mut self,
        sub: &[u16],
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        blend_over: bool,
        dispose: &str,
    ) -> DoResult<Vec<u16>> {
        let ch = self.channels;
        if sub.len() != w as usize * h as usize * ch {
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                format!(
                    "16-bit frame buffer is {} samples, {} expected for {w}x{h}x{ch}",
                    sub.len(),
                    w as usize * h as usize * ch
                ),
            ));
        }
        if x.saturating_add(w) > self.width || y.saturating_add(h) > self.height {
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                format!(
                    "frame rectangle {w}x{h}+{x}+{y} does not fit the {}x{} canvas",
                    self.width, self.height
                ),
            ));
        }
        if dispose == "previous" {
            self.previous.copy_from_slice(&self.canvas);
        }
        const MAX: u32 = 65535;
        for row in 0..h as usize {
            let cy = y as usize + row;
            for col in 0..w as usize {
                let cx = x as usize + col;
                let d = (cy * self.width as usize + cx) * ch;
                let s = (row * w as usize + col) * ch;
                if blend_over && ch >= 2 {
                    let sa = sub[s + ch - 1] as u32;
                    if sa == MAX {
                        self.canvas[d..d + ch].copy_from_slice(&sub[s..s + ch]);
                    } else if sa > 0 {
                        let da = self.canvas[d + ch - 1] as u32;
                        let oa = sa + da * (MAX - sa) / MAX;
                        for c in 0..ch - 1 {
                            let sc = sub[s + c] as u64;
                            let dc = self.canvas[d + c] as u64;
                            let num =
                                sc * sa as u64 + dc * da as u64 * (MAX - sa) as u64 / MAX as u64;
                            self.canvas[d + c] = if oa == 0 {
                                0
                            } else {
                                ((num + oa as u64 / 2) / oa as u64).min(MAX as u64) as u16
                            };
                        }
                        self.canvas[d + ch - 1] = oa.min(MAX) as u16;
                    }
                } else {
                    self.canvas[d..d + ch].copy_from_slice(&sub[s..s + ch]);
                }
            }
        }
        let presented = self.canvas.clone();
        match dispose {
            "background" => {
                for row in 0..h as usize {
                    let cy = y as usize + row;
                    let start = (cy * self.width as usize + x as usize) * ch;
                    let end = start + w as usize * ch;
                    self.canvas[start..end].fill(0);
                }
            }
            "previous" => self.canvas.copy_from_slice(&self.previous),
            _ => {}
        }
        Ok(presented)
    }
}

/// Either compositor, chosen by the frames' sample width.
enum AnyCompositor {
    Bits8(Compositor),
    Bits16(Compositor16),
}

impl AnyCompositor {
    fn new(width: u32, height: u32, channels: usize, sixteen: bool) -> Self {
        if sixteen {
            AnyCompositor::Bits16(Compositor16::new(width, height, channels))
        } else {
            AnyCompositor::Bits8(Compositor::new(width, height, channels))
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw(&mut self, f: &DecodedPngFrame, blend_over: bool, dispose: &str) -> DoResult<Samples> {
        match (self, &f.samples) {
            (AnyCompositor::Bits8(c), Samples::U8(v)) => c
                .draw(v, f.x, f.y, f.width, f.height, blend_over, dispose)
                .map(Samples::U8),
            (AnyCompositor::Bits16(c), Samples::U16(v)) => c
                .draw(v, f.x, f.y, f.width, f.height, blend_over, dispose)
                .map(Samples::U16),
            _ => Err(DoError::new(
                ErrorCode::MalformedInput,
                "APNG frames change sample width part-way through the stream",
            )),
        }
    }
}

/// Build a full-canvas raster from composited samples.
fn canvas_raster(header: &PngHeader, channels: u8, samples: Samples) -> DoResult<Raster> {
    let model = pixels::model_for_channels(channels)?;
    let alpha = if pixels::model_has_alpha(model) {
        AlphaMode::Straight
    } else {
        AlphaMode::None
    };
    let precision = if header.color_type == png::ColorType::Indexed {
        SamplePrecision::Int8
    } else {
        header.precision()
    };
    Raster::new(
        header.width,
        header.height,
        channels,
        model,
        alpha,
        precision,
        samples,
        png_io::header_color(header),
    )
}

impl Decoder for PngDecoder {
    fn probe(&self) -> EngineInfo {
        EngineInfo {
            id: EngineId::PngCrate,
            name: "png (image-rs)".to_string(),
            version: PNG_CRATE_VERSION.to_string(),
            kind: EngineKind::InProcess,
            license: PNG_CRATE_LICENSE.to_string(),
            // Compiled into this binary: if this code runs, the engine is present.
            available: true,
            unavailable_reason: None,
            path: None,
        }
    }

    fn inspect(&self, path: &Path, limits: &ResourceLimits) -> DoResult<ImageInfo> {
        let bytes =
            std::fs::read(path).map_err(|e| DoError::io(format!("{}: {e}", path.display())))?;
        self.inspect_bytes(&bytes, limits)
    }

    fn decode(
        &self,
        path: &Path,
        frame: FrameSelection,
        limits: &ResourceLimits,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Decoded> {
        check_cancel(cancel)?;
        let bytes =
            std::fs::read(path).map_err(|e| DoError::io(format!("{}: {e}", path.display())))?;
        self.decode_bytes(&bytes, frame, limits, cancel)
    }
}

impl PngDecoder {
    /// Decode already-loaded bytes. Shared by [`Decoder::decode`] and verification paths.
    pub fn decode_bytes(
        &self,
        bytes: &[u8],
        frame: FrameSelection,
        limits: &ResourceLimits,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Decoded> {
        let info = self.inspect_bytes(bytes, limits)?;
        let (header, sub_frames) = png_io::decode_frames(bytes, limits, cancel)?;
        let mut notes = Vec::new();

        let count = sub_frames.len() as u32;
        let (start, end) = frame.resolve(count)?;
        if (start, end) != (0, count) {
            notes.push(format!(
                "frames {start}..{end} of {count} selected; the remaining frames were decoded \
                 only as compositing history and are not returned"
            ));
        }

        let is_animation = header.animation.is_some();
        let loop_count = header.animation.map(|(_, plays)| plays).unwrap_or(0);
        let separate_default = is_animation && !header.first_frame_is_animated;
        if separate_default {
            notes.push(
                "this PNG carries a default image that is not part of the animation; it is \
                 returned as frame 0 and the animation starts at frame 1"
                    .to_string(),
            );
        }
        if header.color_type == png::ColorType::Indexed {
            notes.push(format!(
                "indexed PNG expanded to {} 8-bit channels using its PLTE{} chunk",
                header.decoded_channels(),
                if header.trns.is_some() { "/tRNS" } else { "" }
            ));
        }
        if (header.bit_depth as u8) < 8 && header.color_type == png::ColorType::Grayscale {
            notes.push(format!(
                "{}-bit grayscale scaled to the full 0-255 range in 8-bit samples",
                header.bit_depth as u8
            ));
        }

        let channels = header.decoded_channels();
        let sixteen = matches!(sub_frames[0].samples, Samples::U16(_));
        let mut out: Vec<Raster> = Vec::new();

        if !is_animation {
            check_cancel(cancel)?;
            let r = png_io::frame_to_raster(&header, &sub_frames[0])?;
            out.push(r);
        } else {
            let has_alpha = channels == 2 || channels == 4;
            let mut compositor: Option<AnyCompositor> = None;
            for (i, f) in sub_frames.iter().enumerate() {
                check_cancel(cancel)?;
                let idx = i as u32;
                let is_default_still = separate_default && i == 0;
                let (samples, timing) = if is_default_still {
                    // Outside the animation: it is presented on its own, never composited
                    // with the animated frames, and the animation starts from a clear
                    // canvas.
                    if f.width != header.width || f.height != header.height {
                        return Err(DoError::new(
                            ErrorCode::MalformedInput,
                            "the default image does not cover the declared canvas",
                        ));
                    }
                    (f.samples.clone(), None)
                } else {
                    let c = compositor.get_or_insert_with(|| {
                        AnyCompositor::new(header.width, header.height, channels as usize, sixteen)
                    });
                    let disposal = f.disposal.clone().unwrap_or_else(|| "none".to_string());
                    let blend = f.blend.clone().unwrap_or_else(|| "source".to_string());
                    // "over" only means anything when there is an alpha channel to blend
                    // with; with 1 or 3 channels the spec's source-over degenerates to a
                    // replace, and treating channel 3 of an RGB frame as alpha would be a
                    // bug.
                    let blend_over = blend == "over" && has_alpha;
                    let composited = c.draw(f, blend_over, &disposal)?;
                    (
                        composited,
                        Some(FrameTiming {
                            duration_ms: f.duration_ms.unwrap_or(0.0),
                            disposal,
                            blend,
                            // The frame is returned composited onto the full canvas, so its
                            // own offset is 0; the source rectangle stays visible in
                            // `ImageInfo::frames`.
                            x: 0,
                            y: 0,
                        }),
                    )
                };
                if !frame.wants(idx) {
                    continue;
                }
                let mut r = canvas_raster(&header, channels, samples)?;
                r.timing = timing;
                out.push(r);
            }
            notes.push(format!(
                "{} APNG frame(s) composited onto the {}x{} canvas honouring disposal and blend",
                sub_frames.len() - usize::from(separate_default),
                header.width,
                header.height
            ));
        }

        if out.is_empty() {
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                "no frames were produced for the requested selection",
            ));
        }

        Ok(Decoded {
            sequence: RasterSequence {
                canvas_width: header.width,
                canvas_height: header.height,
                frames: out,
                is_animation,
                loop_count,
            },
            info,
            metadata: png_io::header_metadata(&header),
            decoded_by: EngineId::PngCrate,
            source_jpeg: None,
            notes,
        })
    }
}

/// Summarise an ICC profile from its own header and `desc` tag.
///
/// Nothing is invented: fields that cannot be read stay `None`, and `parseable` reports
/// whether the 128-byte header plus tag table are self-consistent, not whether a full CMM
/// accepted the profile.
pub(crate) fn icc_summary(icc: &[u8]) -> IccSummary {
    let ascii4 = |o: usize| -> Option<String> {
        let s = icc.get(o..o + 4)?;
        if s.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
            Some(String::from_utf8_lossy(s).into_owned())
        } else {
            None
        }
    };
    let mut parseable = false;
    let mut class = None;
    let mut color_space = None;
    let mut version = None;
    if icc.len() >= 132 {
        let declared = u32::from_be_bytes([icc[0], icc[1], icc[2], icc[3]]) as usize;
        parseable = declared >= 132 && declared <= icc.len();
        class = ascii4(12);
        color_space = ascii4(16);
        version = Some(format!("{}.{}", icc[8], icc[9] >> 4));
    }
    IccSummary {
        bytes: icc.len() as u32,
        description: if parseable {
            icc_description(icc)
        } else {
            None
        },
        color_space,
        class,
        version,
        parseable,
        digest: crate::digest_hex(icc),
    }
}

/// Read the `desc` tag of an ICC profile (`mluc` for v4, `desc` for v2).
fn icc_description(icc: &[u8]) -> Option<String> {
    let be32 = |o: usize| -> Option<usize> {
        let s = icc.get(o..o + 4)?;
        Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]) as usize)
    };
    let count = be32(128)?;
    // A tag table longer than the profile is malformed; refuse rather than scan wildly.
    if count > 4096 || 132 + count * 12 > icc.len() {
        return None;
    }
    for i in 0..count {
        let e = 132 + i * 12;
        if &icc[e..e + 4] != b"desc" {
            continue;
        }
        let off = be32(e + 4)?;
        let size = be32(e + 8)?;
        if off + size > icc.len() || size < 12 {
            return None;
        }
        let tag = &icc[off..off + size];
        return match &tag[0..4] {
            b"mluc" => {
                let n = u32::from_be_bytes([tag[8], tag[9], tag[10], tag[11]]) as usize;
                if n == 0 || tag.len() < 16 + 12 {
                    return None;
                }
                let rec = 16;
                let len =
                    u32::from_be_bytes([tag[rec + 4], tag[rec + 5], tag[rec + 6], tag[rec + 7]])
                        as usize;
                let start =
                    u32::from_be_bytes([tag[rec + 8], tag[rec + 9], tag[rec + 10], tag[rec + 11]])
                        as usize;
                let bytes = tag.get(start..start + len)?;
                let units: Vec<u16> = bytes
                    .chunks_exact(2)
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                Some(
                    String::from_utf16_lossy(&units)
                        .trim_end_matches('\0')
                        .to_string(),
                )
            }
            b"desc" => {
                let n = u32::from_be_bytes([tag[8], tag[9], tag[10], tag[11]]) as usize;
                let bytes = tag.get(12..12 + n)?;
                Some(
                    String::from_utf8_lossy(bytes)
                        .trim_end_matches('\0')
                        .to_string(),
                )
            }
            _ => None,
        };
    }
    None
}

/// True if `bytes` are a PNG this adapter handles (either still or animated).
pub fn handles(bytes: &[u8]) -> bool {
    matches!(sniff::sniff(bytes), Some(Format::Png) | Some(Format::Apng))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::never_cancel;
    use crate::png_io::PngWriteOptions;
    use do_raster::ColorInfo;
    use std::path::PathBuf;

    fn fixtures() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("fixtures")
            .join("generated")
    }

    fn fixture(name: &str) -> PathBuf {
        fixtures().join(name)
    }

    fn decoder() -> PngDecoder {
        PngDecoder::new(&CodecContext::discover_or_empty())
    }

    fn limits() -> ResourceLimits {
        ResourceLimits::default()
    }

    /// A PNG `eXIf` chunk can state an orientation, and inspect must report it.
    ///
    /// `gradient_rgb16_1024x64.png` carries a 180-byte `eXIf` block whose first IFD0 entry
    /// is tag 0x0112 = 1. The samples are never rotated by a PNG decode; the value is
    /// reported so the geometry section can say which way round the pixels end up.
    #[test]
    fn an_exif_chunk_orientation_is_reported_and_not_applied() {
        let info = decoder()
            .inspect(&fixture("gradient_rgb16_1024x64.png"), &limits())
            .unwrap();
        assert_eq!(
            info.orientation,
            Some(do_types::geometry::Orientation(1)),
            "the eXIf orientation was not read"
        );
        assert_eq!((info.width, info.height), (1024, 64));
        assert!(
            info.warnings
                .iter()
                .any(|w| w.contains("eXIf block states orientation 1")),
            "{:?}",
            info.warnings
        );
    }

    /// A PNG with no `eXIf` chunk states no orientation, and none is invented.
    #[test]
    fn a_png_without_an_exif_chunk_reports_no_orientation() {
        let info = decoder()
            .inspect(&fixture("flat_shapes_rgba_640x480.png"), &limits())
            .unwrap();
        assert_eq!(info.orientation, None);
    }

    #[test]
    fn png_crate_version_matches_the_workspace_pin() {
        // The reported engine version must be the version actually linked, so it is checked
        // against the exact (`=`) pin in the workspace manifest rather than trusted.
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("Cargo.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        let line = text
            .lines()
            .find(|l| l.trim_start().starts_with("png = "))
            .unwrap_or_else(|| panic!("no `png = ` pin in {}", manifest.display()));
        assert!(
            line.contains(PNG_CRATE_VERSION),
            "workspace pins `{line}` but PNG_CRATE_VERSION is {PNG_CRATE_VERSION}"
        );
    }

    #[test]
    fn probe_reports_an_in_process_engine() {
        let p = decoder().probe();
        assert_eq!(p.id, EngineId::PngCrate);
        assert_eq!(p.kind, EngineKind::InProcess);
        assert!(p.available);
        assert_eq!(p.license, "MIT OR Apache-2.0");
    }

    #[test]
    fn inspect_reads_8_bit_gray_without_pixels() {
        let d = decoder();
        let info = d
            .inspect(&fixture("gradient_gray8_256x32.png"), &limits())
            .unwrap();
        assert_eq!(info.format, Format::Png);
        assert_eq!((info.width, info.height), (256, 32));
        assert_eq!(info.pixel_model, PixelModel::Gray);
        assert_eq!(info.channels, 1);
        assert_eq!(info.precision, SamplePrecision::Int8);
        assert_eq!(info.alpha, AlphaMode::None);
        assert!(!info.is_animation);
        assert_eq!(info.frames.len(), 1);
        assert!(info.variant.contains("8-bit"), "{}", info.variant);
        assert_eq!(
            info.file_size,
            std::fs::metadata(fixture("gradient_gray8_256x32.png"))
                .unwrap()
                .len()
        );
    }

    #[test]
    fn inspect_reports_16_bit_precision_honestly() {
        let d = decoder();
        for (name, ch, model) in [
            ("gradient_gray16_1024x64.png", 1u8, PixelModel::Gray),
            ("gradient_rgb16_1024x64.png", 3, PixelModel::Rgb),
        ] {
            let info = d.inspect(&fixture(name), &limits()).unwrap();
            assert_eq!(info.precision, SamplePrecision::Int16, "{name}");
            assert_eq!(info.channels, ch, "{name}");
            assert_eq!(info.pixel_model, model, "{name}");
            assert!(info.variant.contains("16-bit"), "{name}: {}", info.variant);
        }
    }

    #[test]
    fn indexed_png_keeps_indexed_in_info_and_says_it_expands() {
        let d = decoder();
        let info = d
            .inspect(&fixture("flat_indexed_8colors.png"), &limits())
            .unwrap();
        assert_eq!(info.pixel_model, PixelModel::Indexed);
        assert!(
            info.variant.contains("palette expanded"),
            "variant must state the expansion: {}",
            info.variant
        );
        assert!(info.variant.contains("palette entries"), "{}", info.variant);
        let dec = d
            .decode(
                &fixture("flat_indexed_8colors.png"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        let r = dec.first().unwrap();
        assert!(matches!(r.model, PixelModel::Rgb | PixelModel::Rgba));
        assert_eq!(r.source_precision, SamplePrecision::Int8);
        assert!(
            dec.notes.iter().any(|n| n.contains("PLTE")),
            "{:?}",
            dec.notes
        );
    }

    #[test]
    fn odd_geometries_round_trip_sample_exactly() {
        let d = decoder();
        for name in [
            "odd_1x1_rgb.png",
            "odd_257x255_rgba.png",
            "odd_2x4097_l.png",
        ] {
            let dec = d
                .decode(
                    &fixture(name),
                    FrameSelection::All,
                    &limits(),
                    &never_cancel(),
                )
                .unwrap();
            let src = dec.first().unwrap().clone();
            let bytes = png_io::write(&src, &PngWriteOptions::default()).unwrap();
            let back = d
                .decode_bytes(&bytes, FrameSelection::All, &limits(), &never_cancel())
                .unwrap();
            assert_eq!(
                back.first().unwrap().compare_exact(&src).unwrap(),
                (0, 0.0),
                "{name} did not survive a round trip"
            );
        }
    }

    #[test]
    fn sixteen_bit_decode_is_sample_exact_through_a_round_trip() {
        let d = decoder();
        let dec = d
            .decode(
                &fixture("gradient_rgb16_1024x64.png"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        let src = dec.first().unwrap().clone();
        assert_eq!(src.source_precision, SamplePrecision::Int16);
        assert!(
            matches!(src.samples, Samples::U16(_)),
            "16-bit must not be reduced"
        );
        let bytes = png_io::write(&src, &PngWriteOptions::default()).unwrap();
        let back = d
            .decode_bytes(&bytes, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        assert_eq!(back.first().unwrap().compare_exact(&src).unwrap(), (0, 0.0));
    }

    #[test]
    fn hidden_rgb_under_alpha_zero_survives_decoding() {
        let d = decoder();
        let dec = d
            .decode(
                &fixture("rgba_hidden_rgb_under_alpha0_128.png"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        let r = dec.first().unwrap();
        assert_eq!(r.channels, 4);
        let Samples::U8(v) = &r.samples else {
            panic!("expected 8-bit samples")
        };
        // The manifest documents an alpha-0 square at 32..95 with RGB (200,30,90) and an
        // inner square at 40..55 with RGB (7,250,120).
        let px = |x: usize, y: usize| {
            let o = (y * r.width as usize + x) * 4;
            [v[o], v[o + 1], v[o + 2], v[o + 3]]
        };
        assert_eq!(px(35, 35), [200, 30, 90, 0]);
        assert_eq!(px(45, 45), [7, 250, 120, 0]);
    }

    #[test]
    fn apng_inspect_reports_every_frame_with_timing_and_blend() {
        let d = decoder();
        let info = d
            .inspect(&fixture("anim_apng_blend_over.png"), &limits())
            .unwrap();
        assert_eq!(info.format, Format::Apng);
        assert!(info.is_animation);
        assert_eq!(info.frames.len(), 4, "{:#?}", info.frames);
        let durations: Vec<f64> = info.frames.iter().filter_map(|f| f.duration_ms).collect();
        assert_eq!(durations, vec![100.0, 200.0, 50.0, 300.0]);
        assert!(info
            .frames
            .iter()
            .all(|f| f.blend.as_deref() == Some("over")));
        assert!(info.loop_count.is_some());
        // Indices are dense and start at zero.
        for (i, f) in info.frames.iter().enumerate() {
            assert_eq!(f.index, i as u32);
        }
    }

    #[test]
    fn apng_decode_returns_every_frame_not_just_the_first() {
        let d = decoder();
        let dec = d
            .decode(
                &fixture("anim_apng_blend_over.png"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!(dec.sequence.frames.len(), 4);
        assert!(dec.sequence.is_animation);
        let t: Vec<f64> = dec
            .sequence
            .frames
            .iter()
            .map(|f| f.timing.as_ref().unwrap().duration_ms)
            .collect();
        assert_eq!(t, vec![100.0, 200.0, 50.0, 300.0]);
        // Every returned frame covers the whole canvas after compositing.
        for f in &dec.sequence.frames {
            assert_eq!(
                (f.width, f.height),
                (dec.sequence.canvas_width, dec.sequence.canvas_height)
            );
        }
        // `into_single` must refuse an animation rather than hand back frame 0.
        assert_eq!(
            dec.into_single().unwrap_err().code,
            ErrorCode::IncompatibleParameters
        );
    }

    #[test]
    fn apng_blend_over_actually_blends_onto_the_previous_frame() {
        // Frame 0 opaque red, frame 1 a half-transparent green sub-rectangle with
        // blend=over and dispose=none: the composited frame 1 must differ from frame 1's
        // own samples and keep red where the sub-rectangle does not reach.
        let f0 = pixels::raster_u8(
            2,
            1,
            4,
            vec![255, 0, 0, 255, 255, 0, 0, 255],
            ColorInfo::default(),
        )
        .unwrap();
        let f1 = pixels::raster_u8(1, 1, 4, vec![0, 255, 0, 128], ColorInfo::default()).unwrap();
        let frames = vec![
            png_io::ApngFrame {
                raster: &f0,
                x: 0,
                y: 0,
                duration_ms: 40.0,
                disposal: "none".into(),
                blend: "source".into(),
            },
            png_io::ApngFrame {
                raster: &f1,
                x: 0,
                y: 0,
                duration_ms: 60.0,
                disposal: "none".into(),
                blend: "over".into(),
            },
        ];
        let bytes =
            png_io::write_animated(2, 1, &frames, 0, false, &PngWriteOptions::default()).unwrap();
        let dec = decoder()
            .decode_bytes(&bytes, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        assert_eq!(dec.sequence.frames.len(), 2);
        let Samples::U8(v) = &dec.sequence.frames[1].samples else {
            panic!()
        };
        assert_eq!(v.len(), 8);
        assert_eq!(
            &v[4..8],
            &[255, 0, 0, 255],
            "pixel outside the rectangle keeps frame 0"
        );
        assert_eq!(v[3], 255, "over onto an opaque canvas stays opaque");
        assert!(
            v[0] > 0 && v[1] > 0,
            "green was blended over red, not replaced: {v:?}"
        );
    }

    #[test]
    fn apng_disposal_background_clears_the_rectangle_after_presentation() {
        let f0 = pixels::raster_u8(
            2,
            1,
            4,
            vec![9, 9, 9, 255, 9, 9, 9, 255],
            ColorInfo::default(),
        )
        .unwrap();
        let f1 = pixels::raster_u8(1, 1, 4, vec![1, 2, 3, 255], ColorInfo::default()).unwrap();
        let f2 = pixels::raster_u8(1, 1, 4, vec![0, 0, 0, 0], ColorInfo::default()).unwrap();
        let frames = vec![
            png_io::ApngFrame {
                raster: &f0,
                x: 0,
                y: 0,
                duration_ms: 10.0,
                disposal: "none".into(),
                blend: "source".into(),
            },
            png_io::ApngFrame {
                raster: &f1,
                x: 1,
                y: 0,
                duration_ms: 10.0,
                disposal: "background".into(),
                blend: "source".into(),
            },
            png_io::ApngFrame {
                raster: &f2,
                x: 0,
                y: 0,
                duration_ms: 10.0,
                disposal: "none".into(),
                blend: "over".into(),
            },
        ];
        let bytes =
            png_io::write_animated(2, 1, &frames, 0, false, &PngWriteOptions::default()).unwrap();
        let dec = decoder()
            .decode_bytes(&bytes, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        let get = |i: usize| match &dec.sequence.frames[i].samples {
            Samples::U8(v) => v.clone(),
            _ => panic!(),
        };
        assert_eq!(&get(1)[4..8], &[1, 2, 3, 255], "presented before disposal");
        // Frame 2 draws a fully transparent pixel with blend=over (a no-op), so the second
        // canvas pixel must show the *disposed* background from frame 1.
        assert_eq!(
            &get(2)[4..8],
            &[0, 0, 0, 0],
            "background disposal cleared the rectangle"
        );
        assert_eq!(&get(2)[0..4], &[9, 9, 9, 255], "untouched pixel survives");
    }

    #[test]
    fn apng_disposal_previous_restores_the_snapshot() {
        let f0 = pixels::raster_u8(
            2,
            1,
            4,
            vec![9, 9, 9, 255, 9, 9, 9, 255],
            ColorInfo::default(),
        )
        .unwrap();
        let f1 = pixels::raster_u8(1, 1, 4, vec![7, 7, 7, 255], ColorInfo::default()).unwrap();
        let f2 = pixels::raster_u8(1, 1, 4, vec![0, 0, 0, 0], ColorInfo::default()).unwrap();
        let frames = vec![
            png_io::ApngFrame {
                raster: &f0,
                x: 0,
                y: 0,
                duration_ms: 10.0,
                disposal: "none".into(),
                blend: "source".into(),
            },
            png_io::ApngFrame {
                raster: &f1,
                x: 0,
                y: 0,
                duration_ms: 10.0,
                disposal: "previous".into(),
                blend: "source".into(),
            },
            png_io::ApngFrame {
                raster: &f2,
                x: 1,
                y: 0,
                duration_ms: 10.0,
                disposal: "none".into(),
                blend: "over".into(),
            },
        ];
        let bytes =
            png_io::write_animated(2, 1, &frames, 0, false, &PngWriteOptions::default()).unwrap();
        let dec = decoder()
            .decode_bytes(&bytes, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        let get = |i: usize| match &dec.sequence.frames[i].samples {
            Samples::U8(v) => v.clone(),
            _ => panic!(),
        };
        assert_eq!(&get(1)[0..4], &[7, 7, 7, 255], "presented before disposal");
        assert_eq!(
            &get(2)[0..4],
            &[9, 9, 9, 255],
            "previous disposal restored the snapshot"
        );
    }

    #[test]
    fn apng_sub_rectangles_and_timing_survive_a_round_trip() {
        let f0 = pixels::raster_u8(4, 4, 4, vec![200; 64], ColorInfo::default()).unwrap();
        let f1 =
            pixels::raster_u8(2, 1, 4, vec![1, 2, 3, 4, 5, 6, 7, 8], ColorInfo::default()).unwrap();
        let frames = vec![
            png_io::ApngFrame {
                raster: &f0,
                x: 0,
                y: 0,
                duration_ms: 40.0,
                disposal: "none".into(),
                blend: "source".into(),
            },
            png_io::ApngFrame {
                raster: &f1,
                x: 2,
                y: 3,
                duration_ms: 250.0,
                disposal: "background".into(),
                blend: "source".into(),
            },
        ];
        let bytes =
            png_io::write_animated(4, 4, &frames, 7, false, &PngWriteOptions::default()).unwrap();
        let info = decoder().inspect_bytes(&bytes, &limits()).unwrap();
        assert_eq!(info.loop_count, Some(7));
        assert_eq!(info.frames.len(), 2);
        assert_eq!(
            (
                info.frames[1].width,
                info.frames[1].height,
                info.frames[1].x,
                info.frames[1].y
            ),
            (2, 1, 2, 3)
        );
        assert_eq!(info.frames[1].duration_ms, Some(250.0));
        assert_eq!(info.frames[1].disposal.as_deref(), Some("background"));
        assert_eq!(info.frames[0].duration_ms, Some(40.0));
    }

    #[test]
    fn a_default_image_outside_the_animation_is_an_extra_reported_frame() {
        let f0 = pixels::raster_u8(2, 2, 4, vec![10; 16], ColorInfo::default()).unwrap();
        let f1 = pixels::raster_u8(2, 2, 4, vec![20; 16], ColorInfo::default()).unwrap();
        let frames = vec![
            png_io::ApngFrame {
                raster: &f0,
                x: 0,
                y: 0,
                duration_ms: 0.0,
                disposal: "none".into(),
                blend: "source".into(),
            },
            png_io::ApngFrame {
                raster: &f1,
                x: 0,
                y: 0,
                duration_ms: 100.0,
                disposal: "none".into(),
                blend: "source".into(),
            },
        ];
        // `separate_default_image` writes frame 0 as an IDAT that is not part of acTL.
        let bytes =
            png_io::write_animated(2, 2, &frames, 0, true, &PngWriteOptions::default()).unwrap();
        let d = decoder();
        let info = d.inspect_bytes(&bytes, &limits()).unwrap();
        assert_eq!(info.frames.len(), 2, "the default image must be reported");
        assert_eq!(info.frames[0].duration_ms, None, "the still has no timing");
        assert_eq!(info.frames[1].duration_ms, Some(100.0));
        assert!(
            info.variant.contains("default image outside the animation"),
            "{}",
            info.variant
        );
        let dec = d
            .decode_bytes(&bytes, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        assert_eq!(dec.sequence.frames.len(), 2);
        assert!(dec.sequence.frames[0].timing.is_none());
        assert!(dec
            .notes
            .iter()
            .any(|n| n.contains("not part of the animation")));
    }

    #[test]
    fn frame_selection_returns_only_the_requested_indices() {
        let d = decoder();
        let path = fixture("anim_apng_blend_over.png");
        let one = d
            .decode(&path, FrameSelection::Index(2), &limits(), &never_cancel())
            .unwrap();
        assert_eq!(one.sequence.frames.len(), 1);
        assert_eq!(
            one.sequence.frames[0].timing.as_ref().unwrap().duration_ms,
            50.0
        );
        assert!(one.notes.iter().any(|n| n.contains("compositing history")));
        let range = d
            .decode(
                &path,
                FrameSelection::Range { start: 1, end: 3 },
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!(range.sequence.frames.len(), 2);
        assert_eq!(
            d.decode(&path, FrameSelection::Index(9), &limits(), &never_cancel())
                .unwrap_err()
                .code,
            ErrorCode::ParameterOutOfRange
        );
    }

    #[test]
    fn sixteen_bit_apng_is_composited_at_full_precision() {
        let a = pixels::raster_u16(
            2,
            1,
            4,
            vec![65535, 0, 0, 65535, 65535, 0, 0, 65535],
            SamplePrecision::Int16,
            ColorInfo::default(),
        )
        .unwrap();
        let b = pixels::raster_u16(
            1,
            1,
            4,
            vec![0, 65535, 0, 65535],
            SamplePrecision::Int16,
            ColorInfo::default(),
        )
        .unwrap();
        let frames = vec![
            png_io::ApngFrame {
                raster: &a,
                x: 0,
                y: 0,
                duration_ms: 10.0,
                disposal: "none".into(),
                blend: "source".into(),
            },
            png_io::ApngFrame {
                raster: &b,
                x: 1,
                y: 0,
                duration_ms: 10.0,
                disposal: "none".into(),
                blend: "over".into(),
            },
        ];
        let bytes =
            png_io::write_animated(2, 1, &frames, 0, false, &PngWriteOptions::default()).unwrap();
        let dec = decoder()
            .decode_bytes(&bytes, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        assert_eq!(dec.sequence.frames.len(), 2);
        for f in &dec.sequence.frames {
            assert_eq!(f.source_precision, SamplePrecision::Int16);
            assert!(
                matches!(f.samples, Samples::U16(_)),
                "16-bit must not be reduced"
            );
        }
        let Samples::U16(v) = &dec.sequence.frames[1].samples else {
            panic!()
        };
        assert_eq!(&v[0..4], &[65535, 0, 0, 65535], "untouched pixel");
        assert_eq!(&v[4..8], &[0, 65535, 0, 65535], "opaque over replaces");
    }

    #[test]
    fn malformed_inputs_give_structured_errors_and_never_panic() {
        let d = decoder();
        let l = limits();
        // Truncated stream.
        let e = d
            .decode(
                &fixture("malformed_truncated.png"),
                FrameSelection::All,
                &l,
                &never_cancel(),
            )
            .unwrap_err();
        assert!(
            matches!(
                e.code,
                ErrorCode::MalformedInput | ErrorCode::Io | ErrorCode::LimitExceeded
            ),
            "{e:?}"
        );
        // Zero dimensions are malformed, not a limit breach.
        let e = d
            .inspect(&fixture("malformed_zero_dims.png"), &l)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::MalformedInput, "{e:?}");
        // A file that is not a PNG at all.
        let e = d.inspect(&fixture("flat_shapes.gif"), &l).unwrap_err();
        assert_eq!(e.code, ErrorCode::UnrecognizedInput);
        // Random garbage of every length must not panic.
        for n in [0usize, 1, 8, 9, 33, 100] {
            let junk = vec![0x37u8; n];
            let _ = d.inspect_bytes(&junk, &l);
            let _ = d.decode_bytes(&junk, FrameSelection::All, &l, &never_cancel());
        }
    }

    #[test]
    fn limits_fire_at_the_header_before_any_allocation() {
        let d = decoder();
        let l = limits();
        // 200000x200000 RGB declared in a 68-byte file.
        let e = d
            .inspect(&fixture("malformed_huge_dims.png"), &l)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded, "{e:?}");
        assert!(e.suggestion.is_some());
        let e = d
            .decode(
                &fixture("malformed_huge_dims.png"),
                FrameSelection::All,
                &l,
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded);

        // A tight sample limit rejects a legal file before decoding it.
        let tight = ResourceLimits {
            max_samples: 16,
            ..Default::default()
        };
        assert_eq!(
            d.decode(
                &fixture("gradient_gray8_256x32.png"),
                FrameSelection::All,
                &tight,
                &never_cancel()
            )
            .unwrap_err()
            .code,
            ErrorCode::LimitExceeded
        );
        // And a tight frame limit rejects the animation at inspect time.
        let few = ResourceLimits {
            max_frames: 2,
            ..Default::default()
        };
        assert_eq!(
            d.inspect(&fixture("anim_apng_blend_over.png"), &few)
                .unwrap_err()
                .code,
            ErrorCode::LimitExceeded
        );
    }

    #[test]
    fn cancellation_is_honoured_per_frame() {
        let d = decoder();
        let e = d
            .decode(
                &fixture("anim_apng_blend_over.png"),
                FrameSelection::All,
                &limits(),
                &|| true,
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }

    #[test]
    fn fctl_scan_survives_absurd_chunk_lengths() {
        let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
        b.extend_from_slice(&u32::MAX.to_be_bytes());
        b.extend_from_slice(b"fcTL");
        assert!(scan_frame_controls(&b).is_empty());
        b.extend_from_slice(&[0u8; 4]);
        assert!(scan_frame_controls(&b).is_empty());
    }

    #[test]
    fn icc_summary_reports_only_what_it_can_read() {
        // Too short to have a header: nothing is claimed.
        let s = icc_summary(&[0u8; 8]);
        assert!(!s.parseable);
        assert_eq!(s.class, None);
        assert_eq!(s.color_space, None);
        assert_eq!(s.bytes, 8);

        // A minimal, self-consistent v2 header with a `desc` tag.
        let mut p = vec![0u8; 132];
        p[8] = 2;
        p[9] = 0x10;
        p[12..16].copy_from_slice(b"mntr");
        p[16..20].copy_from_slice(b"RGB ");
        p[128..132].copy_from_slice(&1u32.to_be_bytes());
        let tag_off = 144usize;
        p.resize(tag_off, 0);
        p.extend_from_slice(b"desc");
        p.extend_from_slice(&[0, 0, 0, 0]);
        p.extend_from_slice(&5u32.to_be_bytes());
        p.extend_from_slice(b"Test\0");
        let size = p.len() - tag_off;
        // Fix up the tag table entry and the profile size.
        p[132..136].copy_from_slice(b"desc");
        p[136..140].copy_from_slice(&(tag_off as u32).to_be_bytes());
        p[140..144].copy_from_slice(&(size as u32).to_be_bytes());
        let total = p.len() as u32;
        p[0..4].copy_from_slice(&total.to_be_bytes());
        let s = icc_summary(&p);
        assert!(s.parseable);
        assert_eq!(s.class.as_deref(), Some("mntr"));
        assert_eq!(s.color_space.as_deref(), Some("RGB "));
        assert_eq!(s.version.as_deref(), Some("2.1"));
        assert_eq!(s.description.as_deref(), Some("Test"));
    }

    #[test]
    fn metadata_blocks_and_density_reach_image_info() {
        let src = pixels::raster_u8(4, 4, 1, vec![7; 16], ColorInfo::default()).unwrap();
        let opts = PngWriteOptions {
            icc: Some(b"not-a-real-profile".to_vec()),
            exif: Some(b"II*\0\x08\0\0\0".to_vec()),
            xmp: Some(b"<x:xmpmeta/>".to_vec()),
            text: vec![("Author".into(), "tests".into())],
            density: Some(do_types::geometry::Density {
                x: 300.0,
                y: 300.0,
                unit: do_types::geometry::DensityUnit::PerInch,
            }),
            ..Default::default()
        };
        let bytes = png_io::write(&src, &opts).unwrap();
        let info = decoder().inspect_bytes(&bytes, &limits()).unwrap();
        let kinds: Vec<MetadataKind> = info.metadata.iter().map(|m| m.kind).collect();
        assert!(kinds.contains(&MetadataKind::Icc));
        assert!(kinds.contains(&MetadataKind::Exif));
        assert!(kinds.contains(&MetadataKind::Xmp));
        assert!(kinds.contains(&MetadataKind::NativeText));
        assert!(info.density.is_some());
        // The ICC blob is not a real profile: it must not be claimed as parseable.
        assert!(!info.icc.as_ref().unwrap().parseable);
    }

    #[test]
    fn handles_recognises_both_still_and_animated_png() {
        let src = pixels::raster_u8(2, 2, 1, vec![1, 2, 3, 4], ColorInfo::default()).unwrap();
        let still = png_io::write(&src, &PngWriteOptions::default()).unwrap();
        assert!(handles(&still));
        let f = pixels::raster_u8(2, 2, 1, vec![1, 2, 3, 4], ColorInfo::default()).unwrap();
        let anim = png_io::write_animated(
            2,
            2,
            &[png_io::ApngFrame {
                raster: &f,
                x: 0,
                y: 0,
                duration_ms: 10.0,
                disposal: "none".into(),
                blend: "source".into(),
            }],
            0,
            false,
            &PngWriteOptions::default(),
        )
        .unwrap();
        assert!(handles(&anim));
        assert!(!handles(b"GIF89a"));
    }
}
