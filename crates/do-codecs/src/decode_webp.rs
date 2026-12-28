//! WebP decoding through libwebp (`libwebp-sys`, statically linked).
//!
//! # What this adapter guarantees
//!
//! * [`WebpDecoder::inspect`] never decodes pixels. It reads the bitstream header through
//!   [`ffi_webp::features`], walks the RIFF container in safe Rust for the canvas size,
//!   animation frame rectangles, per-frame durations, blend/dispose methods and the loop
//!   count, and reads ICC/EXIF/XMP with [`ffi_webp::read_metadata`].
//! * [`WebpDecoder::decode`] returns **every** selected frame composited to the full
//!   canvas. An animation is never reduced to its first frame: the selection is resolved
//!   against the real frame count and a partial selection is recorded in
//!   [`Decoded::notes`].
//! * **Alpha is straight (unassociated).** libwebp's animation decoder is driven in
//!   `MODE_RGBA` and `WebPDecodeRGBAInto` is likewise unassociated, so no un-premultiply
//!   step is needed or performed. Every decode records this in its notes.
//! * WebP is an 8-bit RGB(A) format, so samples are always [`SamplePrecision::Int8`]; there
//!   is no precision to lose and none is invented.
//! * Resource limits are enforced from the **header** dimensions and the container's frame
//!   count, before any pixel buffer is allocated.
//!
//! # Why the container is walked here
//!
//! `ffi_webp` keeps its `WebPDemuxer` wrapper private and only exposes the pixel-producing
//! [`ffi_webp::decode_animation`]. Reading the ANMF rectangles and durations therefore
//! needs either a new FFI entry point or a container walk; the walk is pure safe Rust over
//! a well-specified byte layout, so it is done here (see [`WebpContainer`]).

use crate::api::{check_cancel, Decoded, Decoder, FrameSelection, MetadataBlobs};
use crate::ffi_webp;
use crate::limits;
use do_raster::{ColorInfo, FrameTiming, Raster, RasterSequence, Samples};
use do_types::capability::{EngineInfo, EngineKind, MetadataKind, PixelModel, ResourceLimits};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::inspect::{AlphaMode, ChromaSubsampling, FrameInfo, ImageInfo, MetadataBlock};
use std::path::Path;

/// SPDX licence of libwebp as bundled.
pub const LIBWEBP_LICENSE: &str = "BSD-3-Clause";

// ---------------------------------------------------------------------------------------
// Container walk (safe, no pixel decoding)
// ---------------------------------------------------------------------------------------

/// One `ANMF` frame header as stored in the container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebpFrameHeader {
    /// Canvas offset x, in pixels (the container stores it in units of two pixels).
    pub x: u32,
    /// Canvas offset y, in pixels.
    pub y: u32,
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Frame duration in milliseconds, as stored.
    pub duration_ms: u32,
    /// Blend method: `true` means alpha-blend over the canvas ("over"), `false` means the
    /// frame replaces the rectangle including its alpha ("source").
    pub blend_over: bool,
    /// Disposal: `true` means the rectangle is cleared to transparent after presentation.
    pub dispose_background: bool,
}

impl WebpFrameHeader {
    /// Blend method name used by [`FrameInfo::blend`].
    pub fn blend_name(self) -> &'static str {
        if self.blend_over {
            "over"
        } else {
            "source"
        }
    }
    /// Disposal name used by [`FrameInfo::disposal`].
    pub fn dispose_name(self) -> &'static str {
        if self.dispose_background {
            "background"
        } else {
            "none"
        }
    }
}

/// Everything the RIFF container declares, read without decoding pixels.
#[derive(Debug, Clone, Default)]
pub struct WebpContainer {
    /// Canvas size from `VP8X`, when an extended container is present.
    pub canvas: Option<(u32, u32)>,
    /// `VP8X` alpha flag.
    pub vp8x_alpha: bool,
    /// `VP8X` animation flag.
    pub vp8x_animation: bool,
    /// `VP8X` ICC flag.
    pub vp8x_icc: bool,
    /// `VP8X` EXIF flag.
    pub vp8x_exif: bool,
    /// `VP8X` XMP flag.
    pub vp8x_xmp: bool,
    /// Loop count from `ANIM` (0 = forever).
    pub loop_count: Option<u32>,
    /// Background colour from `ANIM`, BGRA packed, for reporting only.
    pub background: Option<u32>,
    /// `ANMF` frame headers in container order.
    pub frames: Vec<WebpFrameHeader>,
    /// True when at least one still bitstream chunk is lossy (`VP8 `).
    pub saw_lossy: bool,
    /// True when at least one still bitstream chunk is lossless (`VP8L`).
    pub saw_lossless: bool,
}

