//! GIF decoding through the `gif` crate.
//!
//! # Full animation support
//!
//! GIF is an animation container, and this adapter treats it as one:
//!
//! * the logical screen (canvas) size comes from the screen descriptor, not from frame 0;
//! * every frame's sub-rectangle is composited onto that canvas;
//! * the global colour table and any per-frame local colour table are both honoured (the
//!   `gif` crate applies them when the output is RGBA);
//! * the transparent colour index makes those pixels fully transparent, which is exactly
//!   source-over compositing with 1-bit alpha;
//! * per-frame delays are stored by GIF in hundredths of a second and are converted
//!   exactly (`delay * 10` ms — no rounding, no invented minimum);
//! * disposal methods `Any`/`Keep` → `none`, `Background` → `background`,
//!   `Previous` → `previous` are applied *after* each frame is presented;
//! * the loop count comes from the `NETSCAPE2.0` application extension.
//!
//! `decode` never returns only the first frame, and never flattens an animation.
//!
//! # Inspection without pixels
//!
//! [`GifDecoder::inspect`] enables the `gif` crate's `skip_frame_decoding` mode, so the
//! frame descriptors, graphic-control extensions and the loop extension are parsed while
//! the LZW image data is skipped rather than inflated. Dimensions and the frame count are
//! checked against [`ResourceLimits`] before `decode` allocates any canvas.
//!
//! # What GIF cannot carry
//!
//! GIF is ≤ 256 colours per frame and has 1-bit transparency; there is no partial alpha, no
//! 16-bit precision, and no blend operator. Those facts are reported in the variant string
//! and in the decode notes rather than being papered over.

use crate::api::{check_cancel, Decoded, Decoder, MetadataBlobs};
use crate::context::CodecContext;
use crate::decode_png::icc_summary;
use crate::limits;
use crate::pixels::Compositor;
use crate::FrameSelection;
use do_raster::{ColorInfo, FrameTiming, Raster, RasterSequence, Samples};
use do_types::capability::{
    EngineInfo, EngineKind, MetadataKind, PixelModel, ResourceLimits, SamplePrecision,
};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::inspect::{AlphaMode, FrameInfo, ImageInfo, MetadataBlock};
use std::io::Cursor;
use std::num::NonZeroU64;
use std::path::Path;

/// Version of the `gif` crate this adapter is built against (checked against the
/// workspace's exact pin by `gif_crate_version_matches_the_workspace_pin`).
pub const GIF_CRATE_VERSION: &str = "0.14.2";
/// SPDX expression for the `gif` crate as vendored.
pub const GIF_CRATE_LICENSE: &str = "MIT OR Apache-2.0";

/// GIF decoder (still and animated).
#[derive(Debug, Clone)]
pub struct GifDecoder {
    context: CodecContext,
}

/// Everything the header scan learns, without inflating a single frame.
#[derive(Debug, Clone)]
struct GifScan {
    width: u32,
    height: u32,
    global_palette_entries: usize,
    /// Number of frames that carry their own local colour table.
    local_palettes: usize,
    /// Largest palette actually in force for any frame.
    max_palette_entries: usize,
    transparency_used: bool,
    interlaced_frames: usize,
    /// 0 means "loop forever", matching `RasterSequence::loop_count`.
    loop_count: u32,
    frames: Vec<FrameInfo>,
    icc: Option<Vec<u8>>,
    xmp: Option<Vec<u8>>,
}

fn map_gif_err(e: gif::DecodingError) -> DoError {
    use gif::DecodingError as E;
    match e {
        E::Io(io) => DoError::io(io.to_string()),
        E::OutOfMemory => DoError::new(
            ErrorCode::LimitExceeded,
            "the GIF decoder could not allocate a frame buffer",
        ),
        E::MemoryLimit => DoError::new(
            ErrorCode::LimitExceeded,
            "a GIF frame is larger than the configured decompressed-byte limit",
        )
        .with_suggestion("Raise the decompressed-size limit in Settings › Limits"),
        other => DoError::new(ErrorCode::MalformedInput, format!("GIF: {other}")),
    }
}

/// Disposal name shared by `ImageInfo`, `FrameTiming` and [`Compositor`].
fn disposal_name(d: gif::DisposalMethod) -> &'static str {
    match d {
        // "Any" means the decoder may do as it likes; leaving the canvas alone is what
        // every browser does and what the compositor's "none" means.
        gif::DisposalMethod::Any | gif::DisposalMethod::Keep => "none",
        gif::DisposalMethod::Background => "background",
        gif::DisposalMethod::Previous => "previous",
    }
}

