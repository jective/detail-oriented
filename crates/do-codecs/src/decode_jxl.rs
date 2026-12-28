//! JPEG XL decoding through the bundled libjxl (dynamically linked, delay-loaded).
//!
//! # What this adapter guarantees
//!
//! * Samples come back at the **codestream's own precision** — 8-bit, 16-bit or 32-bit
//!   float. Nothing is quantised on the way out; [`do_raster::Samples`] carries whichever
//!   width libjxl reported.
//! * ICC bytes, alpha association (including *premultiplied*, which is reported and left
//!   as stored), EXIF/XMP boxes, the orientation tag and animation timing all travel with
//!   the decode. Orientation is **reported, never applied**.
//! * [`JxlDecoder::inspect`] reports the basic information without decoding pixels, and
//!   says whether the file carries JPEG bitstream reconstruction data.
//!
//! # JPEG reconstruction: why a helper
//!
//! A JPEG XL made from a JPEG carries a `jbrd` box holding everything needed to rebuild
//! the original JPEG byte-for-byte. **The libjxl shipped in this bundle is built without
//! JPEG transcoding**, so the in-process decoder never yields that data
//! ([`ffi_jxl::supports_jpeg_reconstruction`] probes this at run time and reports false).
//! The bundle's statically linked `djxl` executable *does* support it, so
//! [`JxlDecoder::reconstruct_jpeg`] runs that helper. See ADR 0004.
//!
//! `djxl` must be invoked with `-J` / `--reconstruct_jpeg`. Without it, `djxl` silently
//! falls back to `--pixels_to_jpeg` — decoding to pixels and encoding a **new, lossy**
//! JPEG — and still exits 0, which would pass off a re-encode as a reconstruction. With
//! `-J` it exits non-zero and writes nothing when reconstruction is impossible. This
//! adapter additionally refuses to run the helper at all unless the `jbrd` box is present.
//!
//! Because reconstruction costs a helper process, [`Decoded::source_jpeg`] is only filled
//! from the in-process decoder (free, but always `None` with this build of libjxl). When a
//! `jbrd` box exists, the notes say so and point at [`JxlDecoder::reconstruct_jpeg`].

use crate::api::{check_cancel, Decoded, Decoder, FrameSelection, MetadataBlobs};
use crate::context::{helpers, CodecContext};
use crate::ffi_jxl;
use crate::helper::HelperSpec;
use crate::limits;
use do_raster::{ColorInfo, FrameTiming, Raster, RasterSequence, Samples};
use do_types::capability::{
    EngineInfo, EngineKind, MetadataKind, PixelModel, ResourceLimits, SamplePrecision,
};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::geometry::Orientation;
use do_types::inspect::{AlphaMode, FrameInfo, ImageInfo, MetadataBlock};
use std::path::Path;

/// SPDX licence of libjxl as bundled.
pub const LIBJXL_LICENSE: &str = "BSD-3-Clause";

/// The value [`ffi_jxl::decoder_version`] returns when the bundled library cannot load.
const UNAVAILABLE: &str = "unavailable";

// ---------------------------------------------------------------------------------------
// Container structure: is there reconstruction data?
// ---------------------------------------------------------------------------------------

/// The 12-byte JPEG XL container signature box (ISO/IEC 18181-2).
const JXL_SIGNATURE: [u8; 12] = [
    0x00, 0x00, 0x00, 0x0C, b'J', b'X', b'L', b' ', 0x0D, 0x0A, 0x87, 0x0A,
];

/// True when `bytes` begins with a bare JPEG XL codestream (`FF 0A`) rather than a
/// container. A bare codestream can never carry reconstruction data.
pub fn is_bare_codestream(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0x0A
}

/// Whether the file carries a `jbrd` box, i.e. JPEG bitstream reconstruction data.
///
/// This walks the ISOBMFF box structure in safe Rust: only box sizes and four-character
/// types are read, never a payload, so it is cheap and cannot be fooled by a `jbrd` byte
/// sequence that happens to appear inside compressed data. Verified against the corpus:
/// true for `jxl_from_jpeg_reconstructible.jxl`, false for every other JPEG XL fixture.
pub fn has_jpeg_reconstruction(bytes: &[u8]) -> bool {
    if bytes.len() < JXL_SIGNATURE.len() || bytes[..JXL_SIGNATURE.len()] != JXL_SIGNATURE {
        return false;
    }
    let mut pos = JXL_SIGNATURE.len();
    while pos + 8 <= bytes.len() {
        let size32 =
            u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]);
        let ty = &bytes[pos + 4..pos + 8];
        if ty == b"jbrd" {
            return true;
        }
        let (header, size) = match size32 {
            // 0 means "extends to the end of the file": nothing follows it.
            0 => return false,
            // 1 means a 64-bit size follows the type field.
            1 => {
                if pos + 16 > bytes.len() {
                    return false;
                }
                let mut v = [0u8; 8];
                v.copy_from_slice(&bytes[pos + 8..pos + 16]);
                (16usize, u64::from_be_bytes(v))
            }
            n => (8usize, u64::from(n)),
        };
        // A box must be at least as large as its own header; anything else is malformed
        // and would otherwise let the walk stall or run backwards.
        if size < header as u64 {
            return false;
        }
        match usize::try_from(size).ok().and_then(|s| pos.checked_add(s)) {
            Some(next) if next > pos => pos = next,
            _ => return false,
        }
    }
    false
}

// ---------------------------------------------------------------------------------------
// Header facts, however they were obtained
// ---------------------------------------------------------------------------------------

