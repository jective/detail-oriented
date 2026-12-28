//! WebP encoding through libwebp (`libwebp-sys`, statically linked).
//!
//! # The parameter contract
//!
//! Every field of [`WebpParams`] reaches a real `WebPConfig` / `WebPAnimEncoderOptions`
//! field, or is rejected with a named reason. Nothing is silently dropped. The
//! combinations libwebp forbids are refused *before* the encoder runs, so the caller gets
//! a parameter error rather than an opaque engine failure:
//!
//! | Requested | Refused when | Why |
//! |---|---|---|
//! | `near_lossless != 100` | not `lossless` | `WebPConfig.near_lossless` only acts on the VP8L path |
//! | `sharp_yuv` | `lossless` | `use_sharp_yuv` tunes the RGB→YUV conversion, which VP8L never performs |
//! | `target_size != 0` | `lossless` | the size search is a lossy rate-control loop |
//! | `target_size != 0` | `passes < 2` | the search *is* the `pass` iteration; one pass cannot converge |
//! | `lossless_preset` | not `lossless` | `WebPConfigLosslessPreset` sets VP8L method/quality |
//! | `near_lossless != 100` | `exact` | libwebp's `GetResidual` skips the near-lossless quantiser whenever `exact` is set, so the setting would be silently ignored |
//!
//! # Lossless
//!
//! A **sample-lossless** claim requires all three of `lossless`, `near_lossless == 100`
//! and `exact`, and is then *verified numerically* by decoding the produced bitstream and
//! comparing every sample — including the RGB hidden under fully transparent pixels, which
//! is exactly what `exact` preserves. `lossless` without `exact` is still encoded, but the
//! notes warn that libwebp may rewrite invisible RGB for density. Quality 100 is never
//! treated as lossless.
//!
//! # Format limits, stated rather than worked around
//!
//! WebP stores 8-bit RGB(A) only, at most
//! [`ffi_webp::WEBP_MAX_DIMENSION`]x[`ffi_webp::WEBP_MAX_DIMENSION`] pixels. A 16-bit or
//! float source is reduced explicitly, with the source precision named in the notes; an
//! oversize image is refused with [`ErrorCode::UnsupportedByFormat`] naming the real limit.
//! Multi-frame input is encoded as a real animation — it is never flattened to one frame.

use crate::api::{
    check_cancel, incompatible, out_of_range, wrong_params, EncodeInput, Encoded, Encoder,
};
use crate::ffi_webp;
use do_raster::{Raster, Samples};
use do_types::capability::{EngineInfo, EngineKind, MetadataKind};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::params::{EncodeParams, WebpPreset};
use libwebp_sys as w;

use crate::decode_webp::LIBWEBP_LICENSE;

/// libwebp's own animation background default (`WebPAnimEncoderOptionsInit`), opaque white.
///
/// There is no user-facing parameter for the animation background colour, so the library
/// default is preserved verbatim rather than invented.
const LIBWEBP_DEFAULT_ANIM_BACKGROUND: u32 = 0xFFFF_FFFF;

/// The libwebp encoding adapter for [`Format::Webp`].
#[derive(Debug, Clone, Default)]
pub struct WebpEncoder;

impl WebpEncoder {
    /// Construct the adapter. libwebp is linked statically, so there is nothing to locate.
    pub fn new() -> Self {
        Self
    }

    /// Version string combining the encode and mux libraries actually linked in.
    pub fn version(&self) -> String {
        format!(
            "{} (mux {})",
            ffi_webp::encoder_version(),
            ffi_webp::mux_version()
        )
    }
}

/// Map the app's preset enum onto libwebp's.
fn preset_of(p: WebpPreset) -> w::WebPPreset {
    match p {
        WebpPreset::Default => w::WebPPreset::WEBP_PRESET_DEFAULT,
        WebpPreset::Picture => w::WebPPreset::WEBP_PRESET_PICTURE,
        WebpPreset::Photo => w::WebPPreset::WEBP_PRESET_PHOTO,
        WebpPreset::Drawing => w::WebPPreset::WEBP_PRESET_DRAWING,
        WebpPreset::Icon => w::WebPPreset::WEBP_PRESET_ICON,
        WebpPreset::Text => w::WebPPreset::WEBP_PRESET_TEXT,
    }
}