/// GIF stores a delay in hundredths of a second; 1/100 s is exactly 10 ms.
fn delay_to_ms(delay_hundredths: u16) -> f64 {
    delay_hundredths as f64 * 10.0
}

impl GifDecoder {
    /// Build a decoder bound to an installation.
    ///
    /// The `gif` crate is compiled into the worker, so nothing is looked up on disk; the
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

    /// Parse the screen descriptor and every frame descriptor without inflating pixels.
    fn scan(&self, bytes: &[u8], limits: &ResourceLimits) -> DoResult<GifScan> {
        if !(bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
            return Err(DoError::new(
                ErrorCode::UnrecognizedInput,
                "the file does not start with a GIF87a/GIF89a signature",
            )
            .with_suggestion("Check the file extension against its actual content"));
        }
        let mut opts = gif::DecodeOptions::new();
        opts.set_color_output(gif::ColorOutput::Indexed);
        // Descriptors only: the LZW data is skipped, not inflated.
        opts.skip_frame_decoding(true);
        opts.check_frame_consistency(false);
        opts.set_memory_limit(memory_limit(limits));
        let mut dec = opts.read_info(Cursor::new(bytes)).map_err(map_gif_err)?;

        let width = dec.width() as u32;
        let height = dec.height() as u32;
        limits::check_dimensions(width as u64, height as u64, limits)?;

        let global_palette_entries = dec.global_palette().map(|p| p.len() / 3).unwrap_or(0);
        let mut scan = GifScan {
            width,
            height,
            global_palette_entries,
            local_palettes: 0,
            max_palette_entries: global_palette_entries,
            transparency_used: false,
            interlaced_frames: 0,
            loop_count: 0,
            frames: Vec::new(),
            icc: None,
            xmp: None,
        };

        while let Some(f) = dec.next_frame_info().map_err(map_gif_err)? {
            if let Some(p) = &f.palette {
                scan.local_palettes += 1;
                scan.max_palette_entries = scan.max_palette_entries.max(p.len() / 3);
            }
            if f.transparent.is_some() {
                scan.transparency_used = true;
            }
            if f.interlaced {
                scan.interlaced_frames += 1;
            }
            scan.frames.push(FrameInfo {
                index: scan.frames.len() as u32,
                width: f.width as u32,
                height: f.height as u32,
                x: f.left as u32,
                y: f.top as u32,
                duration_ms: Some(delay_to_ms(f.delay)),
                disposal: Some(disposal_name(f.dispose).to_string()),
                // GIF has no blend operator: a frame's transparent pixels leave the canvas
                // showing through, which is source-over with 1-bit alpha.
                blend: Some("over".to_string()),
            });
            // A hostile file could declare an unbounded number of tiny frames; stop at the
            // limit instead of growing this vector forever.
            limits::check_frames(scan.frames.len() as u64, limits)?;
        }

        if scan.frames.is_empty() {
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                "the GIF contains no image descriptors",
            ));
        }

        // The NETSCAPE2.0 application extension precedes the frames it applies to, so it
        // has been parsed by the time the scan completes.
        scan.loop_count = match dec.repeat() {
            gif::Repeat::Infinite => 0,
            gif::Repeat::Finite(n) => n as u32,
        };
        scan.icc = dec.icc_profile().map(|p| p.to_vec());
        scan.xmp = dec.xmp_metadata().map(|p| p.to_vec());
        if let Some(p) = &scan.icc {
            limits::check_metadata_bytes(p.len() as u64, limits, "GIF ICC profile")?;
        }
        if let Some(x) = &scan.xmp {
            limits::check_metadata_bytes(x.len() as u64, limits, "GIF XMP packet")?;
        }
        Ok(scan)
    }

    /// Describe already-loaded bytes.
    pub fn inspect_bytes(&self, bytes: &[u8], limits: &ResourceLimits) -> DoResult<ImageInfo> {
        let scan = self.scan(bytes, limits)?;
        Ok(self.info_from_scan(&scan, bytes))
    }

    /// Build the description from an already-completed scan.
    fn info_from_scan(&self, scan: &GifScan, bytes: &[u8]) -> ImageInfo {
        let mut warnings = vec![
            "GIF stores palette indices; decode expands them to 8-bit RGBA using the global \
             and per-frame colour tables"
                .to_string(),
        ];
        if scan.transparency_used {
            warnings.push(
                "GIF transparency is 1 bit: a pixel is either fully opaque or fully \
                 transparent, and there is no partial alpha to recover"
                    .to_string(),
            );
        }
        let mut metadata = Vec::new();
        let icc = scan.icc.as_ref().map(|p| {
            metadata.push(MetadataBlock {
                kind: MetadataKind::Icc,
                bytes: p.len() as u32,
                preview: Vec::new(),
            });
            icc_summary(p)
        });
        if let Some(x) = &scan.xmp {
            metadata.push(MetadataBlock {
                kind: MetadataKind::Xmp,
                bytes: x.len() as u32,
                preview: Vec::new(),
            });
        }

        let is_animation = scan.frames.len() > 1;
        ImageInfo {
            format: Format::Gif,
            variant: variant_string(scan, bytes),
            inspected_by: EngineId::GifCrate,
            width: scan.width,
            height: scan.height,
            // GIF has no orientation tag.
            orientation: None,
            // GIF has no pixel-density field.
            density: None,
            // Indexed as stored; the decode expands it, which the variant states.
            pixel_model: PixelModel::Indexed,
            channels: 4,
            precision: SamplePrecision::Int8,
            alpha: if scan.transparency_used {
                AlphaMode::Straight
            } else {
                AlphaMode::None
            },
            icc,
            cicp: None,
            chroma: None,
            progressive: scan.interlaced_frames > 0,
            frames: scan.frames.clone(),
            is_animation,
            loop_count: is_animation.then_some(scan.loop_count),
            layers: None,
            hdr_signaled: false,
            file_size: bytes.len() as u64,
            file_digest: crate::digest_hex(bytes),
            metadata,
            jxl_reconstruction_eligible: false,
            warnings,
        }
    }

    /// Decode already-loaded bytes.
    pub fn decode_bytes(
        &self,
        bytes: &[u8],
        frame: FrameSelection,
        limits: &ResourceLimits,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Decoded> {
        check_cancel(cancel)?;
        let scan = self.scan(bytes, limits)?;
        let info = self.info_from_scan(&scan, bytes);
        let count = info.frames.len() as u32;
        // Every check happens before the canvas or any frame buffer is allocated.
        limits::check_sequence(
            info.width as u64,
            info.height as u64,
            4,
            1,
            count as u64,
            limits,
        )?;
        let (start, end) = frame.resolve(count)?;

        let mut opts = gif::DecodeOptions::new();
        // RGBA output applies the global/local palette and the transparent index for us.
        opts.set_color_output(gif::ColorOutput::RGBA);
        opts.set_memory_limit(memory_limit(limits));
        let mut dec = opts.read_info(Cursor::new(bytes)).map_err(map_gif_err)?;

        let mut compositor = Compositor::new(info.width, info.height, 4);
        let mut frames: Vec<Raster> = Vec::new();
        let color = ColorInfo {
            icc: scan.icc.clone(),
            ..Default::default()
        };
        let mut index = 0u32;
        while let Some(f) = dec.read_next_frame().map_err(map_gif_err)? {
            check_cancel(cancel)?;
            let disposal = disposal_name(f.dispose).to_string();
            let composited = compositor.draw(
                &f.buffer,
                f.left as u32,
                f.top as u32,
                f.width as u32,
                f.height as u32,
                // Source-over: a transparent index must reveal the canvas beneath.
                true,
                &disposal,
            )?;
            if frame.wants(index) {
                let mut r = Raster::new(
                    info.width,
                    info.height,
                    4,
                    PixelModel::Rgba,
                    AlphaMode::Straight,
                    SamplePrecision::Int8,
                    Samples::U8(composited),
                    color.clone(),
                )?;
                r.timing = Some(FrameTiming {
                    duration_ms: delay_to_ms(f.delay),
                    disposal,
                    blend: "over".to_string(),
                    // Returned composited onto the full canvas; the source rectangle stays
                    // visible in `ImageInfo::frames`.
                    x: 0,
                    y: 0,
                });
                frames.push(r);
            }
            index += 1;
        }

        if frames.is_empty() {
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                "the GIF produced no decodable frames",
            ));
        }

        let mut notes = vec![format!(
            "GIF: {index} frame(s) composited onto the {}x{} logical screen, honouring \
             disposal and the transparent colour index",
            info.width, info.height
        )];
        if (start, end) != (0, count) {
            notes.push(format!(
                "frames {start}..{end} of {count} selected; the remaining frames were decoded \
                 only as compositing history and are not returned"
            ));
        }
        notes.push(format!(
            "palette indices expanded to 8-bit RGBA ({} entries in the largest colour table \
             in force)",
            scan.max_palette_entries
        ));
        if info.alpha == AlphaMode::Straight {
            notes.push(
                "GIF transparency is 1 bit: alpha in these samples is only ever 0 or 255"
                    .to_string(),
            );
        }
        if index > 1 {
            notes.push(format!(
                "loop count {} ({})",
                info.loop_count.unwrap_or(0),
                if info.loop_count.unwrap_or(0) == 0 {
                    "forever"
                } else {
                    "plays"
                }
            ));
        }

        let metadata = MetadataBlobs {
            icc: scan.icc.clone(),
            exif: None,
            xmp: scan.xmp.clone(),
            iptc: None,
            native_text: Vec::new(),
        };
        let is_animation = info.is_animation;
        let loop_count = info.loop_count.unwrap_or(0);
        let (w, h) = (info.width, info.height);
        Ok(Decoded {
            sequence: RasterSequence {
                canvas_width: w,
                canvas_height: h,
                frames,
                is_animation,
                loop_count,
            },
            info,
            metadata,
            decoded_by: EngineId::GifCrate,
            source_jpeg: None,
            notes,
        })
    }
}