fn u24_le(b: &[u8]) -> u32 {
    u32::from(b[0]) | (u32::from(b[1]) << 8) | (u32::from(b[2]) << 16)
}

impl WebpContainer {
    /// Parse the RIFF structure. Returns a structured error for anything that is not a
    /// WebP container; never panics and never allocates per pixel.
    pub fn parse(bytes: &[u8]) -> DoResult<Self> {
        if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                "this file does not start with a RIFF/WEBP container header",
            ));
        }
        let riff_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        // The RIFF size counts everything after the 8-byte RIFF header. Clamp to the real
        // file so a lying header cannot drive reads past the buffer.
        let end = riff_size
            .checked_add(8)
            .map(|e| e.min(bytes.len()))
            .unwrap_or(bytes.len());
        let mut out = Self::default();
        let mut pos = 12usize;
        while pos + 8 <= end {
            let fourcc = &bytes[pos..pos + 4];
            let size = u32::from_le_bytes([
                bytes[pos + 4],
                bytes[pos + 5],
                bytes[pos + 6],
                bytes[pos + 7],
            ]) as usize;
            let body = pos + 8;
            if size > end.saturating_sub(body) {
                // Truncated final chunk: stop, keeping what was already parsed.
                break;
            }
            let payload = &bytes[body..body + size];
            match fourcc {
                b"VP8X" if payload.len() >= 10 => {
                    let flags = payload[0];
                    out.vp8x_icc = flags & 0x20 != 0;
                    out.vp8x_alpha = flags & 0x10 != 0;
                    out.vp8x_exif = flags & 0x08 != 0;
                    out.vp8x_xmp = flags & 0x04 != 0;
                    out.vp8x_animation = flags & 0x02 != 0;
                    out.canvas = Some((u24_le(&payload[4..7]) + 1, u24_le(&payload[7..10]) + 1));
                }
                b"ANIM" if payload.len() >= 6 => {
                    out.background = Some(u32::from_le_bytes([
                        payload[0], payload[1], payload[2], payload[3],
                    ]));
                    out.loop_count = Some(u32::from(u16::from_le_bytes([payload[4], payload[5]])));
                }
                b"ANMF" if payload.len() >= 16 => {
                    let flags = payload[15];
                    out.frames.push(WebpFrameHeader {
                        // Offsets are stored divided by two.
                        x: u24_le(&payload[0..3]) * 2,
                        y: u24_le(&payload[3..6]) * 2,
                        width: u24_le(&payload[6..9]) + 1,
                        height: u24_le(&payload[9..12]) + 1,
                        duration_ms: u24_le(&payload[12..15]),
                        // Bit 1 set = "do not blend" (source); clear = alpha blend (over).
                        blend_over: flags & 0x02 == 0,
                        // Bit 0 set = dispose to background.
                        dispose_background: flags & 0x01 != 0,
                    });
                    // The sub-chunks of an ANMF frame are nested inside its payload; walk
                    // them so the lossy/lossless mix of an animation is reported honestly.
                    let mut sub = 16usize;
                    while sub + 8 <= payload.len() {
                        let sc = &payload[sub..sub + 4];
                        let ss = u32::from_le_bytes([
                            payload[sub + 4],
                            payload[sub + 5],
                            payload[sub + 6],
                            payload[sub + 7],
                        ]) as usize;
                        if sc == b"VP8 " {
                            out.saw_lossy = true;
                        } else if sc == b"VP8L" {
                            out.saw_lossless = true;
                        }
                        match ss.checked_add(ss & 1).and_then(|p| sub.checked_add(8 + p)) {
                            Some(next) if next > sub => sub = next,
                            _ => break,
                        }
                    }
                }
                b"VP8 " => out.saw_lossy = true,
                b"VP8L" => out.saw_lossless = true,
                _ => {}
            }
            // Chunks are padded to an even length.
            match size.checked_add(size & 1).and_then(|p| body.checked_add(p)) {
                Some(next) if next > pos => pos = next,
                _ => break,
            }
        }
        Ok(out)
    }

    /// Frame count declared by the container (1 for a still).
    pub fn frame_count(&self) -> u32 {
        if self.frames.is_empty() {
            1
        } else {
            self.frames.len() as u32
        }
    }

    /// Bitstream description for [`ImageInfo::variant`].
    pub fn bitstream_name(&self) -> &'static str {
        match (self.saw_lossy, self.saw_lossless) {
            (true, true) => "mixed lossy VP8 / lossless VP8L",
            (true, false) => "lossy VP8",
            (false, true) => "lossless VP8L",
            (false, false) => "unknown bitstream",
        }
    }
}