/// Validate every range and every forbidden combination, then build the FFI request.
///
/// `notes` collects honest remarks about interactions that were applied rather than
/// refused (a preset whose method/quality the explicit fields then overrode, for example).
fn build_request(
    p: &do_types::params::WebpParams,
    notes: &mut Vec<String>,
) -> DoResult<ffi_webp::WebpConfigRequest> {
    // --- individual ranges -------------------------------------------------------------
    if !(0.0..=100.0).contains(&p.quality) || !p.quality.is_finite() {
        return Err(out_of_range("quality", p.quality, "0–100"));
    }
    if p.method > 6 {
        return Err(out_of_range("method", p.method, "0–6"));
    }
    if p.near_lossless > 100 {
        return Err(out_of_range("near_lossless", p.near_lossless, "0–100"));
    }
    if p.sns_strength > 100 {
        return Err(out_of_range("sns_strength", p.sns_strength, "0–100"));
    }
    if p.filter_strength > 100 {
        return Err(out_of_range("filter_strength", p.filter_strength, "0–100"));
    }
    if p.filter_sharpness > 7 {
        return Err(out_of_range("filter_sharpness", p.filter_sharpness, "0–7"));
    }
    if p.alpha_filtering > 2 {
        return Err(out_of_range(
            "alpha_filtering",
            p.alpha_filtering,
            "0–2 (none/fast/best)",
        ));
    }
    if p.alpha_quality > 100 {
        return Err(out_of_range("alpha_quality", p.alpha_quality, "0–100"));
    }
    if !(1..=10).contains(&p.passes) {
        return Err(out_of_range("passes", p.passes, "1–10"));
    }
    if !(1..=4).contains(&p.segments) {
        return Err(out_of_range("segments", p.segments, "1–4"));
    }
    if let Some(l) = p.lossless_preset {
        if l > 9 {
            return Err(out_of_range("lossless_preset", l, "0–9"));
        }
    }

    // --- forbidden combinations --------------------------------------------------------
    if p.near_lossless != 100 && !p.lossless {
        return Err(incompatible(format!(
            "near_lossless = {} needs lossless mode: WebPConfig.near_lossless only acts on the VP8L path",
            p.near_lossless
        ))
        .with_suggestion("Enable lossless, or set near_lossless to 100 (off)"));
    }
    if p.sharp_yuv && p.lossless {
        return Err(incompatible(
            "sharp_yuv cannot be combined with lossless: use_sharp_yuv tunes the RGB→YUV conversion, which lossless VP8L never performs",
        )
        .with_suggestion("Turn sharp_yuv off for lossless, or switch to lossy"));
    }
    if p.target_size > 0 && p.lossless {
        return Err(incompatible(
            "target_size cannot be combined with lossless: WebPConfig.target_size drives a lossy rate-control search",
        )
        .with_suggestion("Set target_size to 0 for lossless output"));
    }
    if p.target_size > 0 && p.passes < 2 {
        return Err(incompatible(format!(
            "target_size = {} needs passes >= 2: libwebp performs the size search across `pass` iterations, so a single pass cannot converge",
            p.target_size
        ))
        .with_suggestion("Raise passes (libwebp's cwebp uses 6 for -size), or set target_size to 0"));
    }
    if p.lossless_preset.is_some() && !p.lossless {
        return Err(incompatible(
            "lossless_preset needs lossless mode: WebPConfigLosslessPreset only sets the VP8L method and quality",
        )
        .with_suggestion("Enable lossless, or clear lossless_preset"));
    }
    if p.near_lossless != 100 && p.exact {
        // Verified against libwebp's own source: `GetResidual` in `enc/predictor_enc.c`
        // takes the plain-prediction branch whenever `exact` is set, so the near-lossless
        // quantiser never runs, and the other near-lossless entry point in `enc/vp8l_enc.c`
        // additionally requires the predictor transform to be off. Requesting both would
        // therefore silently ignore `near_lossless`, so it is refused instead.
        return Err(incompatible(format!(
            "near_lossless = {} cannot be combined with exact: near-lossless deliberately alters samples for density while exact preserves them, and libwebp skips the near-lossless quantiser entirely when exact is set",
            p.near_lossless
        ))
        .with_suggestion(
            "Turn exact off to use near-lossless, or set near_lossless to 100 to keep exact sample preservation",
        ));
    }
    if p.target_size > i32::MAX as u32 {
        return Err(out_of_range(
            "target_size",
            p.target_size,
            "0–2147483647 bytes",
        ));
    }
    if p.anim_kmax > 0 && p.anim_kmin >= p.anim_kmax {
        return Err(incompatible(format!(
            "anim_kmin ({}) must be below anim_kmax ({}) when keyframes are bounded",
            p.anim_kmin, p.anim_kmax
        )));
    }
    if p.anim_kmin > i32::MAX as u32 || p.anim_kmax > i32::MAX as u32 {
        return Err(out_of_range(
            "anim_kmin/anim_kmax",
            format!("{}/{}", p.anim_kmin, p.anim_kmax),
            "0–2147483647",
        ));
    }

    // --- applied interactions, recorded rather than hidden -----------------------------
    if let Some(l) = p.lossless_preset {
        notes.push(format!(
            "lossless preset {l} was applied first (WebPConfigLosslessPreset); the explicit method {} and quality {} then overrode the method and quality it chose",
            p.method, p.quality
        ));
    }
    if p.preset != WebpPreset::Default {
        // `WebPConfigInitInternal` applies the preset first, and it only writes
        // `sns_strength`, `filter_strength`, `filter_sharpness` and the `preprocessing`
        // dithering bit. The first three are then overwritten by this struct's explicit
        // fields, so the preset's *only* surviving effect is `preprocessing`, which just
        // WEBP_PRESET_PHOTO turns on. Say so rather than implying a broader effect.
        notes.push(format!(
            "WebP preset {:?} was applied first; it sets sns_strength/filter_strength/filter_sharpness, which the explicit values ({}/{}/{}) then overrode. Its only remaining effect is libwebp's `preprocessing` dithering bit, which only the Photo preset enables",
            p.preset, p.sns_strength, p.filter_strength, p.filter_sharpness
        ));
    }
    if p.exact && !p.lossless {
        notes.push(
            "exact was requested in lossy mode: WebPConfig.exact stops libwebp from rewriting RGB under transparent pixels, but lossy coding quantises those samples anyway, so they are not preserved bit-for-bit"
                .to_string(),
        );
    }
    if p.target_size > 0 {
        notes.push(format!(
            "target_size = {} bytes drives libwebp's rate-control search over {} passes; quality {} is the starting point, not the final quality",
            p.target_size, p.passes, p.quality
        ));
    }
    if !p.alpha_compression {
        notes.push(
            "alpha_compression is off: the alpha plane is stored uncompressed (WebPConfig.alpha_compression = 0)"
                .to_string(),
        );
    }

    Ok(ffi_webp::WebpConfigRequest {
        lossless: p.lossless,
        quality: p.quality,
        method: i32::from(p.method),
        preset: preset_of(p.preset),
        lossless_preset: p.lossless_preset.map(i32::from),
        near_lossless: i32::from(p.near_lossless),
        exact: p.exact,
        use_sharp_yuv: p.sharp_yuv,
        sns_strength: i32::from(p.sns_strength),
        filter_strength: i32::from(p.filter_strength),
        filter_sharpness: i32::from(p.filter_sharpness),
        filter_type: i32::from(p.strong_filter),
        autofilter: p.autofilter,
        alpha_compression: i32::from(p.alpha_compression),
        alpha_filtering: i32::from(p.alpha_filtering),
        alpha_quality: i32::from(p.alpha_quality),
        pass: i32::from(p.passes),
        segments: i32::from(p.segments),
        target_size: p.target_size as i32,
        // libwebp's own multi-threading switch; 1 lets it use a worker thread per pass.
        thread_level: 1,
    })
}