fn memory_limit(limits: &ResourceLimits) -> gif::MemoryLimit {
    match NonZeroU64::new(limits.max_decompressed_bytes) {
        Some(n) => gif::MemoryLimit::Bytes(n),
        None => gif::MemoryLimit::Unlimited,
    }
}

fn variant_string(scan: &GifScan, bytes: &[u8]) -> String {
    let version = if bytes.starts_with(b"GIF87a") {
        "GIF87a"
    } else {
        "GIF89a"
    };
    let mut s = format!(
        "{version}, {} colour table entries",
        scan.max_palette_entries
    );
    if scan.global_palette_entries > 0 {
        s.push_str(&format!(" ({} global", scan.global_palette_entries));
        if scan.local_palettes > 0 {
            s.push_str(&format!(
                ", {} frame(s) with a local table",
                scan.local_palettes
            ));
        }
        s.push(')');
    } else {
        s.push_str(" (local colour tables only)");
    }
    s.push_str(if scan.transparency_used {
        ", transparency index used (1-bit alpha)"
    } else {
        ", no transparency index"
    });
    s.push_str(&format!(
        ", {} frame{}",
        scan.frames.len(),
        if scan.frames.len() == 1 { "" } else { "s" }
    ));
    if scan.frames.len() > 1 {
        s.push_str(&if scan.loop_count == 0 {
            ", looping forever".to_string()
        } else {
            format!(", {} play(s)", scan.loop_count)
        });
    }
    if scan.interlaced_frames > 0 {
        s.push_str(&format!(", {} interlaced frame(s)", scan.interlaced_frames));
    }
    s.push_str(", expanded to 8-bit RGBA on decode (model reported as indexed)");
    s
}