/// Basic information about a JPEG XL file, shared by [`JxlDecoder::inspect`] (which reads
/// it with `jxlinfo`) and [`JxlDecoder::decode`] (which has it from libjxl directly), so
/// both produce the same [`ImageInfo`] shape.
#[derive(Debug, Clone, PartialEq)]
pub struct JxlBasics {
    /// Stored canvas width.
    pub width: u32,
    /// Stored canvas height.
    pub height: u32,
    /// Colour channels: 1 for grayscale, 3 for colour.
    pub color_channels: u32,
    /// Alpha channel present.
    pub has_alpha: bool,
    /// Alpha is stored premultiplied.
    pub alpha_premultiplied: bool,
    /// Bits per integer sample, or the float mantissa width.
    pub bits_per_sample: u32,
    /// Non-zero for a float codestream.
    pub exponent_bits: u32,
    /// EXIF orientation 1–8, as stored.
    pub orientation: u8,
    /// The file is an animation.
    pub is_animation: bool,
    /// Loop count (0 = forever), animations only.
    pub loop_count: Option<u32>,
    /// Per-frame durations in milliseconds, animations only.
    pub frame_durations_ms: Vec<f64>,
    /// True when the codestream keeps the original colour space rather than XYB.
    pub uses_original_profile: bool,
    /// Intensity target in nits, as stored.
    pub intensity_target: f32,
    /// A `jbrd` box is present, so the original JPEG can be reconstructed.
    pub jpeg_reconstruction_available: bool,
    /// The file uses the ISO container rather than a bare codestream.
    pub container: bool,
    /// Anything the source of these facts could not determine.
    pub warnings: Vec<String>,
}

impl JxlBasics {
    /// Channel count including alpha.
    pub fn channels(&self) -> u8 {
        (self.color_channels + u32::from(self.has_alpha)) as u8
    }

    /// Pixel model implied by the channel layout.
    pub fn pixel_model(&self) -> PixelModel {
        match (self.color_channels, self.has_alpha) {
            (1, false) => PixelModel::Gray,
            (1, true) => PixelModel::GrayAlpha,
            (_, false) => PixelModel::Rgb,
            (_, true) => PixelModel::Rgba,
        }
    }

    /// Precision tag matching the sample buffer the decoder produces.
    pub fn precision(&self) -> SamplePrecision {
        if self.exponent_bits > 0 {
            SamplePrecision::Float32
        } else {
            crate::pixels::precision_for_bits(self.bits_per_sample.min(255) as u8)
        }
    }

    /// Alpha association as stored.
    pub fn alpha_mode(&self) -> AlphaMode {
        if !self.has_alpha {
            AlphaMode::None
        } else if self.alpha_premultiplied {
            AlphaMode::Premultiplied
        } else {
            AlphaMode::Straight
        }
    }

    /// Bytes per stored sample, for the pre-allocation limit checks.
    pub fn bytes_per_sample(&self) -> u64 {
        if self.exponent_bits > 0 {
            4
        } else if self.bits_per_sample <= 8 {
            1
        } else {
            2
        }
    }

    /// Number of frames declared (1 for a still).
    pub fn frame_count(&self) -> u32 {
        if self.is_animation && !self.frame_durations_ms.is_empty() {
            self.frame_durations_ms.len() as u32
        } else {
            1
        }
    }

    /// Human-readable variant string for [`ImageInfo::variant`].
    pub fn variant(&self) -> String {
        let depth = if self.exponent_bits > 0 {
            format!("{}-bit float", self.bits_per_sample + self.exponent_bits)
        } else {
            format!("{}-bit", self.bits_per_sample)
        };
        let model = match (self.color_channels, self.has_alpha) {
            (1, false) => "grayscale",
            (1, true) => "grayscale+alpha",
            (_, false) => "RGB",
            (_, true) => "RGB+alpha",
        };
        let coding = if self.uses_original_profile {
            "original colour space"
        } else {
            "XYB"
        };
        let mut v = format!("JPEG XL {depth} {model}, {coding}");
        if self.container {
            v.push_str(", ISO container");
        } else {
            v.push_str(", bare codestream");
        }
        if self.is_animation {
            v.push_str(&format!(", animated, {} frame(s)", self.frame_count()));
        }
        if self.jpeg_reconstruction_available {
            v.push_str(", carries JPEG reconstruction data");
        }
        v
    }
}

// ---------------------------------------------------------------------------------------
// jxlinfo parsing (used by `inspect`, which must not decode pixels)
// ---------------------------------------------------------------------------------------