/// Refuse an image WebP's 14-bit dimension fields cannot address, naming the real limit.
fn check_dimensions(width: u32, height: u32) -> DoResult<()> {
    let max = ffi_webp::WEBP_MAX_DIMENSION;
    if width == 0 || height == 0 {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            format!("WebP cannot encode a {width}x{height} image"),
        ));
    }
    if width > max || height > max {
        return Err(DoError::new(
            ErrorCode::UnsupportedByFormat,
            format!(
                "WebP stores at most {max}x{max} pixels (14-bit dimension fields); this image is {width}x{height}"
            ),
        )
        .with_suggestion("Choose PNG, JPEG XL, AVIF or TIFF, or resize below the WebP limit"));
    }
    Ok(())
}

/// Straight-alpha RGBA8 samples for one frame, reducing precision explicitly and saying so.
fn frame_rgba8(r: &Raster, notes: &mut Vec<String>, index: usize) -> DoResult<Vec<u8>> {
    check_dimensions(r.width, r.height)?;
    match &r.samples {
        Samples::U8(_) => {}
        Samples::U16(_) => notes.push(format!(
            "frame {index}: 16-bit samples ({:?}) were reduced to 8 bits because WebP stores 8-bit RGB(A) only",
            r.source_precision
        )),
        Samples::F32(_) => notes.push(format!(
            "frame {index}: float samples were clamped to 0–1 and reduced to 8 bits because WebP stores 8-bit RGB(A) only"
        )),
    }
    if r.alpha == do_types::inspect::AlphaMode::Premultiplied {
        notes.push(format!(
            "frame {index}: the source declared premultiplied alpha and was un-premultiplied; WebP stores straight alpha"
        ));
        return crate::pixels::to_rgba8(&crate::pixels::unpremultiply(r)?);
    }
    crate::pixels::to_rgba8(r)
}

/// Per-frame start timestamps in milliseconds plus the closing timestamp libwebp needs to
/// fix the final frame's duration.
fn animation_timestamps(input: &EncodeInput) -> DoResult<(Vec<i32>, i32)> {
    let mut starts = Vec::with_capacity(input.sequence.frames.len());
    let mut t: i64 = 0;
    for (i, f) in input.sequence.frames.iter().enumerate() {
        let timing = f.timing.as_ref().ok_or_else(|| {
            incompatible(format!(
                "frame {i} of {} has no duration; an animated WebP needs a duration for every frame",
                input.sequence.frames.len()
            ))
            .with_suggestion(
                "Supply frame timing, or export the frames as separate still images",
            )
        })?;
        if !timing.duration_ms.is_finite() || timing.duration_ms < 0.0 {
            return Err(out_of_range(
                &format!("frame {i} duration_ms"),
                timing.duration_ms,
                "0 or more milliseconds",
            ));
        }
        starts.push(i32::try_from(t).map_err(|_| {
            incompatible("the animation is longer than libwebp's 32-bit millisecond timeline")
        })?);
        t += timing.duration_ms.round() as i64;
    }
    let end = i32::try_from(t).map_err(|_| {
        incompatible("the animation is longer than libwebp's 32-bit millisecond timeline")
    })?;
    Ok((starts, end))
}

/// Record what could and could not be embedded, then attach the chunks WebP carries.
fn attach(bitstream: Vec<u8>, input: &EncodeInput, out: &mut Encoded) -> DoResult<Vec<u8>> {
    let md = input.metadata;
    if let Some(iptc) = &md.iptc {
        out.refused(
            MetadataKind::Iptc,
            format!(
                "the WebP container defines no IPTC-IIM chunk; {} bytes were not written",
                iptc.len()
            ),
        );
    }
    if !md.native_text.is_empty() {
        out.refused(
            MetadataKind::NativeText,
            format!(
                "the WebP container has no text chunk; {} record(s) were not written",
                md.native_text.len()
            ),
        );
    }
    if input.density.is_some() {
        out.note(
            "WebP has no physical-density chunk; the requested density can only travel inside the EXIF block"
                .to_string(),
        );
    }
    if let Some(o) = input.orientation {
        if o.0 != 1 {
            out.note(format!(
                "WebP has no orientation field; EXIF orientation {} can only travel inside the EXIF block",
                o.0
            ));
        }
    }
    let (bytes, written) = ffi_webp::attach_metadata(&bitstream, md)?;
    for k in &written {
        out.wrote(*k);
    }
    // Anything supplied, carriable in principle, but not actually written (an empty blob).
    for (kind, present) in [
        (MetadataKind::Icc, md.icc.as_ref()),
        (MetadataKind::Exif, md.exif.as_ref()),
        (MetadataKind::Xmp, md.xmp.as_ref()),
    ] {
        if present.is_some() && !written.contains(&kind) {
            out.refused(kind, "the supplied blob was empty, so no chunk was written");
        }
    }
    Ok(bytes)
}