impl Decoder for GifDecoder {
    fn probe(&self) -> EngineInfo {
        EngineInfo {
            id: EngineId::GifCrate,
            name: "gif (image-rs)".to_string(),
            version: GIF_CRATE_VERSION.to_string(),
            kind: EngineKind::InProcess,
            license: GIF_CRATE_LICENSE.to_string(),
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

/// True if `bytes` look like a GIF this adapter handles.
pub fn handles(bytes: &[u8]) -> bool {
    matches!(crate::sniff::sniff(bytes), Some(Format::Gif))
}

/// Pixel model this decoder produces (GIF indices are always expanded).
pub fn decoded_model() -> PixelModel {
    PixelModel::Rgba
}

/// Helper for callers that want the palette of the first frame in force, expanded to
/// RGB triplets. Returns `None` when the file has no colour table at all.
pub fn first_frame_palette(bytes: &[u8], limits: &ResourceLimits) -> DoResult<Option<Vec<u8>>> {
    let mut opts = gif::DecodeOptions::new();
    opts.set_color_output(gif::ColorOutput::Indexed);
    opts.skip_frame_decoding(true);
    opts.set_memory_limit(memory_limit(limits));
    let mut dec = opts.read_info(Cursor::new(bytes)).map_err(map_gif_err)?;
    let global = dec.global_palette().map(|p| p.to_vec());
    let local = dec
        .next_frame_info()
        .map_err(map_gif_err)?
        .and_then(|f| f.palette.clone());
    Ok(local.or(global))
}

/// Number of samples one GIF frame occupies once expanded (used by preflight callers).
pub fn expanded_frame_samples(width: u32, height: u32) -> u64 {
    width as u64 * height as u64 * 4
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::never_cancel;
    use std::path::PathBuf;

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("fixtures")
            .join("generated")
            .join(name)
    }

    fn decoder() -> GifDecoder {
        GifDecoder::new(&CodecContext::discover_or_empty())
    }

    fn limits() -> ResourceLimits {
        ResourceLimits::default()
    }

    fn px(r: &Raster, x: usize, y: usize) -> [u8; 4] {
        let Samples::U8(v) = &r.samples else {
            panic!("GIF frames are 8-bit RGBA")
        };
        let o = (y * r.width as usize + x) * 4;
        [v[o], v[o + 1], v[o + 2], v[o + 3]]
    }

    #[test]
    fn gif_crate_version_matches_the_workspace_pin() {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("Cargo.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        let line = text
            .lines()
            .find(|l| l.trim_start().starts_with("gif = "))
            .expect("no `gif = ` pin in the workspace manifest");
        assert!(line.contains(GIF_CRATE_VERSION), "{line}");
    }

    #[test]
    fn probe_reports_an_in_process_engine() {
        let p = decoder().probe();
        assert_eq!(p.id, EngineId::GifCrate);
        assert_eq!(p.kind, EngineKind::InProcess);
        assert!(p.available);
        assert_eq!(decoded_model(), PixelModel::Rgba);
    }

    #[test]
    fn still_gif_is_inspected_and_decoded_as_one_frame() {
        let d = decoder();
        let info = d.inspect(&fixture("flat_shapes.gif"), &limits()).unwrap();
        assert_eq!(info.format, Format::Gif);
        assert_eq!(info.pixel_model, PixelModel::Indexed);
        assert_eq!(info.channels, 4);
        assert_eq!(info.precision, SamplePrecision::Int8);
        assert_eq!(info.frames.len(), 1);
        assert!(!info.is_animation);
        assert_eq!(info.loop_count, None, "a still has no loop count");
        assert!(
            info.variant.contains("colour table entries"),
            "{}",
            info.variant
        );
        assert!(
            info.variant.contains("expanded to 8-bit RGBA"),
            "{}",
            info.variant
        );

        let dec = d
            .decode(
                &fixture("flat_shapes.gif"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!(dec.sequence.frames.len(), 1);
        let r = dec.first().unwrap();
        assert_eq!((r.width, r.height), (info.width, info.height));
        assert_eq!(r.channels, 4);
        assert_eq!(dec.decoded_by, EngineId::GifCrate);
    }

    #[test]
    fn variant_reports_palette_size_and_transparency() {
        let d = decoder();
        let a = d
            .inspect(&fixture("anim_gif_disposal_background.gif"), &limits())
            .unwrap();
        // The palette size in the variant must match the file's real colour table.
        let pal = first_frame_palette(
            &std::fs::read(fixture("anim_gif_disposal_background.gif")).unwrap(),
            &limits(),
        )
        .unwrap()
        .unwrap();
        assert!(
            a.variant
                .contains(&format!("{} colour table entries", pal.len() / 3)),
            "variant {} vs {} palette entries",
            a.variant,
            pal.len() / 3
        );
        assert!(
            a.variant.contains("transparency index used")
                || a.variant.contains("no transparency index"),
            "{}",
            a.variant
        );
    }

    #[test]
    fn animated_gif_reports_every_frame_with_exact_delays() {
        let d = decoder();
        let info = d
            .inspect(&fixture("anim_gif_disposal_background.gif"), &limits())
            .unwrap();
        assert!(info.is_animation);
        assert_eq!(info.frames.len(), 4);
        // The manifest documents 100/200/50/300 ms; GIF stores 10/20/5/30 hundredths.
        assert_eq!(
            info.frames
                .iter()
                .map(|f| f.duration_ms.unwrap())
                .collect::<Vec<_>>(),
            vec![100.0, 200.0, 50.0, 300.0]
        );
        assert!(info
            .frames
            .iter()
            .all(|f| f.disposal.as_deref() == Some("background")));
        assert_eq!(info.loop_count, Some(0), "loops forever");
        for (i, f) in info.frames.iter().enumerate() {
            assert_eq!(f.index, i as u32);
        }
    }

    #[test]
    fn loop_count_comes_from_the_netscape_extension() {
        let d = decoder();
        let looped = d
            .inspect(&fixture("anim_gif_disposal_previous_loop3.gif"), &limits())
            .unwrap();
        assert_eq!(looped.loop_count, Some(3));
        let forever = d
            .inspect(&fixture("anim_gif_disposal_background.gif"), &limits())
            .unwrap();
        assert_eq!(forever.loop_count, Some(0));
        // And the decoded sequence carries it too.
        let dec = d
            .decode(
                &fixture("anim_gif_disposal_previous_loop3.gif"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!(dec.sequence.loop_count, 3);
        assert!(dec.sequence.is_animation);
    }

    #[test]
    fn animation_decode_returns_every_frame_not_just_the_first() {
        let d = decoder();
        for name in [
            "anim_gif_disposal_background.gif",
            "anim_gif_disposal_previous_loop3.gif",
        ] {
            let dec = d
                .decode(
                    &fixture(name),
                    FrameSelection::All,
                    &limits(),
                    &never_cancel(),
                )
                .unwrap();
            assert_eq!(dec.sequence.frames.len(), 4, "{name}");
            // Every frame is a full canvas after compositing.
            for f in &dec.sequence.frames {
                assert_eq!(
                    (f.width, f.height),
                    (dec.sequence.canvas_width, dec.sequence.canvas_height),
                    "{name}"
                );
                assert!(f.timing.is_some(), "{name}");
            }
            // At least two frames must actually differ, or nothing was composited.
            let a = &dec.sequence.frames[0];
            let b = &dec.sequence.frames[1];
            assert!(
                a.compare_exact(b).unwrap().0 > 0,
                "{name}: frames identical"
            );
            // And the animation cannot be collapsed to one image by accident.
            assert_eq!(
                dec.into_single().unwrap_err().code,
                ErrorCode::IncompatibleParameters,
                "{name}"
            );
        }
    }

    #[test]
    fn background_disposal_clears_the_rectangle_after_presentation() {
        // A hand-built animation is the only way to assert exact pixels: frame 0 fills the
        // canvas red, frame 1 draws a green 1x1 at (1,0) with dispose=background, frame 2
        // is fully transparent, so it must reveal the cleared background.
        let bytes = build_gif(
            2,
            1,
            &[255, 0, 0, 0, 255, 0, 0, 0, 0],
            Some(2),
            &[
                TestFrame {
                    left: 0,
                    top: 0,
                    w: 2,
                    h: 1,
                    indices: vec![0, 0],
                    delay: 10,
                    dispose: 1,
                },
                TestFrame {
                    left: 1,
                    top: 0,
                    w: 1,
                    h: 1,
                    indices: vec![1],
                    delay: 20,
                    dispose: 2,
                },
                TestFrame {
                    left: 1,
                    top: 0,
                    w: 1,
                    h: 1,
                    indices: vec![2],
                    delay: 30,
                    dispose: 1,
                },
            ],
            Some(3),
        );
        let dec = decoder()
            .decode_bytes(&bytes, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        assert_eq!(dec.sequence.frames.len(), 3);
        assert_eq!(px(&dec.sequence.frames[0], 0, 0), [255, 0, 0, 255]);
        assert_eq!(
            px(&dec.sequence.frames[1], 1, 0),
            [0, 255, 0, 255],
            "presented before disposal"
        );
        assert_eq!(
            px(&dec.sequence.frames[2], 1, 0),
            [0, 0, 0, 0],
            "background disposal cleared the rectangle before frame 2 drew a transparent pixel"
        );
        assert_eq!(
            px(&dec.sequence.frames[2], 0, 0),
            [255, 0, 0, 255],
            "pixels outside the disposed rectangle survive"
        );
        assert_eq!(dec.sequence.loop_count, 3);
    }

    #[test]
    fn previous_disposal_restores_the_snapshot() {
        let bytes = build_gif(
            2,
            1,
            &[255, 0, 0, 0, 255, 0, 0, 0, 0],
            Some(2),
            &[
                TestFrame {
                    left: 0,
                    top: 0,
                    w: 2,
                    h: 1,
                    indices: vec![0, 0],
                    delay: 10,
                    dispose: 1,
                },
                TestFrame {
                    left: 0,
                    top: 0,
                    w: 1,
                    h: 1,
                    indices: vec![1],
                    delay: 10,
                    dispose: 3,
                },
                TestFrame {
                    left: 0,
                    top: 0,
                    w: 1,
                    h: 1,
                    indices: vec![2],
                    delay: 10,
                    dispose: 1,
                },
            ],
            None,
        );
        let dec = decoder()
            .decode_bytes(&bytes, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        assert_eq!(px(&dec.sequence.frames[1], 0, 0), [0, 255, 0, 255]);
        assert_eq!(
            px(&dec.sequence.frames[2], 0, 0),
            [255, 0, 0, 255],
            "previous disposal restored the canvas before frame 2's transparent pixel"
        );
    }

    #[test]
    fn transparent_index_reveals_the_canvas_beneath() {
        let bytes = build_gif(
            2,
            1,
            &[1, 2, 3, 9, 9, 9, 0, 0, 0],
            Some(2),
            &[
                TestFrame {
                    left: 0,
                    top: 0,
                    w: 2,
                    h: 1,
                    indices: vec![0, 1],
                    delay: 5,
                    dispose: 1,
                },
                TestFrame {
                    left: 0,
                    top: 0,
                    w: 2,
                    h: 1,
                    indices: vec![2, 2],
                    delay: 5,
                    dispose: 1,
                },
            ],
            None,
        );
        let dec = decoder()
            .decode_bytes(&bytes, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        assert_eq!(px(&dec.sequence.frames[0], 0, 0), [1, 2, 3, 255]);
        assert_eq!(
            px(&dec.sequence.frames[1], 0, 0),
            [1, 2, 3, 255],
            "a fully transparent frame must not erase the canvas"
        );
        assert_eq!(px(&dec.sequence.frames[1], 1, 0), [9, 9, 9, 255]);
        let info = decoder().inspect_bytes(&bytes, &limits()).unwrap();
        assert_eq!(info.alpha, AlphaMode::Straight);
        assert!(info.variant.contains("transparency index used"));
    }

    #[test]
    fn delays_convert_exactly_from_hundredths_of_a_second() {
        assert_eq!(delay_to_ms(0), 0.0);
        assert_eq!(delay_to_ms(1), 10.0);
        assert_eq!(delay_to_ms(5), 50.0);
        assert_eq!(delay_to_ms(30), 300.0);
        assert_eq!(delay_to_ms(u16::MAX), 655350.0);
    }

    #[test]
    fn frame_selection_returns_only_the_requested_indices() {
        let d = decoder();
        let path = fixture("anim_gif_disposal_background.gif");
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
                FrameSelection::Range { start: 1, end: 4 },
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!(range.sequence.frames.len(), 3);
        assert_eq!(
            d.decode(&path, FrameSelection::Index(4), &limits(), &never_cancel())
                .unwrap_err()
                .code,
            ErrorCode::ParameterOutOfRange
        );
    }

    #[test]
    fn malformed_inputs_give_structured_errors_and_never_panic() {
        let d = decoder();
        let l = limits();
        // Not a GIF at all.
        assert_eq!(
            d.inspect(&fixture("gradient_gray8_256x32.png"), &l)
                .unwrap_err()
                .code,
            ErrorCode::UnrecognizedInput
        );
        // A truncated GIF.
        let full = std::fs::read(fixture("anim_gif_disposal_background.gif")).unwrap();
        for cut in [6usize, 13, 20, full.len() / 2, full.len() - 1] {
            let r = d.decode_bytes(&full[..cut], FrameSelection::All, &l, &never_cancel());
            if let Err(e) = r {
                assert!(
                    matches!(
                        e.code,
                        ErrorCode::MalformedInput
                            | ErrorCode::Io
                            | ErrorCode::LimitExceeded
                            | ErrorCode::ParameterOutOfRange
                    ),
                    "cut {cut}: {e:?}"
                );
            }
        }
        // Random bytes behind a valid signature, and short buffers.
        let mut junk = b"GIF89a".to_vec();
        junk.extend_from_slice(&[0x55u8; 64]);
        let _ = d.inspect_bytes(&junk, &l);
        let _ = d.decode_bytes(&junk, FrameSelection::All, &l, &never_cancel());
        for n in [0usize, 1, 6, 13] {
            let short = b"GIF89a\0\0\0\0\0\0\0\0"[..n].to_vec();
            let _ = d.inspect_bytes(&short, &l);
        }
    }

    #[test]
    fn limits_fire_before_the_canvas_is_allocated() {
        let d = decoder();
        let bytes = std::fs::read(fixture("anim_gif_disposal_background.gif")).unwrap();
        let info = d.inspect_bytes(&bytes, &limits()).unwrap();

        let tight_dim = ResourceLimits {
            max_dimension: (info.width.min(info.height) - 1).max(1),
            ..Default::default()
        };
        assert_eq!(
            d.inspect_bytes(&bytes, &tight_dim).unwrap_err().code,
            ErrorCode::LimitExceeded
        );
        assert_eq!(
            d.decode_bytes(&bytes, FrameSelection::All, &tight_dim, &never_cancel())
                .unwrap_err()
                .code,
            ErrorCode::LimitExceeded
        );

        let few_frames = ResourceLimits {
            max_frames: 2,
            ..Default::default()
        };
        assert_eq!(
            d.inspect_bytes(&bytes, &few_frames).unwrap_err().code,
            ErrorCode::LimitExceeded
        );

        let few_samples = ResourceLimits {
            max_samples: 16,
            ..Default::default()
        };
        assert_eq!(
            d.decode_bytes(&bytes, FrameSelection::All, &few_samples, &never_cancel())
                .unwrap_err()
                .code,
            ErrorCode::LimitExceeded
        );
    }

    #[test]
    fn cancellation_is_honoured() {
        let d = decoder();
        let e = d
            .decode(
                &fixture("anim_gif_disposal_background.gif"),
                FrameSelection::All,
                &limits(),
                &|| true,
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }

    #[test]
    fn handles_only_accepts_gif() {
        assert!(handles(b"GIF89a\0\0\0\0"));
        assert!(handles(b"GIF87a\0\0\0\0"));
        assert!(!handles(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(expanded_frame_samples(4, 5), 80);
    }

    // --- a minimal GIF writer, used only to assert exact compositing -------------------

    struct TestFrame {
        left: u16,
        top: u16,
        w: u16,
        h: u16,
        indices: Vec<u8>,
        /// Hundredths of a second.
        delay: u16,
        /// Raw GIF disposal code (1 = keep, 2 = background, 3 = previous).
        dispose: u8,
    }

    /// Write a tiny uncompressed-LZW GIF89a. This is a test double for building exact
    /// pixel/disposal cases; production code never writes GIF here.
    fn build_gif(
        width: u16,
        height: u16,
        palette: &[u8],
        transparent: Option<u8>,
        frames: &[TestFrame],
        loop_count: Option<u16>,
    ) -> Vec<u8> {
        let entries = palette.len() / 3;
        // The GIF colour table size must be a power of two, at least 2.
        let mut size_exp = 1u8;
        while (1usize << (size_exp + 1)) < entries.max(2) {
            size_exp += 1;
        }
        let table_len = 1usize << (size_exp + 1);
        let mut table = palette.to_vec();
        table.resize(table_len * 3, 0);

        let mut out = b"GIF89a".to_vec();
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out.push(0x80 | size_exp); // global colour table present
        out.push(0); // background index
        out.push(0); // pixel aspect ratio
        out.extend_from_slice(&table);

        if let Some(n) = loop_count {
            out.push(0x21);
            out.push(0xFF);
            out.push(11);
            out.extend_from_slice(b"NETSCAPE2.0");
            out.push(3);
            out.push(1);
            out.extend_from_slice(&n.to_le_bytes());
            out.push(0);
        }

        for f in frames {
            out.push(0x21);
            out.push(0xF9);
            out.push(4);
            out.push((f.dispose << 2) | u8::from(transparent.is_some()));
            out.extend_from_slice(&f.delay.to_le_bytes());
            out.push(transparent.unwrap_or(0));
            out.push(0);

            out.push(0x2C);
            out.extend_from_slice(&f.left.to_le_bytes());
            out.extend_from_slice(&f.top.to_le_bytes());
            out.extend_from_slice(&f.w.to_le_bytes());
            out.extend_from_slice(&f.h.to_le_bytes());
            out.push(0); // no local colour table, not interlaced

            // LZW with a code size that never needs a dictionary: emit each index as a
            // literal code, flushing with a clear code before every symbol.
            let min_code_size = 7u8; // literals 0..127, clear = 128, end = 129
            out.push(min_code_size);
            let mut bits = BitWriter::default();
            bits.push(128, 8); // clear
            for &i in &f.indices {
                bits.push(i as u16, 8);
                bits.push(128, 8); // clear, so the code width never grows
            }
            bits.push(129, 8); // end of information
            let data = bits.finish();
            for chunk in data.chunks(255) {
                out.push(chunk.len() as u8);
                out.extend_from_slice(chunk);
            }
            out.push(0);
        }
        out.push(0x3B);
        out
    }

    #[derive(Default)]
    struct BitWriter {
        out: Vec<u8>,
        acc: u32,
        bits: u32,
    }

    impl BitWriter {
        fn push(&mut self, code: u16, width: u32) {
            self.acc |= (code as u32) << self.bits;
            self.bits += width;
            while self.bits >= 8 {
                self.out.push((self.acc & 0xFF) as u8);
                self.acc >>= 8;
                self.bits -= 8;
            }
        }
        fn finish(mut self) -> Vec<u8> {
            if self.bits > 0 {
                self.out.push((self.acc & 0xFF) as u8);
            }
            self.out
        }
    }

    #[test]
    fn the_test_gif_writer_produces_a_file_the_decoder_agrees_with() {
        // The double itself is verified: geometry, frame count and palette must match.
        let bytes = build_gif(
            2,
            1,
            &[1, 2, 3, 4, 5, 6],
            None,
            &[TestFrame {
                left: 0,
                top: 0,
                w: 2,
                h: 1,
                indices: vec![0, 1],
                delay: 7,
                dispose: 1,
            }],
            None,
        );
        let info = decoder().inspect_bytes(&bytes, &limits()).unwrap();
        assert_eq!((info.width, info.height), (2, 1));
        assert_eq!(info.frames.len(), 1);
        assert_eq!(info.frames[0].duration_ms, Some(70.0));
        let dec = decoder()
            .decode_bytes(&bytes, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        assert_eq!(px(dec.first().unwrap(), 0, 0), [1, 2, 3, 255]);
        assert_eq!(px(dec.first().unwrap(), 1, 0), [4, 5, 6, 255]);
    }
}