/// Parse the text `jxlinfo` prints.
///
/// Only the lines this adapter needs are interpreted; anything unrecognised is ignored
/// rather than guessed at, and a missing header line is a structured error. `jbrd`
/// presence is taken from the container walk, not from this text, so the two agree.
pub fn parse_jxlinfo(text: &str, container: bool, jbrd: bool) -> DoResult<JxlBasics> {
    let mut b = JxlBasics {
        width: 0,
        height: 0,
        color_channels: 3,
        has_alpha: false,
        // jxlinfo does not print alpha association, so it is left at the neutral value and
        // corrected by the decoder, which reads it from the basic info.
        alpha_premultiplied: false,
        bits_per_sample: 8,
        exponent_bits: 0,
        // jxlinfo does not print the orientation tag either.
        orientation: 1,
        is_animation: false,
        loop_count: None,
        frame_durations_ms: Vec::new(),
        uses_original_profile: false,
        intensity_target: 255.0,
        jpeg_reconstruction_available: jbrd,
        container,
        warnings: Vec::new(),
    };
    let mut saw_header = false;
    for line in text.lines().map(str::trim) {
        if let Some(rest) = line
            .strip_prefix("JPEG XL image, ")
            .or_else(|| line.strip_prefix("JPEG XL animation, "))
        {
            b.is_animation = line.starts_with("JPEG XL animation");
            saw_header = true;
            let fields: Vec<&str> = rest.split(", ").collect();
            if let Some(dim) = fields.first() {
                if let Some((w, h)) = dim.split_once('x') {
                    match (w.trim().parse::<u32>(), h.trim().parse::<u32>()) {
                        (Ok(w), Ok(h)) => {
                            b.width = w;
                            b.height = h;
                        }
                        _ => b
                            .warnings
                            .push(format!("jxlinfo reported an unparseable size '{dim}'")),
                    }
                }
            }
            // "lossy" / "(possibly) lossless". Only the XYB signal is derivable: a lossy
            // JPEG XL is XYB-coded, a lossless one keeps the original profile.
            if let Some(coding) = fields.get(1) {
                b.uses_original_profile = coding.contains("lossless");
            }
            // "8-bit RGB", "16-bit Grayscale", "8-bit RGB+Alpha", "32-bit float RGB".
            if let Some(desc) = fields.get(2) {
                if let Some((depth, model)) = desc.split_once("-bit") {
                    match depth.trim().parse::<u32>() {
                        Ok(bits) => {
                            if model.contains("float") {
                                // libjxl prints the total width for floats; the codestream
                                // splits it into mantissa and exponent bits, and the
                                // standard 32-bit float has 8 exponent bits.
                                b.bits_per_sample = bits.saturating_sub(8);
                                b.exponent_bits = 8;
                            } else {
                                b.bits_per_sample = bits;
                            }
                        }
                        Err(_) => b
                            .warnings
                            .push(format!("jxlinfo reported an unparseable depth '{desc}'")),
                    }
                    b.color_channels = if model.contains("Grayscale") { 1 } else { 3 };
                    b.has_alpha = model.contains("Alpha");
                }
            }
        } else if line.starts_with("Frame:") {
            let ms = line.split_once("duration: ").and_then(|(_, r)| {
                r.trim_end_matches(" ms")
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse::<f64>().ok())
            });
            b.frame_durations_ms.push(ms.unwrap_or(0.0));
        } else if line.starts_with("Animation length:") {
            b.loop_count = Some(if line.contains("(looping)") { 0 } else { 1 });
        } else if line.contains("JPEG bitstream reconstruction data available") && !jbrd {
            // The text and the container walk disagree; trust the structure and say so.
            b.warnings.push(
                "jxlinfo reports JPEG reconstruction data but no jbrd box was found in the container"
                    .to_string(),
            );
        }
    }
    if !saw_header {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            "jxlinfo did not report a JPEG XL image header for this file",
        )
        .with_detail(text.chars().take(2000).collect::<String>()));
    }
    if b.is_animation && b.loop_count.is_none() {
        b.loop_count = Some(0);
    }
    Ok(b)
}

// ---------------------------------------------------------------------------------------
// Decoder
// ---------------------------------------------------------------------------------------

/// The libjxl decoding adapter for [`Format::Jxl`].
#[derive(Debug, Clone)]
pub struct JxlDecoder {
    ctx: CodecContext,
}

impl Default for JxlDecoder {
    fn default() -> Self {
        Self::new(CodecContext::discover_or_empty())
    }
}

impl JxlDecoder {
    /// Construct against an installation's native bundle.
    pub fn new(ctx: CodecContext) -> Self {
        Self { ctx }
    }

    /// The context this adapter resolves helpers against.
    pub fn context(&self) -> &CodecContext {
        &self.ctx
    }

    fn read_file(path: &Path) -> DoResult<Vec<u8>> {
        std::fs::read(path).map_err(|e| {
            DoError::io(format!("could not read {}: {e}", path.display()))
                .with_detail(path.display().to_string())
        })
    }