impl Encoder for WebpEncoder {
    fn probe(&self) -> EngineInfo {
        EngineInfo {
            id: EngineId::Libwebp,
            name: "libwebp".to_string(),
            version: self.version(),
            kind: EngineKind::InProcess,
            license: LIBWEBP_LICENSE.to_string(),
            available: true,
            unavailable_reason: None,
            path: None,
        }
    }

    fn encode(
        &self,
        input: &EncodeInput,
        params: &EncodeParams,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Encoded> {
        let EncodeParams::Webp(p) = params else {
            return Err(wrong_params(Format::Webp));
        };
        check_cancel(cancel)?;

        let mut out = Encoded::new(Vec::new(), EngineId::Libwebp, self.version());
        let mut notes: Vec<String> = Vec::new();
        let req = build_request(p, &mut notes)?;

        let frames = &input.sequence.frames;
        if frames.is_empty() {
            return Err(incompatible("WebP output needs at least one frame"));
        }
        let (canvas_w, canvas_h) = (
            input.sequence.canvas_width.max(frames[0].width),
            input.sequence.canvas_height.max(frames[0].height),
        );
        check_dimensions(canvas_w, canvas_h)?;
        for (i, f) in frames.iter().enumerate() {
            if f.width != canvas_w || f.height != canvas_h {
                return Err(incompatible(format!(
                    "frame {i} is {}x{} but the canvas is {canvas_w}x{canvas_h}; WebP animation frames must be supplied already composited to the canvas",
                    f.width, f.height
                )));
            }
        }

        // Sample-lossless is a three-part contract, never "quality 100".
        let claims_lossless = p.lossless && p.near_lossless == 100 && p.exact;
        if p.lossless && !p.exact {
            notes.push(
                "lossless was requested without `exact`: libwebp may rewrite the RGB hidden under fully transparent pixels for better compression, so the result is lossless only for visible samples"
                    .to_string(),
            );
        }
        if p.lossless && p.near_lossless != 100 {
            notes.push(format!(
                "near_lossless = {} preprocesses the samples before lossless coding, so the result is NOT sample-exact (100 turns it off)",
                p.near_lossless
            ));
        }
        if !p.lossless && p.quality >= 100.0 {
            notes.push(
                "quality 100 is the top of the lossy VP8 scale, not lossless; enable lossless mode for sample-exact output"
                    .to_string(),
            );
        }

        // --- encode ---------------------------------------------------------------------
        let rgba: Vec<Vec<u8>> = frames
            .iter()
            .enumerate()
            .map(|(i, f)| {
                check_cancel(cancel)?;
                frame_rgba8(f, &mut notes, i)
            })
            .collect::<DoResult<_>>()?;

        let bitstream = if frames.len() == 1 {
            ffi_webp::encode_still(&rgba[0], canvas_w, canvas_h, &req)?
        } else {
            if !input.sequence.is_animation {
                notes.push(format!(
                    "{} images were supplied as pages rather than an animation; WebP stores multiple images only as a timed animation, so they were written as animation frames",
                    frames.len()
                ));
            }
            let (starts, end) = animation_timestamps(input)?;
            let enc_frames: Vec<ffi_webp::WebpEncodeFrame<'_>> = rgba
                .iter()
                .zip(starts.iter())
                .map(|(r, &timestamp_ms)| ffi_webp::WebpEncodeFrame {
                    rgba: r,
                    timestamp_ms,
                })
                .collect();
            let anim = ffi_webp::WebpAnimOptions {
                kmin: p.anim_kmin as i32,
                kmax: p.anim_kmax as i32,
                allow_mixed: p.anim_allow_mixed,
                minimize_size: p.anim_minimize_size,
                loop_count: input.sequence.loop_count as i32,
                background: LIBWEBP_DEFAULT_ANIM_BACKGROUND,
            };
            notes.push(format!(
                "encoded as a {}-frame animation ({} ms total, loop count {})",
                frames.len(),
                end,
                input.sequence.loop_count
            ));
            ffi_webp::encode_animation(&enc_frames, canvas_w, canvas_h, end, &req, &anim, cancel)?
        };

        // --- verify a lossless claim numerically, never by assertion --------------------
        if claims_lossless {
            check_cancel(cancel)?;
            let mismatches = verify_sample_exact(&bitstream, &rgba, canvas_w, canvas_h, cancel)?;
            if mismatches == 0 {
                notes.push(format!(
                    "sample-lossless verified: lossless + near_lossless 100 + exact, {} frame(s) re-decoded and compared, 0 differing samples including RGB under alpha 0",
                    rgba.len()
                ));
            } else {
                return Err(DoError::new(
                    ErrorCode::LosslessContractViolation,
                    format!(
                        "the lossless WebP encode produced {mismatches} differing sample(s) when re-decoded"
                    ),
                )
                .with_detail("verified by re-decoding the produced bitstream with libwebp"));
            }
        }

        let bytes = attach(bitstream, input, &mut out)?;
        out.bytes = bytes;
        out.notes.extend(notes);
        Ok(out)
    }
}

/// Re-decode the produced bitstream and count samples that differ from the input.
fn verify_sample_exact(
    bitstream: &[u8],
    rgba: &[Vec<u8>],
    width: u32,
    height: u32,
    cancel: &dyn Fn() -> bool,
) -> DoResult<u64> {
    let mut mismatches = 0u64;
    if rgba.len() == 1 {
        let back = ffi_webp::decode_rgba(bitstream, width, height)?;
        mismatches += count_diff(&back, &rgba[0]);
    } else {
        let anim = ffi_webp::decode_animation(bitstream, cancel)?;
        if anim.frames.len() != rgba.len() {
            return Err(DoError::new(
                ErrorCode::LosslessContractViolation,
                format!(
                    "the encoded animation re-decodes to {} frames, {} were supplied",
                    anim.frames.len(),
                    rgba.len()
                ),
            ));
        }
        for (a, b) in anim.frames.iter().zip(rgba.iter()) {
            mismatches += count_diff(&a.rgba, b);
        }
    }
    Ok(mismatches)
}

fn count_diff(a: &[u8], b: &[u8]) -> u64 {
    if a.len() != b.len() {
        return a.len().abs_diff(b.len()) as u64 + 1;
    }
    a.iter().zip(b.iter()).filter(|(x, y)| x != y).count() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{never_cancel, MetadataBlobs};
    use do_raster::{ColorInfo, FrameTiming, RasterSequence};
    use do_types::capability::{PixelModel, SamplePrecision};
    use do_types::inspect::AlphaMode;
    use do_types::params::WebpParams;
    use std::path::PathBuf;

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/generated")
            .join(name)
    }