// ---------------------------------------------------------------------------------------
// Decoder
// ---------------------------------------------------------------------------------------

/// The libwebp decoding adapter for [`Format::Webp`].
#[derive(Debug, Clone, Default)]
pub struct WebpDecoder;

impl WebpDecoder {
    /// Construct the adapter. libwebp is linked statically, so there is nothing to locate.
    pub fn new() -> Self {
        Self
    }

    /// Version string combining the decode and demux libraries actually linked in.
    pub fn version(&self) -> String {
        format!(
            "{} (demux {})",
            ffi_webp::decoder_version(),
            ffi_webp::demux_version()
        )
    }

    fn read_file(path: &Path) -> DoResult<Vec<u8>> {
        std::fs::read(path).map_err(|e| {
            DoError::io(format!("could not read {}: {e}", path.display()))
                .with_detail(path.display().to_string())
        })
    }

    /// Header facts plus the container walk, with the dimension limit already applied.
    fn header(
        bytes: &[u8],
        limits: &ResourceLimits,
    ) -> DoResult<(ffi_webp::WebpFeatures, WebpContainer)> {
        let f = ffi_webp::features(bytes)?;
        let c = WebpContainer::parse(bytes)?;
        // Prefer the VP8X canvas when present: for an animation the still-header size is
        // the first frame's, not the canvas.
        let (w, h) = c.canvas.unwrap_or((f.width, f.height));
        limits::check_dimensions(u64::from(w), u64::from(h), limits)?;
        if f.has_animation || c.vp8x_animation {
            limits::check_frames(u64::from(c.frame_count()), limits)?;
        }
        Ok((f, c))
    }

    fn metadata(bytes: &[u8], limits: &ResourceLimits) -> (MetadataBlobs, Vec<String>) {
        let mut warnings = Vec::new();
        let blobs = match ffi_webp::read_metadata(bytes) {
            Ok(b) => b,
            Err(e) => {
                warnings.push(format!(
                    "the metadata chunks could not be read: {}",
                    e.message
                ));
                return (MetadataBlobs::default(), warnings);
            }
        };
        // Drop any blob that breaches the metadata limit rather than carrying it forward,
        // and say so.
        let mut kept = MetadataBlobs::default();
        let mut take = |slot: Option<Vec<u8>>, what: &str| -> Option<Vec<u8>> {
            let v = slot?;
            match limits::check_metadata_bytes(v.len() as u64, limits, what) {
                Ok(()) => Some(v),
                Err(e) => {
                    warnings.push(e.message);
                    None
                }
            }
        };
        kept.icc = take(blobs.icc, "WebP ICC profile");
        kept.exif = take(blobs.exif, "WebP EXIF block");
        kept.xmp = take(blobs.xmp, "WebP XMP packet");
        (kept, warnings)
    }