    /// Describe the file with `jxlinfo`, which reads headers only.
    fn basics_via_jxlinfo(
        &self,
        path: &Path,
        bytes: &[u8],
        limits: &ResourceLimits,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<JxlBasics> {
        let exe = self.ctx.require_helper(helpers::JXLINFO)?;
        let out = HelperSpec::new(exe, cancel)
            .arg(path)
            .timeout(
                self.ctx
                    .helper_timeout
                    .min(std::time::Duration::from_secs(60)),
            )
            .run()?;
        let container = !is_bare_codestream(bytes);
        let jbrd = has_jpeg_reconstruction(bytes);
        let b = parse_jxlinfo(&out.stdout_text(), container, jbrd)?;
        limits::check_dimensions(u64::from(b.width), u64::from(b.height), limits)?;
        limits::check_frames(u64::from(b.frame_count()), limits)?;
        Ok(b)
    }

    /// The same facts, taken straight from a completed libjxl decode.
    fn basics_from_decode(d: &ffi_jxl::JxlDecoded, container: bool, jbrd: bool) -> JxlBasics {
        JxlBasics {
            width: d.width,
            height: d.height,
            color_channels: d.color_channels,
            has_alpha: d.has_alpha,
            alpha_premultiplied: d.alpha_premultiplied,
            bits_per_sample: d.bits_per_sample,
            exponent_bits: d.exponent_bits,
            orientation: d.orientation,
            is_animation: d.animation.is_some(),
            loop_count: d.animation.map(|a| a.num_loops),
            frame_durations_ms: d
                .frames
                .iter()
                .map(|f| ticks_to_ms(f.duration_ticks, d.animation))
                .collect(),
            uses_original_profile: d.uses_original_profile,
            intensity_target: d.intensity_target,
            jpeg_reconstruction_available: jbrd,
            container,
            warnings: Vec::new(),
        }
    }

    fn build_info(bytes: &[u8], b: &JxlBasics, md: &MetadataBlobs) -> ImageInfo {
        let frames: Vec<FrameInfo> = if b.is_animation {
            b.frame_durations_ms
                .iter()
                .enumerate()
                .map(|(i, &ms)| FrameInfo {
                    index: i as u32,
                    width: b.width,
                    height: b.height,
                    x: 0,
                    y: 0,
                    duration_ms: Some(ms),
                    // libjxl is driven with coalescing on, so every frame is delivered as
                    // the full canvas already composited; there is no residual disposal or
                    // blend for a consumer to apply.
                    disposal: Some("none".to_string()),
                    blend: Some("source".to_string()),
                })
                .collect()
        } else {
            vec![FrameInfo {
                index: 0,
                width: b.width,
                height: b.height,
                x: 0,
                y: 0,
                duration_ms: None,
                disposal: None,
                blend: None,
            }]
        };

        let metadata: Vec<MetadataBlock> = [
            (MetadataKind::Icc, md.icc.as_ref()),
            (MetadataKind::Exif, md.exif.as_ref()),
            (MetadataKind::Xmp, md.xmp.as_ref()),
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

        let mut warnings = b.warnings.clone();
        if b.alpha_premultiplied {
            warnings.push(
                "alpha is stored premultiplied (associated); samples are left as stored"
                    .to_string(),
            );
        }
        if b.orientation != 1 {
            warnings.push(format!(
                "EXIF orientation {} is recorded in the codestream and is reported, not applied",
                b.orientation
            ));
        }

        ImageInfo {
            format: Format::Jxl,
            variant: b.variant(),
            inspected_by: EngineId::Libjxl,
            width: b.width,
            height: b.height,
            orientation: Some(Orientation(b.orientation)),
            // JPEG XL has no density field of its own; it can only travel inside EXIF.
            density: None,
            pixel_model: b.pixel_model(),
            channels: b.channels(),
            precision: b.precision(),
            alpha: b.alpha_mode(),
            icc: None,
            // libjxl reports colour as an ICC profile or its own enum; the raw CICP triple
            // is not exposed by `ffi_jxl`, so none is invented here.
            cicp: None,
            chroma: None,
            // JPEG XL progressiveness is an encoder setting that is not reported back by
            // the decoding API, so it is not claimed either way.
            progressive: false,
            frames,
            is_animation: b.is_animation,
            loop_count: if b.is_animation { b.loop_count } else { None },
            layers: None,
            hdr_signaled: b.exponent_bits > 0 || b.intensity_target > 255.0,
            file_size: bytes.len() as u64,
            file_digest: crate::digest_hex(bytes),
            metadata,
            // This is a JPEG XL, not a JPEG; the flag describes JPEG sources.
            jxl_reconstruction_eligible: false,
            warnings,
        }
    }

    /// Rebuild the original JPEG byte stream from a JPEG XL that carries a `jbrd` box.
    ///
    /// Returns [`ErrorCode::UnsupportedVariant`] when the file has no reconstruction data,
    /// rather than producing a re-encoded JPEG: `djxl` would happily fall back to
    /// `--pixels_to_jpeg` and exit 0, so both the `jbrd` check and the helper's `-J` flag
    /// are used to make that impossible.
    ///
    /// Runs the bundled `djxl` because the in-process libjxl in this bundle is built
    /// without JPEG transcoding; if that ever changes,
    /// [`ffi_jxl::supports_jpeg_reconstruction`] starts returning true and
    /// [`JxlDecoder::decode`] fills [`Decoded::source_jpeg`] for free.
    pub fn reconstruct_jpeg(&self, path: &Path, cancel: &dyn Fn() -> bool) -> DoResult<Vec<u8>> {
        let bytes = Self::read_file(path)?;
        if !has_jpeg_reconstruction(&bytes) {
            return Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                "this JPEG XL carries no JPEG reconstruction data (no `jbrd` box), so the original JPEG cannot be rebuilt",
            )
            .with_suggestion(
                "Decode it to pixels and encode a new JPEG if an approximate JPEG is acceptable",
            ));
        }
        let exe = self.ctx.require_helper(helpers::DJXL)?;
        let dir = self.ctx.temp_dir()?;
        let out_path = dir.path().join("reconstructed.jpg");
        let out = HelperSpec::new(exe, cancel)
            .arg(path)
            .arg(&out_path)
            // `-J` reconstructs losslessly and FAILS otherwise. Without it djxl silently
            // re-encodes to a new lossy JPEG and still exits 0.
            .arg("-J")
            .arg("--quiet")
            .timeout(self.ctx.helper_timeout)
            .run()?;
        let jpeg = std::fs::read(&out_path).map_err(|e| {
            DoError::new(
                ErrorCode::HelperFailed,
                "djxl reported success but wrote no reconstructed JPEG",
            )
            .with_detail(format!("{e}; stderr: {}", out.stderr_text()))
        })?;
        if jpeg.len() < 4 || jpeg[0] != 0xFF || jpeg[1] != 0xD8 {
            return Err(DoError::new(
                ErrorCode::VerificationFailed,
                "the file djxl produced is not a JPEG",
            ));
        }
        Ok(jpeg)
    }
}

/// Convert an animation tick count to milliseconds using the codestream's own tick rate.
fn ticks_to_ms(ticks: u32, anim: Option<ffi_jxl::JxlAnimation>) -> f64 {
    match anim {
        Some(a) if a.tps_numerator > 0 => {
            f64::from(ticks) * 1000.0 * f64::from(a.tps_denominator.max(1))
                / f64::from(a.tps_numerator)
        }
        _ => 0.0,
    }
}