    fn rgba_raster(w: u32, h: u32, data: Vec<u8>) -> Raster {
        Raster::new(
            w,
            h,
            4,
            PixelModel::Rgba,
            AlphaMode::Straight,
            SamplePrecision::Int8,
            Samples::U8(data),
            ColorInfo::default(),
        )
        .unwrap()
    }

    /// Deterministic RGBA with real colour hidden under fully transparent pixels.
    fn hidden_rgb(w: u32, h: u32) -> Vec<u8> {
        let mut v = Vec::with_capacity((w * h * 4) as usize);
        for i in 0..(w * h) {
            v.extend_from_slice(&[
                (i * 37 % 251) as u8,
                (i * 91 % 253) as u8,
                (i * 17 % 249) as u8,
                if i % 3 == 0 { 0 } else { 255 },
            ]);
        }
        v
    }

    fn seq(frames: Vec<Raster>) -> RasterSequence {
        let (w, h) = (frames[0].width, frames[0].height);
        RasterSequence {
            canvas_width: w,
            canvas_height: h,
            frames,
            is_animation: false,
            loop_count: 0,
        }
    }

    fn lossless_params() -> WebpParams {
        WebpParams {
            lossless: true,
            quality: 100.0,
            near_lossless: 100,
            exact: true,
            ..Default::default()
        }
    }

    fn enc(s: &RasterSequence, md: &MetadataBlobs, p: &WebpParams) -> DoResult<Encoded> {
        let input = EncodeInput::new(s, md);
        WebpEncoder::new().encode(&input, &EncodeParams::Webp(p.clone()), &never_cancel())
    }

    #[test]
    fn probe_reports_the_linked_library_version() {
        let p = WebpEncoder::new().probe();
        assert_eq!(p.id, EngineId::Libwebp);
        assert_eq!(p.kind, EngineKind::InProcess);
        assert_eq!(p.license, "BSD-3-Clause");
        assert!(p.version.contains(&ffi_webp::encoder_version()));
    }

    #[test]
    fn lossless_with_exact_is_sample_exact_including_rgb_under_alpha_zero() {
        let (w, h) = (32u32, 16u32);
        let src = hidden_rgb(w, h);
        let s = seq(vec![rgba_raster(w, h, src.clone())]);
        let md = MetadataBlobs::default();
        let out = enc(&s, &md, &lossless_params()).unwrap();

        // The claim must be present and must say it was verified.
        assert!(
            out.notes
                .iter()
                .any(|n| n.contains("sample-lossless verified")),
            "{:?}",
            out.notes
        );
        // And it must actually hold, checked here independently of the encoder's own check.
        let back = ffi_webp::decode_rgba(&out.bytes, w, h).unwrap();
        assert_eq!(back, src, "hidden RGB under alpha 0 must survive");
    }

    #[test]
    fn lossless_without_exact_warns_that_hidden_rgb_may_change() {
        let (w, h) = (32u32, 16u32);
        let s = seq(vec![rgba_raster(w, h, hidden_rgb(w, h))]);
        let p = WebpParams {
            exact: false,
            ..lossless_params()
        };
        let out = enc(&s, &MetadataBlobs::default(), &p).unwrap();
        assert!(
            out.notes
                .iter()
                .any(|n| n.contains("exact") && n.contains("transparent")),
            "a hidden-RGB warning is required: {:?}",
            out.notes
        );
        // No sample-lossless claim is made without `exact`.
        assert!(!out
            .notes
            .iter()
            .any(|n| n.contains("sample-lossless verified")));
    }