    fn build_info(
        bytes: &[u8],
        f: ffi_webp::WebpFeatures,
        c: &WebpContainer,
        blobs: &MetadataBlobs,
        mut warnings: Vec<String>,
    ) -> ImageInfo {
        let (width, height) = c.canvas.unwrap_or((f.width, f.height));
        let animated = f.has_animation || c.vp8x_animation;
        let has_alpha = f.has_alpha || c.vp8x_alpha;
        let channels: u8 = if has_alpha { 4 } else { 3 };

        // Per-frame descriptions. A still is one full-canvas frame with no timing.
        let frames: Vec<FrameInfo> = if animated && !c.frames.is_empty() {
            c.frames
                .iter()
                .enumerate()
                .map(|(i, fr)| FrameInfo {
                    index: i as u32,
                    width: fr.width,
                    height: fr.height,
                    x: fr.x,
                    y: fr.y,
                    duration_ms: Some(f64::from(fr.duration_ms)),
                    disposal: Some(fr.dispose_name().to_string()),
                    blend: Some(fr.blend_name().to_string()),
                })
                .collect()
        } else {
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
        };

        if animated && c.frames.is_empty() {
            warnings.push(
                "the container is flagged as animated but declares no ANMF frames".to_string(),
            );
        }
        if c.saw_lossy && c.saw_lossless {
            warnings.push(
                "this file mixes lossy and lossless frames; re-encoding cannot preserve both exactly"
                    .to_string(),
            );
        }
        if c.vp8x_icc && blobs.icc.is_none() {
            warnings.push(
                "the VP8X header advertises an ICC profile but no ICCP chunk was read".to_string(),
            );
        }

        let metadata: Vec<MetadataBlock> = [
            (MetadataKind::Icc, blobs.icc.as_ref()),
            (MetadataKind::Exif, blobs.exif.as_ref()),
            (MetadataKind::Xmp, blobs.xmp.as_ref()),
        ]
        .into_iter()
        .filter_map(|(kind, v)| {
            v.map(|v| MetadataBlock {
                kind,
                bytes: v.len() as u32,
                preview: Vec::new(),
            })
        })
        .collect();

        let mut variant = format!("{}, 8-bit ", c.bitstream_name());
        variant.push_str(if has_alpha { "RGBA" } else { "RGB" });
        if animated {
            variant.push_str(&format!(", animated, {} frame(s)", c.frame_count()));
            if let Some(l) = c.loop_count {
                variant.push_str(&if l == 0 {
                    ", loops forever".to_string()
                } else {
                    format!(", loops {l}x")
                });
            }
        }

        ImageInfo {
            format: Format::Webp,
            variant,
            inspected_by: EngineId::Libwebp,
            width,
            height,
            // WebP has no native orientation or density field; both can only travel inside
            // the EXIF block, which this adapter carries verbatim without parsing.
            orientation: None,
            density: None,
            pixel_model: if has_alpha {
                PixelModel::Rgba
            } else {
                PixelModel::Rgb
            },
            channels,
            precision: do_types::capability::SamplePrecision::Int8,
            alpha: if has_alpha {
                AlphaMode::Straight
            } else {
                AlphaMode::None
            },
            icc: None,
            cicp: None,
            // Lossy WebP is always 4:2:0; lossless VP8L stores RGB directly.
            chroma: if c.saw_lossy {
                Some(ChromaSubsampling::Yuv420)
            } else {
                None
            },
            progressive: false,
            frames,
            is_animation: animated,
            loop_count: if animated {
                c.loop_count.or(Some(0))
            } else {
                None
            },
            layers: None,
            hdr_signaled: false,
            file_size: bytes.len() as u64,
            file_digest: crate::digest_hex(bytes),
            metadata,
            jxl_reconstruction_eligible: false,
            warnings,
        }
    }
}

impl Decoder for WebpDecoder {
    fn probe(&self) -> EngineInfo {
        EngineInfo {
            id: EngineId::Libwebp,
            name: "libwebp".to_string(),
            version: self.version(),
            kind: EngineKind::InProcess,
            license: LIBWEBP_LICENSE.to_string(),
            // Statically linked: if this binary runs, libwebp is present.
            available: true,
            unavailable_reason: None,
            path: None,
        }
    }

    fn inspect(&self, path: &Path, limits: &ResourceLimits) -> DoResult<ImageInfo> {
        let bytes = Self::read_file(path)?;
        let (f, c) = Self::header(&bytes, limits)?;
        let (blobs, warnings) = Self::metadata(&bytes, limits);
        Ok(Self::build_info(&bytes, f, &c, &blobs, warnings))
    }