impl Decoder for JxlDecoder {
    fn probe(&self) -> EngineInfo {
        let version = ffi_jxl::decoder_version();
        let available = version != UNAVAILABLE;
        let lib = self.ctx.native_bin_dir.join(if cfg!(windows) {
            "libjxl.dll"
        } else {
            "libjxl.so"
        });
        EngineInfo {
            id: EngineId::Libjxl,
            name: "libjxl".to_string(),
            version,
            kind: EngineKind::InProcess,
            license: LIBJXL_LICENSE.to_string(),
            available,
            unavailable_reason: (!available).then(|| {
                format!(
                    "the bundled JPEG XL library could not be loaded from {}",
                    self.ctx.native_bin_dir.display()
                )
            }),
            path: lib.is_file().then(|| lib.display().to_string()),
        }
    }

    fn inspect(&self, path: &Path, limits: &ResourceLimits) -> DoResult<ImageInfo> {
        let bytes = Self::read_file(path)?;
        let never = || false;
        let b = self.basics_via_jxlinfo(path, &bytes, limits, &never)?;
        // `jxlinfo` reads headers only, so no metadata blobs are available without a
        // decode; the blocks are reported by `decode`, and their absence here is honest
        // rather than guessed.
        Ok(Self::build_info(&bytes, &b, &MetadataBlobs::default()))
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
        let container = !is_bare_codestream(&bytes);
        let jbrd = has_jpeg_reconstruction(&bytes);

        // Ask libjxl for reconstruction data only when the container actually has some;
        // `ffi_jxl::decode` enforces every resource limit before allocating.
        let decoded = ffi_jxl::decode(&bytes, jbrd, limits, cancel)?;
        let b = Self::basics_from_decode(&decoded, container, jbrd);
        let info = Self::build_info(&bytes, &b, &decoded.metadata);

        let mut notes = Vec::new();
        if b.orientation != 1 {
            notes.push(format!(
                "EXIF orientation {} is reported, not applied: the samples are as stored",
                b.orientation
            ));
        }
        notes.push(format!(
            "samples are at the codestream's own precision ({}); nothing was quantised",
            match b.precision() {
                SamplePrecision::Float32 => "32-bit float".to_string(),
                p => format!("{p:?}"),
            }
        ));
        if b.alpha_premultiplied {
            notes.push(
                "alpha is premultiplied (associated) as stored; libjxl was told not to un-premultiply, so the pipeline decides"
                    .to_string(),
            );
        }
        if !b.uses_original_profile {
            notes.push(
                "the codestream is XYB-coded, so its samples are a reconstruction of the original colour values, not the originals"
                    .to_string(),
            );
        }

        let color = ColorInfo {
            icc: decoded.icc.clone(),
            cicp: None,
            linear: false,
            hdr_peak_nits: (decoded.intensity_target > 255.0).then_some(decoded.intensity_target),
        };

        let total = decoded.frames.len() as u32;
        let (start, end) = frame.resolve(total)?;
        if start != 0 || end != total {
            notes.push(format!(
                "frames {start}..{end} of {total} were kept; the rest were decoded but not returned"
            ));
        }

        let channels = b.channels();
        let mut frames = Vec::with_capacity((end - start) as usize);
        for i in start..end {
            check_cancel(cancel)?;
            let f = &decoded.frames[i as usize];
            let samples = match &f.samples {
                ffi_jxl::JxlSamples::U8(v) => Samples::U8(v.clone()),
                ffi_jxl::JxlSamples::U16(v) => Samples::U16(v.clone()),
                ffi_jxl::JxlSamples::F32(v) => Samples::F32(v.clone()),
            };
            let mut r = Raster::new(
                b.width,
                b.height,
                channels,
                b.pixel_model(),
                b.alpha_mode(),
                b.precision(),
                samples,
                color.clone(),
            )?;
            if b.is_animation {
                r.timing = Some(FrameTiming {
                    duration_ms: ticks_to_ms(f.duration_ticks, decoded.animation),
                    // Coalescing is on, so frames arrive already composited.
                    disposal: "none".to_string(),
                    blend: "source".to_string(),
                    x: 0,
                    y: 0,
                });
            }
            frames.push(r);
        }

        // The in-process path yields reconstruction bytes only when the loaded libjxl was
        // built with JPEG transcoding. It costs nothing to use what it gives us; when it
        // gives nothing but a `jbrd` box exists, point at the helper rather than spawning
        // a process behind the caller's back.
        let source_jpeg = decoded.jpeg_reconstruction.clone();
        if jbrd {
            if source_jpeg.is_some() {
                notes.push(
                    "the original JPEG byte stream was recovered in-process from the jbrd box"
                        .to_string(),
                );
            } else {
                notes.push(
                    "this file carries JPEG reconstruction data (jbrd box), but the bundled libjxl is built without JPEG transcoding; call JxlDecoder::reconstruct_jpeg, which runs the bundled djxl helper, to rebuild the original JPEG"
                        .to_string(),
                );
            }
        }

        Ok(Decoded {
            sequence: RasterSequence {
                canvas_width: b.width,
                canvas_height: b.height,
                frames,
                is_animation: b.is_animation,
                loop_count: b.loop_count.unwrap_or(0),
            },
            info,
            metadata: decoded.metadata,
            decoded_by: EngineId::Libjxl,
            source_jpeg,
            notes,
        })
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

    fn dec() -> JxlDecoder {
        JxlDecoder::default()
    }

    fn limits() -> ResourceLimits {
        ResourceLimits::default()
    }

    #[test]
    fn probe_reports_the_bundled_library_honestly() {
        let p = dec().probe();
        assert_eq!(p.id, EngineId::Libjxl);
        assert_eq!(p.kind, EngineKind::InProcess);
        assert_eq!(p.license, "BSD-3-Clause");
        if p.available {
            // The bundle pins libjxl 0.12.x and the version is probed, never hard-coded.
            assert!(p.version.starts_with("0."), "{p:?}");
            assert_eq!(p.version, ffi_jxl::decoder_version());
            assert!(p.unavailable_reason.is_none());
        } else {
            assert_eq!(p.version, "unavailable");
            assert!(
                p.unavailable_reason.is_some(),
                "a gate must state its reason"
            );
        }
    }

    #[test]
    fn jbrd_detection_matches_the_corpus() {
        // Only the reconstructible fixture carries a jbrd box.
        assert!(has_jpeg_reconstruction(
            &std::fs::read(fixture("jxl_from_jpeg_reconstructible.jxl")).unwrap()
        ));
        for name in [
            "jxl_lossy_d1.jxl",
            "jxl_lossless_rgba.jxl",
            "jxl_lossless_gray16.jxl",
            "jxl_animation.jxl",
        ] {
            assert!(
                !has_jpeg_reconstruction(&std::fs::read(fixture(name)).unwrap()),
                "{name} must not be reported as reconstructible"
            );
        }
    }

    #[test]
    fn jbrd_detection_never_panics_on_hostile_input() {
        assert!(!has_jpeg_reconstruction(&[]));
        assert!(!has_jpeg_reconstruction(b"jbrd"));
        assert!(!has_jpeg_reconstruction(b"not a jxl file at all"));
        // A valid signature followed by a box claiming a huge or zero size.
        for size in [0u32, 1, 3, u32::MAX] {
            let mut v = JXL_SIGNATURE.to_vec();
            v.extend_from_slice(&size.to_be_bytes());
            v.extend_from_slice(b"ftyp");
            assert!(!has_jpeg_reconstruction(&v), "size {size}");
        }
        // A `jbrd` byte run *inside* a payload must not be mistaken for a box type.
        let mut v = JXL_SIGNATURE.to_vec();
        v.extend_from_slice(&40u32.to_be_bytes());
        v.extend_from_slice(b"jxlc");
        v.extend_from_slice(b"........jbrd............................");
        assert!(!has_jpeg_reconstruction(&v));
    }

    #[test]
    fn bare_codestreams_are_recognised() {
        assert!(is_bare_codestream(&[0xFF, 0x0A, 0x00]));
        assert!(!is_bare_codestream(&JXL_SIGNATURE));
        assert!(!is_bare_codestream(&[]));
    }

    #[test]
    fn jxlinfo_output_is_parsed_from_real_captured_text() {
        // Captured verbatim from native/win-x64/bin/jxlinfo.exe v0.12.0.
        let still = "JPEG XL image, 1024x768, lossy, 8-bit RGB\n\
                     Color space: RGB\nWhite point: D65\nPrimaries: sRGB\n\
                     Transfer function: sRGB\nRendering intent: Relative\n";
        let b = parse_jxlinfo(still, false, false).unwrap();
        assert_eq!((b.width, b.height), (1024, 768));
        assert_eq!(b.color_channels, 3);
        assert!(!b.has_alpha);
        assert_eq!(b.bits_per_sample, 8);
        assert!(!b.is_animation);
        assert!(!b.uses_original_profile, "lossy means XYB");
        assert!(b.warnings.is_empty(), "{:?}", b.warnings);

        let gray16 = "JPEG XL file format container (ISO/IEC 18181-2)\n\
                      JPEG XL image, 1024x64, (possibly) lossless, 16-bit Grayscale\n\
                      Color space: Grayscale\n";
        let b = parse_jxlinfo(gray16, true, false).unwrap();
        assert_eq!((b.width, b.height), (1024, 64));
        assert_eq!(b.color_channels, 1);
        assert_eq!(b.bits_per_sample, 16);
        assert_eq!(b.precision(), SamplePrecision::Int16);
        assert_eq!(b.pixel_model(), PixelModel::Gray);
        assert!(b.uses_original_profile);

        let anim = "JPEG XL animation, 96x64, (possibly) lossless, 8-bit RGB+Alpha\n\
                    Color space: RGB\n\
                    Frame: Full image size, duration: 100.0 ms\n\
                    Frame: 51x49 at position (8,8), duration: 200.0 ms\n\
                    Frame: 51x49 at position (26,8), duration: 50.0 ms\n\
                    Frame: 51x49 at position (44,8), duration: 300.0 ms\n\
                    Animation length: 0.650 seconds (looping)\n";
        let b = parse_jxlinfo(anim, false, false).unwrap();
        assert!(b.is_animation);
        assert!(b.has_alpha);
        assert_eq!(b.channels(), 4);
        assert_eq!(b.pixel_model(), PixelModel::Rgba);
        assert_eq!(b.frame_durations_ms, vec![100.0, 200.0, 50.0, 300.0]);
        assert_eq!(b.frame_count(), 4);
        assert_eq!(b.loop_count, Some(0), "(looping) means loop forever");

        let recon = "JPEG XL file format container (ISO/IEC 18181-2)\n\
                     JPEG XL image, 1024x768, (possibly) lossless, 8-bit RGB\n\
                     JPEG bitstream reconstruction data available\n";
        let b = parse_jxlinfo(recon, true, true).unwrap();
        assert!(b.jpeg_reconstruction_available);
        assert!(
            b.variant().contains("JPEG reconstruction data"),
            "{}",
            b.variant()
        );

        // Text that is not a JPEG XL header is an error, not a guess.
        assert_eq!(
            parse_jxlinfo("Error: not a jxl\n", false, false)
                .unwrap_err()
                .code,
            ErrorCode::MalformedInput
        );
    }

    #[test]
    fn parse_disagreement_with_the_container_walk_is_reported() {
        let text = "JPEG XL image, 8x8, lossy, 8-bit RGB\n\
                    JPEG bitstream reconstruction data available\n";
        let b = parse_jxlinfo(text, true, false).unwrap();
        assert!(!b.jpeg_reconstruction_available, "the structure wins");
        assert!(
            b.warnings.iter().any(|w| w.contains("jbrd")),
            "{:?}",
            b.warnings
        );
    }

    #[test]
    fn inspect_reports_basic_info_without_decoding_pixels() {
        let d = dec();
        if !d.probe().available {
            eprintln!("libjxl unavailable; inspect test not run");
            return;
        }
        let info = d.inspect(&fixture("jxl_lossy_d1.jxl"), &limits()).unwrap();
        assert_eq!(info.format, Format::Jxl);
        assert_eq!(info.inspected_by, EngineId::Libjxl);
        assert_eq!((info.width, info.height), (1024, 768));
        assert_eq!(info.channels, 3);
        assert_eq!(info.precision, SamplePrecision::Int8);
        assert!(!info.is_animation);

        // 16-bit grayscale must be reported as 16-bit, never as 8.
        let info = d
            .inspect(&fixture("jxl_lossless_gray16.jxl"), &limits())
            .unwrap();
        assert_eq!(info.precision, SamplePrecision::Int16);
        assert_eq!(info.pixel_model, PixelModel::Gray);
        assert_eq!(info.channels, 1);
    }

    #[test]
    fn inspect_says_whether_reconstruction_data_is_present() {
        let d = dec();
        if !d.probe().available {
            return;
        }
        let yes = d
            .inspect(&fixture("jxl_from_jpeg_reconstructible.jxl"), &limits())
            .unwrap();
        assert!(
            yes.variant.contains("JPEG reconstruction data"),
            "{}",
            yes.variant
        );
        let no = d.inspect(&fixture("jxl_lossy_d1.jxl"), &limits()).unwrap();
        assert!(
            !no.variant.contains("JPEG reconstruction data"),
            "{}",
            no.variant
        );
    }

    #[test]
    fn inspect_and_decode_agree_on_the_basic_shape() {
        let d = dec();
        if !d.probe().available {
            return;
        }
        for name in [
            "jxl_lossy_d1.jxl",
            "jxl_lossless_rgba.jxl",
            "jxl_animation.jxl",
        ] {
            let i = d.inspect(&fixture(name), &limits()).unwrap();
            let out = d
                .decode(
                    &fixture(name),
                    FrameSelection::All,
                    &limits(),
                    &never_cancel(),
                )
                .unwrap();
            assert_eq!(
                (i.width, i.height),
                (out.info.width, out.info.height),
                "{name}"
            );
            assert_eq!(i.channels, out.info.channels, "{name}");
            assert_eq!(i.precision, out.info.precision, "{name}");
            assert_eq!(i.is_animation, out.info.is_animation, "{name}");
            assert_eq!(i.frames.len(), out.info.frames.len(), "{name}");
            assert_eq!(i.file_digest, out.info.file_digest, "{name}");
        }
    }

    #[test]
    fn sixteen_bit_codestreams_are_not_quantised_on_decode() {
        let d = dec();
        if !d.probe().available {
            return;
        }
        let out = d
            .decode(
                &fixture("jxl_lossless_gray16.jxl"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        let r = out.first().unwrap();
        assert_eq!(r.source_precision, SamplePrecision::Int16);
        assert!(
            matches!(r.samples, Samples::U16(_)),
            "16-bit samples must stay 16-bit, got {:?}",
            r.samples.format()
        );
        // And they must really use more than 8 bits of range.
        let Samples::U16(v) = &r.samples else {
            unreachable!()
        };
        assert!(
            v.iter().any(|s| s % 257 != 0),
            "a genuinely 16-bit ramp must contain values that are not 8-bit replicas"
        );
        assert!(
            out.notes.iter().any(|n| n.contains("Int16")),
            "{:?}",
            out.notes
        );
    }

    #[test]
    fn eight_bit_rgba_decodes_with_straight_alpha() {
        let d = dec();
        if !d.probe().available {
            return;
        }
        let out = d
            .decode(
                &fixture("jxl_lossless_rgba.jxl"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        let r = out.first().unwrap();
        assert_eq!(r.channels, 4);
        assert_eq!(r.model, PixelModel::Rgba);
        assert_eq!(r.alpha, AlphaMode::Straight);
        assert!(matches!(r.samples, Samples::U8(_)));
        assert_eq!(r.samples.len(), (r.width * r.height * 4) as usize);
    }

    #[test]
    fn animation_frame_count_and_timing_survive_the_decode() {
        let d = dec();
        if !d.probe().available {
            return;
        }
        let out = d
            .decode(
                &fixture("jxl_animation.jxl"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        assert!(out.sequence.is_animation);
        assert_eq!(out.sequence.frames.len(), 4);
        let ms: Vec<f64> = out
            .sequence
            .frames
            .iter()
            .map(|f| f.timing.as_ref().unwrap().duration_ms)
            .collect();
        // The same durations jxlinfo prints for this fixture.
        assert_eq!(ms, vec![100.0, 200.0, 50.0, 300.0]);
        // Every frame is the full canvas.
        for f in &out.sequence.frames {
            assert_eq!(
                (f.width, f.height),
                (out.sequence.canvas_width, out.sequence.canvas_height)
            );
        }
        // And an animation is never silently reduced to one frame.
        assert_eq!(
            out.into_single().unwrap_err().code,
            ErrorCode::IncompatibleParameters
        );
    }

    #[test]
    fn an_explicit_frame_selection_is_honoured_and_recorded() {
        let d = dec();
        if !d.probe().available {
            return;
        }
        let all = d
            .decode(
                &fixture("jxl_animation.jxl"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        let one = d
            .decode(
                &fixture("jxl_animation.jxl"),
                FrameSelection::Index(2),
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!(one.sequence.frames.len(), 1);
        assert_eq!(
            one.sequence.frames[0].samples,
            all.sequence.frames[2].samples
        );
        assert!(
            one.notes.iter().any(|n| n.contains("of 4")),
            "{:?}",
            one.notes
        );
        assert_eq!(
            d.decode(
                &fixture("jxl_animation.jxl"),
                FrameSelection::Index(99),
                &limits(),
                &never_cancel()
            )
            .unwrap_err()
            .code,
            ErrorCode::ParameterOutOfRange
        );
    }

    #[test]
    fn reconstruct_jpeg_rebuilds_the_original_byte_for_byte() {
        let d = dec();
        if d.context().helper(helpers::DJXL).is_none() {
            eprintln!("djxl helper absent; reconstruction test not run");
            return;
        }
        let jpeg = d
            .reconstruct_jpeg(
                &fixture("jxl_from_jpeg_reconstructible.jxl"),
                &never_cancel(),
            )
            .unwrap();
        // This fixture was made from the q92 4:2:0 JPEG in the same corpus.
        let original = std::fs::read(fixture("photo_synthetic_q92_420.jpg")).unwrap();
        assert_eq!(
            jpeg, original,
            "reconstruction must be byte-identical to the original JPEG"
        );
    }

    #[test]
    fn reconstruct_jpeg_refuses_files_without_reconstruction_data() {
        let d = dec();
        // The jbrd gate fires before the helper is even located, so this holds regardless
        // of whether djxl is installed — which is exactly the point: djxl on its own would
        // return a re-encoded lossy JPEG here and exit 0.
        let e = d
            .reconstruct_jpeg(&fixture("jxl_lossy_d1.jxl"), &never_cancel())
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedVariant);
        assert!(e.message.contains("jbrd"), "{e:?}");
    }

    #[test]
    fn a_reconstructible_file_says_so_in_its_decode_notes() {
        let d = dec();
        if !d.probe().available {
            return;
        }
        let out = d
            .decode(
                &fixture("jxl_from_jpeg_reconstructible.jxl"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        assert!(
            out.notes
                .iter()
                .any(|n| n.contains("jbrd") || n.contains("reconstruct")),
            "{:?}",
            out.notes
        );
        // With this build of libjxl the in-process path yields nothing; if a future bundle
        // supports transcoding, the bytes must appear instead. Both are acceptable, a
        // silent mismatch is not.
        if ffi_jxl::supports_jpeg_reconstruction() {
            assert!(out.source_jpeg.is_some());
        } else {
            assert!(out.source_jpeg.is_none());
        }
    }

    #[test]
    fn malformed_input_gives_a_structured_error_and_never_panics() {
        let d = dec();
        if !d.probe().available {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let junk = dir.path().join("junk.jxl");
        std::fs::write(&junk, b"this is definitely not a JPEG XL codestream").unwrap();
        let e = d
            .decode(&junk, FrameSelection::All, &limits(), &never_cancel())
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::MalformedInput, "{e:?}");

        // A truncated real file must also be reported, not panicked on.
        let full = std::fs::read(fixture("jxl_lossy_d1.jxl")).unwrap();
        let cut = dir.path().join("cut.jxl");
        std::fs::write(&cut, &full[..full.len() / 3]).unwrap();
        let e = d
            .decode(&cut, FrameSelection::All, &limits(), &never_cancel())
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::MalformedInput, "{e:?}");

        assert_eq!(
            d.inspect(&fixture("no_such_file.jxl"), &limits())
                .unwrap_err()
                .code,
            ErrorCode::Io
        );
    }

    #[test]
    fn limits_fire_before_pixel_buffers_are_allocated() {
        let d = dec();
        if !d.probe().available {
            return;
        }
        let tight = ResourceLimits {
            max_dimension: 16,
            ..Default::default()
        };
        assert_eq!(
            d.decode(
                &fixture("jxl_lossy_d1.jxl"),
                FrameSelection::All,
                &tight,
                &never_cancel()
            )
            .unwrap_err()
            .code,
            ErrorCode::LimitExceeded
        );
        assert_eq!(
            d.inspect(&fixture("jxl_lossy_d1.jxl"), &tight)
                .unwrap_err()
                .code,
            ErrorCode::LimitExceeded
        );
        let few_frames = ResourceLimits {
            max_frames: 2,
            ..Default::default()
        };
        assert_eq!(
            d.inspect(&fixture("jxl_animation.jxl"), &few_frames)
                .unwrap_err()
                .code,
            ErrorCode::LimitExceeded
        );
    }

    #[test]
    fn cancellation_is_reported_as_canceled() {
        let d = dec();
        if !d.probe().available {
            return;
        }
        let e = d
            .decode(
                &fixture("jxl_lossy_d1.jxl"),
                FrameSelection::All,
                &limits(),
                &|| true,
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }
}