    #[test]
    fn quality_100_is_never_called_lossless() {
        let (w, h) = (16u32, 16u32);
        let s = seq(vec![rgba_raster(w, h, hidden_rgb(w, h))]);
        let p = WebpParams {
            lossless: false,
            quality: 100.0,
            ..Default::default()
        };
        let out = enc(&s, &MetadataBlobs::default(), &p).unwrap();
        assert!(
            out.notes.iter().any(|n| n.contains("not lossless")),
            "{:?}",
            out.notes
        );
        assert!(!out
            .notes
            .iter()
            .any(|n| n.contains("sample-lossless verified")));
    }

    #[test]
    fn hidden_rgb_fixture_survives_a_lossless_exact_round_trip() {
        // The dedicated corpus file: RGB 128,x,y hidden under alpha 0.
        let bytes = std::fs::read(fixture("rgba_hidden_rgb_under_alpha0_128.png")).unwrap();
        let limits = do_types::capability::ResourceLimits::default();
        let (header, frames) =
            crate::png_io::decode_frames(&bytes, &limits, &never_cancel()).unwrap();
        let r = crate::png_io::frame_to_raster(&header, &frames[0]).unwrap();
        let src = crate::pixels::to_rgba8(&r).unwrap();
        let s = seq(vec![rgba_raster(r.width, r.height, src.clone())]);
        let out = enc(&s, &MetadataBlobs::default(), &lossless_params()).unwrap();
        let back = ffi_webp::decode_rgba(&out.bytes, r.width, r.height).unwrap();
        assert_eq!(back, src);
    }

    #[test]
    fn sixteen_bit_input_is_reduced_explicitly_and_reported() {
        let (w, h) = (8u32, 4u32);
        let samples: Vec<u16> = (0..(w * h * 3))
            .map(|i| (i * 4099 % 65536) as u16)
            .collect();
        let r = crate::pixels::raster_u16(
            w,
            h,
            3,
            samples,
            SamplePrecision::Int16,
            ColorInfo::default(),
        )
        .unwrap();
        let out = enc(&seq(vec![r]), &MetadataBlobs::default(), &lossless_params()).unwrap();
        assert!(
            out.notes
                .iter()
                .any(|n| n.contains("16-bit") && n.contains("8 bits")),
            "the precision reduction must be recorded: {:?}",
            out.notes
        );
    }