    fn decode(
        &self,
        path: &Path,
        frame: FrameSelection,
        limits: &ResourceLimits,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Decoded> {
        check_cancel(cancel)?;
        let bytes = Self::read_file(path)?;
        let (f, c) = Self::header(&bytes, limits)?;
        let (blobs, warnings) = Self::metadata(&bytes, limits);
        let info = Self::build_info(&bytes, f, &c, &blobs, warnings);
        let animated = info.is_animation;
        let has_alpha = info.channels == 4;
        let (width, height) = (info.width, info.height);

        let mut notes = vec![
            "alpha is straight (unassociated) as decoded by libwebp; no un-premultiply step was applied"
                .to_string(),
        ];

        // Limits are enforced from the header, before libwebp allocates anything.
        let count = if animated { c.frame_count() } else { 1 };
        limits::check_sequence(
            u64::from(width),
            u64::from(height),
            4,
            1,
            u64::from(count),
            limits,
        )?;

        let color = ColorInfo {
            icc: blobs.icc.clone(),
            cicp: None,
            linear: false,
            hdr_peak_nits: None,
        };

        let sequence = if animated {
            let anim = ffi_webp::decode_animation(&bytes, cancel)?;
            let real = anim.frames.len() as u32;
            if real != count {
                notes.push(format!(
                    "the container declares {count} frame(s); libwebp produced {real}"
                ));
            }
            let (start, end) = frame.resolve(real)?;
            if start != 0 || end != real {
                notes.push(format!(
                    "frames {start}..{end} of {real} were decoded; the rest were not read"
                ));
            }
            notes.push(
                "each frame is composited onto the full canvas by libwebp; the stored sub-rectangles are reported in ImageInfo::frames"
                    .to_string(),
            );
            let mut frames = Vec::with_capacity((end - start) as usize);
            for i in start..end {
                check_cancel(cancel)?;
                let src = &anim.frames[i as usize];
                let mut r = Self::raster_from_rgba(
                    src.rgba.clone(),
                    anim.canvas_width,
                    anim.canvas_height,
                    has_alpha,
                    &color,
                )?;
                let stored = c.frames.get(i as usize);
                r.timing = Some(FrameTiming {
                    duration_ms: src.duration_ms,
                    disposal: stored
                        .map(|s| s.dispose_name().to_string())
                        .unwrap_or_else(|| src.dispose.clone()),
                    blend: stored
                        .map(|s| s.blend_name().to_string())
                        .unwrap_or_else(|| src.blend.clone()),
                    // The samples are full-canvas, so the composited frame's origin is the
                    // canvas origin. The stored rectangle lives in `ImageInfo::frames`.
                    x: 0,
                    y: 0,
                });
                frames.push(r);
            }
            RasterSequence {
                canvas_width: anim.canvas_width,
                canvas_height: anim.canvas_height,
                frames,
                is_animation: true,
                loop_count: anim.loop_count,
            }
        } else {
            // A still container holds exactly one image; any index other than 0 is an
            // explicit error rather than a silent substitution.
            let (start, end) = frame.resolve(1)?;
            debug_assert_eq!((start, end), (0, 1));
            check_cancel(cancel)?;
            let rgba = ffi_webp::decode_rgba(&bytes, width, height)?;
            let r = Self::raster_from_rgba(rgba, width, height, has_alpha, &color)?;
            crate::pixels::single(r)
        };

        if !has_alpha {
            notes.push(
                "the source declares no alpha channel; libwebp's fully opaque alpha plane was dropped without changing any colour sample"
                    .to_string(),
            );
        }

        Ok(Decoded {
            sequence,
            info,
            metadata: blobs,
            decoded_by: EngineId::Libwebp,
            // WebP never carries JPEG reconstruction data.
            source_jpeg: None,
            notes,
        })
    }
}

impl WebpDecoder {
    /// Wrap libwebp's RGBA8 canvas as a [`Raster`], dropping the constant-opaque alpha
    /// plane when the container declares no alpha channel.
    fn raster_from_rgba(
        rgba: Vec<u8>,
        width: u32,
        height: u32,
        has_alpha: bool,
        color: &ColorInfo,
    ) -> DoResult<Raster> {
        let expected = width as usize * height as usize * 4;
        if rgba.len() != expected {
            return Err(DoError::internal(format!(
                "libwebp returned {} bytes for a {width}x{height} RGBA canvas, {expected} expected",
                rgba.len()
            )));
        }
        if has_alpha {
            Raster::new(
                width,
                height,
                4,
                PixelModel::Rgba,
                AlphaMode::Straight,
                do_types::capability::SamplePrecision::Int8,
                Samples::U8(rgba),
                color.clone(),
            )
        } else {
            let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
            for px in rgba.chunks_exact(4) {
                rgb.extend_from_slice(&px[..3]);
            }
            Raster::new(
                width,
                height,
                3,
                PixelModel::Rgb,
                AlphaMode::None,
                do_types::capability::SamplePrecision::Int8,
                Samples::U8(rgb),
                color.clone(),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::never_cancel;
    use std::path::PathBuf;

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/generated")
            .join(name)
    }

    fn limits() -> ResourceLimits {
        ResourceLimits::default()
    }

    #[test]
    fn probe_reports_the_linked_library_version() {
        let p = WebpDecoder::new().probe();
        assert_eq!(p.id, EngineId::Libwebp);
        assert_eq!(p.kind, EngineKind::InProcess);
        assert_eq!(p.license, "BSD-3-Clause");
        assert!(p.available);
        // Version is probed, never hard-coded: it must contain the demux version too.
        assert!(p.version.contains(&ffi_webp::decoder_version()), "{p:?}");
        assert!(p.version.contains(&ffi_webp::demux_version()), "{p:?}");
    }

    #[test]
    fn inspect_a_lossy_still_without_decoding_pixels() {
        let info = WebpDecoder::new()
            .inspect(&fixture("webp_lossy_q80.webp"), &limits())
            .unwrap();
        assert_eq!(info.format, Format::Webp);
        assert_eq!(info.inspected_by, EngineId::Libwebp);
        assert!(info.width > 0 && info.height > 0);
        assert!(!info.is_animation);
        assert_eq!(info.frames.len(), 1);
        assert_eq!(info.precision, do_types::capability::SamplePrecision::Int8);
        assert!(info.variant.contains("lossy VP8"), "{}", info.variant);
        // Lossy WebP is always 4:2:0.
        assert_eq!(info.chroma, Some(ChromaSubsampling::Yuv420));
        assert_eq!(
            info.file_size,
            std::fs::metadata(fixture("webp_lossy_q80.webp"))
                .unwrap()
                .len()
        );
        assert!(!info.jxl_reconstruction_eligible);
    }

    #[test]
    fn inspect_a_lossless_alpha_still() {
        let info = WebpDecoder::new()
            .inspect(&fixture("webp_lossless_alpha.webp"), &limits())
            .unwrap();
        assert!(info.variant.contains("lossless VP8L"), "{}", info.variant);
        assert_eq!(info.channels, 4);
        assert_eq!(info.alpha, AlphaMode::Straight);
        assert_eq!(info.pixel_model, PixelModel::Rgba);
        assert_eq!(info.chroma, None, "VP8L is not chroma-subsampled");
    }

    #[test]
    fn inspect_reports_animation_structure_from_the_container_only() {
        let info = WebpDecoder::new()
            .inspect(&fixture("anim_webp.webp"), &limits())
            .unwrap();
        assert!(info.is_animation);
        assert!(
            info.frames.len() > 1,
            "expected several frames, got {}",
            info.frames.len()
        );
        assert!(info.loop_count.is_some());
        for f in &info.frames {
            assert!(f.duration_ms.is_some(), "every animation frame has timing");
            assert!(f.width > 0 && f.height > 0);
            assert!(f.x + f.width <= info.width);
            assert!(f.y + f.height <= info.height);
            assert!(matches!(f.blend.as_deref(), Some("over") | Some("source")));
            assert!(matches!(
                f.disposal.as_deref(),
                Some("none") | Some("background")
            ));
        }
    }

    #[test]
    fn container_frame_headers_match_libwebps_own_decode() {
        // The safe container walk must agree with the demuxer libwebp drives internally.
        let bytes = std::fs::read(fixture("anim_webp.webp")).unwrap();
        let c = WebpContainer::parse(&bytes).unwrap();
        let anim = ffi_webp::decode_animation(&bytes, &never_cancel()).unwrap();
        assert_eq!(c.frames.len(), anim.frames.len());
        assert_eq!(c.canvas, Some((anim.canvas_width, anim.canvas_height)));
        assert_eq!(c.loop_count, Some(anim.loop_count));
        for (a, b) in c.frames.iter().zip(anim.frames.iter()) {
            assert_eq!((a.x, a.y, a.width, a.height), b.rect);
            assert_eq!(a.blend_name(), b.blend);
            assert_eq!(a.dispose_name(), b.dispose);
        }
    }

    #[test]
    fn decode_still_produces_source_precision_samples() {
        let d = WebpDecoder::new();
        let out = d
            .decode(
                &fixture("webp_lossless_alpha.webp"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!(out.decoded_by, EngineId::Libwebp);
        assert_eq!(out.sequence.frames.len(), 1);
        let r = out.first().unwrap();
        assert_eq!(r.channels, 4);
        assert_eq!(r.alpha, AlphaMode::Straight);
        assert_eq!(r.samples.format(), do_types::preview::SampleFormat::U8);
        assert_eq!(r.samples.len(), (r.width * r.height * 4) as usize);
        assert!(out.source_jpeg.is_none());
        assert!(
            out.notes.iter().any(|n| n.contains("straight")),
            "alpha association must be stated: {:?}",
            out.notes
        );
    }

    #[test]
    fn decode_of_a_still_without_alpha_drops_only_the_opaque_plane() {
        let out = WebpDecoder::new()
            .decode(
                &fixture("webp_lossy_q80.webp"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        let r = out.first().unwrap();
        assert_eq!(r.channels, 3);
        assert_eq!(r.model, PixelModel::Rgb);
        assert_eq!(r.alpha, AlphaMode::None);
        // Cross-check against the raw RGBA libwebp produced: the RGB triples must match.
        let bytes = std::fs::read(fixture("webp_lossy_q80.webp")).unwrap();
        let f = ffi_webp::features(&bytes).unwrap();
        let rgba = ffi_webp::decode_rgba(&bytes, f.width, f.height).unwrap();
        let expect: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| p[..3].to_vec()).collect();
        assert_eq!(r.samples, Samples::U8(expect));
    }

    #[test]
    fn decode_animation_returns_every_frame_with_timing() {
        let out = WebpDecoder::new()
            .decode(
                &fixture("anim_webp.webp"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        assert!(out.sequence.is_animation);
        assert_eq!(out.sequence.frames.len(), out.info.frames.len());
        assert!(out.sequence.frames.len() > 1);
        for f in &out.sequence.frames {
            // Every frame is composited to the canvas.
            assert_eq!(f.width, out.sequence.canvas_width);
            assert_eq!(f.height, out.sequence.canvas_height);
            let t = f.timing.as_ref().expect("animation frames carry timing");
            assert!(t.duration_ms > 0.0, "duration must come from the container");
        }
        // Durations must agree with what the container declares.
        let declared: Vec<f64> = out
            .info
            .frames
            .iter()
            .map(|f| f.duration_ms.unwrap())
            .collect();
        let decoded: Vec<f64> = out
            .sequence
            .frames
            .iter()
            .map(|f| f.timing.as_ref().unwrap().duration_ms)
            .collect();
        assert_eq!(declared, decoded);
    }

    #[test]
    fn an_animation_is_never_silently_reduced_to_one_frame() {
        let out = WebpDecoder::new()
            .decode(
                &fixture("anim_webp.webp"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        assert!(out.sequence.frames.len() > 1);
        // `into_single` is the only way to get one frame and it refuses.
        let e = out.into_single().unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.message.contains("frames"), "{e:?}");
    }

    #[test]
    fn an_explicit_frame_selection_is_honoured_and_recorded() {
        let d = WebpDecoder::new();
        let all = d
            .decode(
                &fixture("anim_webp.webp"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        let n = all.sequence.frames.len() as u32;
        let one = d
            .decode(
                &fixture("anim_webp.webp"),
                FrameSelection::Index(1),
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!(one.sequence.frames.len(), 1);
        assert_eq!(
            one.sequence.frames[0].samples,
            all.sequence.frames[1].samples
        );
        assert!(
            one.notes.iter().any(|s| s.contains("of")),
            "a partial selection must be recorded: {:?}",
            one.notes
        );
        // Out-of-range selections are refused, not clamped.
        let e = d
            .decode(
                &fixture("anim_webp.webp"),
                FrameSelection::Index(n + 5),
                &limits(),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::ParameterOutOfRange);
    }

    #[test]
    fn malformed_input_gives_a_structured_error_and_never_panics() {
        let d = WebpDecoder::new();
        let l = limits();
        let e = d
            .inspect(&fixture("malformed_garbage.webp"), &l)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::MalformedInput);
        let e = d
            .decode(
                &fixture("malformed_garbage.webp"),
                FrameSelection::All,
                &l,
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::MalformedInput);
        // A path that does not exist is an I/O error, not a panic.
        assert_eq!(
            d.inspect(&fixture("no_such_file.webp"), &l)
                .unwrap_err()
                .code,
            ErrorCode::Io
        );
    }

    #[test]
    fn container_parser_survives_hostile_byte_patterns() {
        // Not a RIFF file at all.
        assert_eq!(
            WebpContainer::parse(b"not a webp").unwrap_err().code,
            ErrorCode::MalformedInput
        );
        assert_eq!(
            WebpContainer::parse(&[]).unwrap_err().code,
            ErrorCode::MalformedInput
        );
        // A RIFF header that lies about its size, and a chunk that claims 4 GiB.
        let mut hostile = Vec::new();
        hostile.extend_from_slice(b"RIFF");
        hostile.extend_from_slice(&u32::MAX.to_le_bytes());
        hostile.extend_from_slice(b"WEBP");
        hostile.extend_from_slice(b"VP8X");
        hostile.extend_from_slice(&u32::MAX.to_le_bytes());
        hostile.extend_from_slice(&[0u8; 4]);
        let c = WebpContainer::parse(&hostile).unwrap();
        assert!(c.canvas.is_none(), "a truncated VP8X must be ignored");
        // A zero-size chunk must not spin forever.
        let mut zero = Vec::new();
        zero.extend_from_slice(b"RIFF");
        zero.extend_from_slice(&12u32.to_le_bytes());
        zero.extend_from_slice(b"WEBP");
        zero.extend_from_slice(b"ANIM");
        zero.extend_from_slice(&0u32.to_le_bytes());
        assert!(WebpContainer::parse(&zero).is_ok());
    }

    #[test]
    fn limits_fire_from_the_header_before_any_allocation() {
        let d = WebpDecoder::new();
        let tiny_dim = ResourceLimits {
            max_dimension: 4,
            ..Default::default()
        };
        let e = d
            .inspect(&fixture("webp_lossy_q80.webp"), &tiny_dim)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded);

        let tiny_frames = ResourceLimits {
            max_frames: 1,
            ..Default::default()
        };
        let e = d
            .inspect(&fixture("anim_webp.webp"), &tiny_frames)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded);

        // The sample budget is checked before libwebp is asked for pixels.
        let tiny_bytes = ResourceLimits {
            max_decompressed_bytes: 64,
            ..Default::default()
        };
        let e = d
            .decode(
                &fixture("webp_lossy_q80.webp"),
                FrameSelection::All,
                &tiny_bytes,
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded);
    }

    #[test]
    fn cancellation_is_reported_as_canceled() {
        let e = WebpDecoder::new()
            .decode(
                &fixture("anim_webp.webp"),
                FrameSelection::All,
                &limits(),
                &|| true,
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }

    #[test]
    fn metadata_blobs_are_carried_verbatim_and_summarised() {
        // Build a container with known metadata, then read it back through the adapter.
        let src = vec![9u8; 8 * 8 * 4];
        let req = ffi_webp::WebpConfigRequest {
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
        let still = ffi_webp::encode_still(&src, 8, 8, &req).unwrap();
        let blobs = MetadataBlobs {
            icc: Some(b"icc-profile-bytes".to_vec()),
            exif: Some(b"II*\0\x08\0\0\0".to_vec()),
            xmp: Some(b"<x:xmpmeta/>".to_vec()),
            iptc: None,
            native_text: Vec::new(),
        };
        let (with_meta, _) = ffi_webp::attach_metadata(&still, &blobs).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("meta.webp");
        std::fs::write(&p, &with_meta).unwrap();

        let out = WebpDecoder::new()
            .decode(&p, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        assert_eq!(
            out.metadata.icc.as_deref(),
            Some(b"icc-profile-bytes".as_ref())
        );
        assert_eq!(
            out.metadata.exif.as_deref(),
            Some(b"II*\0\x08\0\0\0".as_ref())
        );
        assert_eq!(out.metadata.xmp.as_deref(), Some(b"<x:xmpmeta/>".as_ref()));
        assert_eq!(out.info.metadata.len(), 3);
        // The ICC bytes travel with the raster's colour information as well.
        assert_eq!(
            out.first().unwrap().color.icc.as_deref(),
            Some(b"icc-profile-bytes".as_ref())
        );

        // An over-tight metadata limit drops the blob and says so instead of failing.
        let strict = ResourceLimits {
            max_metadata_bytes: 4,
            ..Default::default()
        };
        let info = WebpDecoder::new().inspect(&p, &strict).unwrap();
        assert!(info.metadata.is_empty());
        for what in ["ICC profile", "EXIF block", "XMP packet"] {
            assert!(
                info.warnings
                    .iter()
                    .any(|s| s.contains(what) && s.contains("metadata limit")),
                "a dropped {what} must be reported: {:?}",
                info.warnings
            );
        }
        // Dropping the ICC blob must also surface the VP8X/chunk disagreement.
        assert!(info
            .warnings
            .iter()
            .any(|s| s.contains("VP8X header advertises an ICC profile")));
    }
}