    #[test]
    fn every_advertised_parameter_reaches_the_encoder_and_changes_the_bytes() {
        // A source with smooth ramps, hard block edges *and* noise, so every knob has
        // something to act on: the ramps and edges drive the loop filter (autofilter,
        // filter_*, sns), the noise drives the rate knobs (quality, method, segments), and
        // the varied alpha drives the alpha_* knobs.
        let (w, h) = (128u32, 128u32);
        let mut s0: u32 = 0x5EED_1234;
        let mut src = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                s0 = s0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (s0 >> 27) as u8; // small, so the ramps survive
                let ramp = ((x * 2) as u8).wrapping_add(y as u8);
                let block = if (x / 16 + y / 16) % 2 == 0 {
                    30u8
                } else {
                    200
                };
                src.extend_from_slice(&[
                    ramp.wrapping_add(noise),
                    block,
                    (x as u8).wrapping_add(noise),
                    // A smoothly varying alpha plane (including fully transparent and
                    // fully opaque runs) so the alpha_filtering / alpha_quality knobs,
                    // which predict and quantise the alpha plane, have real structure to
                    // act on. A binary 0/255 alpha leaves them nothing to choose between.
                    ((x * 3 + y * 5) % 256) as u8,
                ]);
            }
        }
        let s = seq(vec![rgba_raster(w, h, src)]);
        let md = MetadataBlobs::default();
        let base = WebpParams::default();
        let baseline = enc(&s, &md, &base).unwrap().bytes;

        let variants: Vec<(&str, WebpParams)> = vec![
            (
                "quality",
                WebpParams {
                    quality: 20.0,
                    ..base.clone()
                },
            ),
            (
                "method",
                WebpParams {
                    method: 0,
                    ..base.clone()
                },
            ),
            // Only WEBP_PRESET_PHOTO survives the explicit sns/filter fields, because it
            // is the one preset that also flips libwebp's `preprocessing` dithering bit.
            (
                "preset",
                WebpParams {
                    preset: WebpPreset::Photo,
                    ..base.clone()
                },
            ),
            (
                "sharp_yuv",
                WebpParams {
                    sharp_yuv: true,
                    ..base.clone()
                },
            ),
            (
                "sns_strength",
                WebpParams {
                    sns_strength: 0,
                    ..base.clone()
                },
            ),
            (
                "filter_strength",
                WebpParams {
                    filter_strength: 0,
                    ..base.clone()
                },
            ),
            (
                "filter_sharpness",
                WebpParams {
                    filter_sharpness: 7,
                    ..base.clone()
                },
            ),
            (
                "strong_filter",
                WebpParams {
                    strong_filter: false,
                    ..base.clone()
                },
            ),
            (
                "autofilter",
                WebpParams {
                    autofilter: true,
                    ..base.clone()
                },
            ),
            (
                "alpha_compression",
                WebpParams {
                    alpha_compression: false,
                    ..base.clone()
                },
            ),
            (
                "alpha_filtering",
                WebpParams {
                    alpha_filtering: 0,
                    ..base.clone()
                },
            ),
            (
                "alpha_quality",
                WebpParams {
                    alpha_quality: 10,
                    ..base.clone()
                },
            ),
            (
                "segments",
                WebpParams {
                    segments: 1,
                    ..base.clone()
                },
            ),
            (
                "target_size",
                WebpParams {
                    target_size: 3000,
                    passes: 6,
                    ..base.clone()
                },
            ),
            (
                "lossless",
                WebpParams {
                    lossless: true,
                    near_lossless: 100,
                    exact: true,
                    ..base.clone()
                },
            ),
        ];
        for (name, p) in variants {
            let bytes = enc(&s, &md, &p).unwrap().bytes;
            assert_ne!(
                bytes, baseline,
                "changing {name} must change the encoded bytes"
            );
        }

        // A preset whose fields the explicit values override is never *silently* ignored:
        // the note says exactly what it set and what overrode it.
        let drawing = enc(
            &s,
            &md,
            &WebpParams {
                preset: WebpPreset::Drawing,
                ..base.clone()
            },
        )
        .unwrap();
        assert!(
            drawing
                .notes
                .iter()
                .any(|n| n.contains("Drawing") && n.contains("overrode")),
            "{:?}",
            drawing.notes
        );

        // Lossless-only knobs, compared against a lossless baseline.
        let ll = WebpParams {
            lossless: true,
            exact: true,
            ..base.clone()
        };
        let ll_base = enc(&s, &md, &ll).unwrap().bytes;
        for (name, p) in [
            (
                "exact",
                WebpParams {
                    exact: false,
                    ..ll.clone()
                },
            ),
            (
                "lossless_preset",
                WebpParams {
                    lossless_preset: Some(0),
                    method: 0,
                    quality: 0.0,
                    ..ll.clone()
                },
            ),
        ] {
            let bytes = enc(&s, &md, &p).unwrap().bytes;
            assert_ne!(
                bytes, ll_base,
                "changing {name} must change the encoded bytes"
            );
        }

        // near_lossless only acts when `exact` is off (libwebp skips the quantiser
        // otherwise, which is why the two together are refused), so it is compared
        // against an otherwise identical non-exact lossless encode.
        let ll_inexact = WebpParams {
            exact: false,
            ..ll.clone()
        };
        let ll_inexact_base = enc(&s, &md, &ll_inexact).unwrap().bytes;
        let near = enc(
            &s,
            &md,
            &WebpParams {
                near_lossless: 40,
                ..ll_inexact.clone()
            },
        )
        .unwrap();
        assert_ne!(
            near.bytes, ll_inexact_base,
            "changing near_lossless must change the encoded bytes"
        );
        // And it must be declared as not sample-exact.
        assert!(
            near.notes.iter().any(|n| n.contains("NOT sample-exact")),
            "{:?}",
            near.notes
        );
    }

    #[test]
    fn forbidden_combinations_are_refused_with_named_reasons() {
        let (w, h) = (16u32, 16u32);
        let s = seq(vec![rgba_raster(w, h, hidden_rgb(w, h))]);
        let md = MetadataBlobs::default();
        let base = WebpParams::default();

        let cases: Vec<(&str, WebpParams, ErrorCode)> = vec![
            (
                "near_lossless outside lossless",
                WebpParams {
                    near_lossless: 60,
                    lossless: false,
                    ..base.clone()
                },
                ErrorCode::IncompatibleParameters,
            ),
            (
                "sharp_yuv with lossless",
                WebpParams {
                    sharp_yuv: true,
                    lossless: true,
                    ..base.clone()
                },
                ErrorCode::IncompatibleParameters,
            ),
            (
                "target_size with lossless",
                WebpParams {
                    target_size: 5000,
                    passes: 6,
                    lossless: true,
                    ..base.clone()
                },
                ErrorCode::IncompatibleParameters,
            ),
            (
                "target_size with one pass",
                WebpParams {
                    target_size: 5000,
                    passes: 1,
                    ..base.clone()
                },
                ErrorCode::IncompatibleParameters,
            ),
            (
                "lossless_preset outside lossless",
                WebpParams {
                    lossless_preset: Some(3),
                    lossless: false,
                    ..base.clone()
                },
                ErrorCode::IncompatibleParameters,
            ),
            (
                // Would otherwise be silently ignored by libwebp.
                "near_lossless with exact",
                WebpParams {
                    lossless: true,
                    near_lossless: 40,
                    exact: true,
                    ..base.clone()
                },
                ErrorCode::IncompatibleParameters,
            ),
            (
                "kmin above kmax",
                WebpParams {
                    anim_kmin: 9,
                    anim_kmax: 3,
                    ..base.clone()
                },
                ErrorCode::IncompatibleParameters,
            ),
            (
                "quality range",
                WebpParams {
                    quality: 101.0,
                    ..base.clone()
                },
                ErrorCode::ParameterOutOfRange,
            ),
            (
                "method range",
                WebpParams {
                    method: 7,
                    ..base.clone()
                },
                ErrorCode::ParameterOutOfRange,
            ),
            (
                "passes range",
                WebpParams {
                    passes: 0,
                    ..base.clone()
                },
                ErrorCode::ParameterOutOfRange,
            ),
            (
                "segments range",
                WebpParams {
                    segments: 5,
                    ..base.clone()
                },
                ErrorCode::ParameterOutOfRange,
            ),
            (
                "filter_sharpness range",
                WebpParams {
                    filter_sharpness: 8,
                    ..base.clone()
                },
                ErrorCode::ParameterOutOfRange,
            ),
            (
                "alpha_filtering range",
                WebpParams {
                    alpha_filtering: 3,
                    ..base.clone()
                },
                ErrorCode::ParameterOutOfRange,
            ),
            (
                "lossless_preset range",
                WebpParams {
                    lossless_preset: Some(10),
                    lossless: true,
                    ..base.clone()
                },
                ErrorCode::ParameterOutOfRange,
            ),
        ];
        for (name, p, code) in cases {
            let e = enc(&s, &md, &p).unwrap_err();
            assert_eq!(e.code, code, "{name}: {e:?}");
            assert!(!e.message.is_empty(), "{name} needs a reason");
        }
    }

    #[test]
    fn the_wrong_params_variant_is_a_programming_error() {
        let (w, h) = (8u32, 8u32);
        let s = seq(vec![rgba_raster(w, h, hidden_rgb(w, h))]);
        let md = MetadataBlobs::default();
        let input = EncodeInput::new(&s, &md);
        let e = WebpEncoder::new()
            .encode(
                &input,
                &EncodeParams::Jxl(do_types::params::JxlParams::default()),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Internal);
    }

    #[test]
    fn multi_frame_input_becomes_a_real_animation_and_is_never_flattened() {
        let (w, h) = (24u32, 16u32);
        let mut a = rgba_raster(w, h, hidden_rgb(w, h));
        let mut b_data = hidden_rgb(w, h);
        b_data.chunks_exact_mut(4).for_each(|p| p[0] = 3);
        let mut b = rgba_raster(w, h, b_data);
        a.timing = Some(FrameTiming {
            duration_ms: 40.0,
            disposal: "none".into(),
            blend: "source".into(),
            x: 0,
            y: 0,
        });
        b.timing = Some(FrameTiming {
            duration_ms: 100.0,
            disposal: "none".into(),
            blend: "source".into(),
            x: 0,
            y: 0,
        });
        let mut s = seq(vec![a, b]);
        s.is_animation = true;
        s.loop_count = 3;

        let out = enc(&s, &MetadataBlobs::default(), &lossless_params()).unwrap();
        let f = ffi_webp::features(&out.bytes).unwrap();
        assert!(
            f.has_animation,
            "multi-frame input must produce an animation"
        );

        let back = ffi_webp::decode_animation(&out.bytes, &never_cancel()).unwrap();
        assert_eq!(back.frames.len(), 2, "no frame may be dropped");
        assert_eq!(back.loop_count, 3);
        assert_eq!(back.frames[0].duration_ms, 40.0);
        assert_eq!(back.frames[1].duration_ms, 100.0);
        assert!(
            out.notes.iter().any(|n| n.contains("2-frame animation")),
            "{:?}",
            out.notes
        );
    }

    #[test]
    fn multi_frame_input_without_timing_is_refused_not_flattened() {
        let (w, h) = (16u32, 16u32);
        let a = rgba_raster(w, h, hidden_rgb(w, h));
        let b = rgba_raster(w, h, hidden_rgb(w, h));
        let s = seq(vec![a, b]);
        let e = enc(&s, &MetadataBlobs::default(), &lossless_params()).unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.message.contains("duration"), "{e:?}");
    }

    #[test]
    fn oversize_images_are_refused_naming_the_real_limit() {
        // Build the raster header without allocating 16384x1 x 4 samples for real: the
        // limit is checked from the dimensions, so a genuinely sized 1-pixel-tall row is
        // enough and stays cheap.
        let over = ffi_webp::WEBP_MAX_DIMENSION + 1;
        let r = rgba_raster(over, 1, vec![0u8; over as usize * 4]);
        let e = enc(&seq(vec![r]), &MetadataBlobs::default(), &lossless_params()).unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedByFormat);
        assert!(
            e.message
                .contains(&ffi_webp::WEBP_MAX_DIMENSION.to_string()),
            "the real limit must be named: {e:?}"
        );
    }

    #[test]
    fn metadata_is_embedded_and_the_unsupported_kinds_are_reported() {
        let (w, h) = (16u32, 16u32);
        let s = seq(vec![rgba_raster(w, h, hidden_rgb(w, h))]);
        let md = MetadataBlobs {
            icc: Some(b"icc-bytes-here".to_vec()),
            exif: Some(b"II*\0\x08\0\0\0".to_vec()),
            xmp: Some(b"<x:xmpmeta/>".to_vec()),
            iptc: Some(b"iptc-block".to_vec()),
            native_text: vec![("Comment".into(), "hi".into())],
        };
        let out = enc(&s, &md, &lossless_params()).unwrap();
        for k in [MetadataKind::Icc, MetadataKind::Exif, MetadataKind::Xmp] {
            assert!(out.embedded.contains(&k), "{k:?} should be embedded");
        }
        let refused: Vec<MetadataKind> = out.not_embedded.iter().map(|(k, _)| *k).collect();
        assert!(refused.contains(&MetadataKind::Iptc));
        assert!(refused.contains(&MetadataKind::NativeText));
        for (_, why) in &out.not_embedded {
            assert!(!why.is_empty(), "every refusal needs a reason");
        }
        // And the chunks really are in the file.
        let read = ffi_webp::read_metadata(&out.bytes).unwrap();
        assert_eq!(read.icc.as_deref(), Some(b"icc-bytes-here".as_ref()));
        assert_eq!(read.xmp.as_deref(), Some(b"<x:xmpmeta/>".as_ref()));
    }

    #[test]
    fn cancellation_is_reported_as_canceled() {
        let (w, h) = (16u32, 16u32);
        let s = seq(vec![rgba_raster(w, h, hidden_rgb(w, h))]);
        let md = MetadataBlobs::default();
        let input = EncodeInput::new(&s, &md);
        let e = WebpEncoder::new()
            .encode(&input, &EncodeParams::Webp(lossless_params()), &|| true)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }
}
