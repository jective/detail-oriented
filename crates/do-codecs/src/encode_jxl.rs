//! JPEG XL encoding through the bundled libjxl, plus the `cjxl` helper for reversible
//! JPEG transcoding.
//!
//! # Two paths, and why
//!
//! * [`JxlMode::VarDct`], [`JxlMode::Lossless`] and [`JxlMode::ModularLossy`] go through
//!   [`ffi_jxl::encode`], in process. Every [`JxlParams`] field maps to a real libjxl call.
//! * [`JxlMode::JpegReconstruction`] runs the bundled **`cjxl`** helper. The libjxl shared
//!   library in this bundle is built *without* JPEG transcoding —
//!   `JxlEncoderAddJPEGFrame` returns `JXL_ENC_ERR_JBRD` for every input — while the
//!   bundle's statically linked `cjxl.exe` supports it. [`ffi_jxl::supports_jpeg_reconstruction`]
//!   probes this at run time, and the in-process path is preferred the moment it says yes.
//!   See ADR 0004.
//!
//! The helper command line is `cjxl <in.jpg> <out.jxl> --lossless_jpeg=1 -e <effort>`,
//! using only flags verified present in `cjxl --help -v -v -v -v` for the bundled v0.12.0:
//! `-d/--distance`, `-e/--effort`, `-j/--lossless_jpeg=0|1`, `--container=0|1`,
//! `--compress_boxes=0|1`, `-m/--modular=0|1`, `--photon_noise_iso`, `--num_threads`,
//! `--quiet`, `--allow_expert_options`. Note that `--allow_expert_options` in `cjxl` gates
//! effort **11**, not 10 — effort 10 is accepted without it (verified by running it).
//!
//! # Lossless is claimed only when it is true *and* verified
//!
//! Distance 0 under VarDCT additionally requires `keep_original_colorspace`: libjxl
//! rejects `JxlEncoderSetFrameDistance(0)` with `JXL_ENC_ERR_API_USAGE` while
//! `uses_original_profile` is false, because its internal XYB transform is itself lossy.
//! That is refused here as a named parameter error rather than surfacing as an engine
//! failure.
//!
//! `distance == 0` under VarDCT makes libjxl code losslessly in the modular sense, but this
//! adapter does not call that "lossless": a lossless claim is made only for
//! [`JxlMode::Lossless`], and only after the produced codestream is decoded again and
//! compared sample-for-sample at the source precision. `JpegReconstruction` claims exact
//! *JPEG byte* recovery, which is a different guarantee and is stated as such.

use crate::api::{
    check_cancel, incompatible, out_of_range, wrong_params, EncodeInput, Encoded, Encoder,
};
use crate::context::{helpers, CodecContext};
use crate::decode_jxl::LIBJXL_LICENSE;
use crate::ffi_jxl;
use crate::helper::{self, HelperSpec};
use do_raster::{Raster, Samples};
use do_types::capability::{EngineInfo, EngineKind, MetadataKind};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::params::{EncodeParams, JxlMode, JxlParams};

/// The JPEG XL encoding adapter for [`Format::Jxl`].
#[derive(Debug, Clone)]
pub struct JxlEncoder {
    ctx: CodecContext,
}

impl Default for JxlEncoder {
    fn default() -> Self {
        Self::new(CodecContext::discover_or_empty())
    }
}

impl JxlEncoder {
    /// Construct against an installation's native bundle.
    pub fn new(ctx: CodecContext) -> Self {
        Self { ctx }
    }

    /// The context this adapter resolves helpers against.
    pub fn context(&self) -> &CodecContext {
        &self.ctx
    }

    /// Version string reported by the loaded libjxl encoder.
    pub fn version(&self) -> String {
        ffi_jxl::encoder_version()
    }

    /// The version string the bundled `cjxl` prints, probed by running it.
    pub fn cjxl_version(&self) -> DoResult<String> {
        let exe = self.ctx.require_helper(helpers::CJXL)?;
        helper::probe_version(&exe, &["--version"])
    }
}

/// Validate every [`JxlParams`] field against libjxl's documented ranges.
fn validate(p: &JxlParams) -> DoResult<()> {
    if !p.distance.is_finite() || !(0.0..=25.0).contains(&p.distance) {
        return Err(out_of_range("distance", p.distance, "0.0–25.0"));
    }
    if !(1..=10).contains(&p.effort) {
        return Err(out_of_range("effort", p.effort, "1–10"));
    }
    if p.decoding_speed > 4 {
        return Err(out_of_range("decoding_speed", p.decoding_speed, "0–4"));
    }
    if let Some(d) = p.alpha_distance {
        if !d.is_finite() || !(0.0..=25.0).contains(&d) {
            return Err(out_of_range("alpha_distance", d, "0.0–25.0"));
        }
    }
    if !p.photon_noise_iso.is_finite() || p.photon_noise_iso < 0.0 {
        return Err(out_of_range(
            "photon_noise_iso",
            p.photon_noise_iso,
            "0 or more (0 = off)",
        ));
    }
    if let Some(b) = p.bit_depth {
        if !matches!(b, 8 | 16 | 32) {
            return Err(out_of_range(
                "bit_depth",
                b,
                "8, 16 or 32 (32 means 32-bit float)",
            ));
        }
    }
    Ok(())
}

/// The sample buffer and type actually handed to libjxl, after any requested bit-depth
/// change has been applied explicitly.
struct Prepared {
    bytes: Vec<u8>,
    sample_type: ffi_jxl::JxlSampleType,
}

/// Convert one frame's samples to the requested storage width, recording any real change.
fn prepare(
    r: &Raster,
    bit_depth: Option<u8>,
    notes: &mut Vec<String>,
    index: usize,
) -> DoResult<Prepared> {
    // `None` keeps the source precision, which is the default and never loses anything.
    let target = bit_depth.unwrap_or(match &r.samples {
        Samples::U8(_) => 8,
        Samples::U16(_) => 16,
        Samples::F32(_) => 32,
    });
    let (sample_type, bytes) = match (&r.samples, target) {
        (Samples::U8(v), 8) => (ffi_jxl::JxlSampleType::U8, v.clone()),
        (Samples::U16(v), 16) => (ffi_jxl::JxlSampleType::U16, ne_bytes_u16(v)),
        (Samples::F32(v), 32) => (ffi_jxl::JxlSampleType::F32, ne_bytes_f32(v)),

        // Widening is exact, but it is still a representation change worth stating.
        (Samples::U8(v), 16) => {
            notes.push(format!(
                "frame {index}: 8-bit samples were widened to 16 bits as requested (exact: each value is replicated as v*257)"
            ));
            (
                ffi_jxl::JxlSampleType::U16,
                ne_bytes_u16(&v.iter().map(|&x| u16::from(x) * 257).collect::<Vec<_>>()),
            )
        }
        (Samples::U8(v), 32) => {
            notes.push(format!(
                "frame {index}: 8-bit samples were converted to 32-bit float as requested (exact: v/255)"
            ));
            (
                ffi_jxl::JxlSampleType::F32,
                ne_bytes_f32(&v.iter().map(|&x| f32::from(x) / 255.0).collect::<Vec<_>>()),
            )
        }
        (Samples::U16(v), 32) => {
            notes.push(format!(
                "frame {index}: 16-bit samples were converted to 32-bit float as requested (exact: v/65535)"
            ));
            (
                ffi_jxl::JxlSampleType::F32,
                ne_bytes_f32(
                    &v.iter()
                        .map(|&x| f32::from(x) / 65535.0)
                        .collect::<Vec<_>>(),
                ),
            )
        }

        // Narrowing loses information. Say exactly what was lost.
        (Samples::U16(v), 8) => {
            notes.push(format!(
                "frame {index}: bit_depth 8 was requested for a 16-bit source ({:?}); the samples were quantised to 8 bits and precision was lost",
                r.source_precision
            ));
            (
                ffi_jxl::JxlSampleType::U8,
                v.iter()
                    .map(|&x| ((u32::from(x) * 255 + 32767) / 65535) as u8)
                    .collect(),
            )
        }
        (Samples::F32(v), 8) => {
            notes.push(format!(
                "frame {index}: bit_depth 8 was requested for a float source; the samples were clamped to 0–1 and quantised to 8 bits"
            ));
            (
                ffi_jxl::JxlSampleType::U8,
                v.iter()
                    .map(|&x| (x.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
                    .collect(),
            )
        }
        (Samples::F32(v), 16) => {
            notes.push(format!(
                "frame {index}: bit_depth 16 was requested for a float source; the samples were clamped to 0–1 and quantised to 16 bits"
            ));
            (
                ffi_jxl::JxlSampleType::U16,
                ne_bytes_u16(
                    &v.iter()
                        .map(|&x| (x.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16)
                        .collect::<Vec<_>>(),
                ),
            )
        }
        (_, other) => {
            return Err(out_of_range("bit_depth", other, "8, 16 or 32"));
        }
    };
    Ok(Prepared { bytes, sample_type })
}

fn ne_bytes_u16(v: &[u16]) -> Vec<u8> {
    let mut b = Vec::with_capacity(v.len() * 2);
    for s in v {
        b.extend_from_slice(&s.to_ne_bytes());
    }
    b
}

fn ne_bytes_f32(v: &[f32]) -> Vec<u8> {
    let mut b = Vec::with_capacity(v.len() * 4);
    for s in v {
        b.extend_from_slice(&s.to_ne_bytes());
    }
    b
}

/// Milliseconds to animation ticks, using a 1000 ticks-per-second timebase so a whole
/// number of milliseconds is represented exactly.
const TICKS_PER_SECOND: u32 = 1000;

impl JxlEncoder {
    /// The in-process path: VarDCT, modular lossless and modular lossy.
    fn encode_in_process(
        &self,
        input: &EncodeInput,
        p: &JxlParams,
        out: &mut Encoded,
        notes: &mut Vec<String>,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Vec<u8>> {
        let frames = &input.sequence.frames;
        let first = &frames[0];
        for (i, f) in frames.iter().enumerate() {
            if f.width != first.width || f.height != first.height {
                return Err(incompatible(format!(
                    "frame {i} is {}x{} but frame 0 is {}x{}; JPEG XL animation frames must share the canvas",
                    f.width, f.height, first.width, first.height
                )));
            }
            if f.channels != first.channels {
                return Err(incompatible(format!(
                    "frame {i} has {} channels but frame 0 has {}",
                    f.channels, first.channels
                )));
            }
        }

        let mode = match p.mode {
            JxlMode::VarDct => ffi_jxl::JxlCodingMode::VarDct,
            JxlMode::Lossless => ffi_jxl::JxlCodingMode::ModularLossless,
            JxlMode::ModularLossy => ffi_jxl::JxlCodingMode::ModularLossy,
            JxlMode::JpegReconstruction => {
                return Err(DoError::internal(
                    "the reconstruction mode must not reach the in-process encoder",
                ))
            }
        };

        // Distance is meaningless for the lossless mode; refuse a contradictory request
        // rather than ignoring it.
        if p.mode == JxlMode::Lossless && p.distance != 0.0 {
            return Err(incompatible(format!(
                "distance = {} cannot be combined with lossless mode: lossless is distance 0 by definition",
                p.distance
            ))
            .with_suggestion("Set distance to 0, or choose VarDCT / modular-lossy mode"));
        }
        if p.mode == JxlMode::ModularLossy && p.distance == 0.0 {
            return Err(incompatible(
                "modular-lossy mode needs a distance above 0; distance 0 is the lossless mode",
            )
            .with_suggestion("Raise the distance, or choose the lossless mode explicitly"));
        }
        if p.mode == JxlMode::VarDct && p.distance == 0.0 {
            if !p.keep_original_colorspace {
                // libjxl rejects `JxlEncoderSetFrameDistance(0)` with JXL_ENC_ERR_API_USAGE
                // unless `JxlBasicInfo::uses_original_profile` is set, because the internal
                // XYB transform is itself lossy. Say that instead of letting an opaque
                // "ApiUsage" error escape.
                return Err(incompatible(
                    "distance 0 under VarDCT needs keep_original_colorspace: libjxl refuses a zero distance while the image is XYB-coded, because the XYB transform is itself lossy",
                )
                .with_suggestion(
                    "Turn keep_original_colorspace on, choose the lossless mode, or raise the distance above 0",
                ));
            }
            notes.push(
                "distance 0 under VarDCT makes libjxl code without added quantisation error, but this is NOT reported as lossless: only the explicit lossless mode is verified sample-for-sample here"
                    .to_string(),
            );
        }
        if p.store_jpeg_metadata && p.mode != JxlMode::JpegReconstruction {
            notes.push(
                "store_jpeg_metadata applies only to JPEG reconstruction mode and had no effect here"
                    .to_string(),
            );
        }

        let mut prepared = Vec::with_capacity(frames.len());
        for (i, f) in frames.iter().enumerate() {
            check_cancel(cancel)?;
            prepared.push(prepare(f, p.bit_depth, notes, i)?);
        }
        let sample_type = prepared[0].sample_type;

        let animation =
            (frames.len() > 1 || input.sequence.is_animation).then_some(ffi_jxl::JxlAnimation {
                tps_numerator: TICKS_PER_SECOND,
                tps_denominator: 1,
                num_loops: input.sequence.loop_count,
            });
        if animation.is_some() && frames.len() > 1 {
            notes.push(format!(
                "encoded as a {}-frame JPEG XL animation at a {TICKS_PER_SECOND}-tick-per-second timebase, loop count {}",
                frames.len(),
                input.sequence.loop_count
            ));
        }

        let jxl_frames: Vec<ffi_jxl::JxlFrame<'_>> = prepared
            .iter()
            .zip(frames.iter())
            .map(|(pr, f)| ffi_jxl::JxlFrame {
                samples: &pr.bytes,
                duration_ticks: f
                    .timing
                    .as_ref()
                    .map(|t| t.duration_ms.max(0.0).round() as u32)
                    .unwrap_or(0),
            })
            .collect();

        let md = input.metadata;
        let opts = ffi_jxl::JxlEncodeOptions {
            mode,
            distance: p.distance,
            effort: i64::from(p.effort),
            decoding_speed: i64::from(p.decoding_speed),
            progressive: p.progressive,
            alpha_distance: p.alpha_distance,
            alpha_premultiplied: p.alpha_premultiplied,
            keep_original_colorspace: p.keep_original_colorspace,
            container: p.container,
            photon_noise_iso: p.photon_noise_iso,
            icc: md.icc.clone().or_else(|| first.color.icc.clone()),
            exif: md.exif.clone(),
            xmp: md.xmp.clone(),
            compress_boxes: true,
            orientation: input.orientation.map(|o| o.0).unwrap_or(1),
        };

        if p.alpha_premultiplied && !first.has_alpha() {
            notes.push(
                "alpha_premultiplied was requested but the image has no alpha channel; the flag was not written"
                    .to_string(),
            );
        }
        if p.progressive && p.mode == JxlMode::Lossless {
            notes.push(
                "progressive was requested with lossless modular coding; libjxl applies the progressive DC/AC settings, which affect layout rather than fidelity"
                    .to_string(),
            );
        }

        let (bytes, report) = ffi_jxl::encode(
            &jxl_frames,
            first.width,
            first.height,
            first.channels,
            sample_type,
            animation,
            &opts,
            cancel,
        )?;
        for k in report.embedded {
            out.wrote(k);
        }
        notes.extend(report.notes);

        // Report what JPEG XL cannot carry.
        if let Some(iptc) = &md.iptc {
            out.refused(
                MetadataKind::Iptc,
                format!(
                    "JPEG XL has no IPTC-IIM box; {} bytes were not written (IPTC normally travels inside XMP)",
                    iptc.len()
                ),
            );
        }
        if !md.native_text.is_empty() {
            out.refused(
                MetadataKind::NativeText,
                format!(
                    "JPEG XL has no plain text box; {} record(s) were not written",
                    md.native_text.len()
                ),
            );
        }
        if input.density.is_some() {
            out.note(
                "JPEG XL has no physical-density field; the requested density can only travel inside EXIF"
                    .to_string(),
            );
        }
        Ok(bytes)
    }

    /// Verify a lossless claim by decoding the result and comparing every sample.
    fn verify_lossless(
        &self,
        bytes: &[u8],
        prepared_frames: &[(&Raster, Prepared)],
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<()> {
        let limits = do_types::capability::ResourceLimits::default();
        let back = ffi_jxl::decode(bytes, false, &limits, cancel)?;
        if back.frames.len() != prepared_frames.len() {
            return Err(DoError::new(
                ErrorCode::LosslessContractViolation,
                format!(
                    "the lossless JPEG XL re-decodes to {} frame(s), {} were encoded",
                    back.frames.len(),
                    prepared_frames.len()
                ),
            ));
        }
        for (i, (decoded, (_, pr))) in back.frames.iter().zip(prepared_frames).enumerate() {
            let same = match (&decoded.samples, pr.sample_type) {
                (ffi_jxl::JxlSamples::U8(v), ffi_jxl::JxlSampleType::U8) => v[..] == pr.bytes[..],
                (ffi_jxl::JxlSamples::U16(v), ffi_jxl::JxlSampleType::U16) => {
                    ne_bytes_u16(v) == pr.bytes
                }
                (ffi_jxl::JxlSamples::F32(v), ffi_jxl::JxlSampleType::F32) => {
                    ne_bytes_f32(v) == pr.bytes
                }
                _ => false,
            };
            if !same {
                return Err(DoError::new(
                    ErrorCode::LosslessContractViolation,
                    format!(
                        "frame {i} of the lossless JPEG XL does not re-decode to the samples that were encoded"
                    ),
                )
                .with_detail(
                    "verified by decoding the produced codestream with libjxl at source precision",
                ));
            }
        }
        Ok(())
    }

    /// The `cjxl` helper path for reversible JPEG transcoding.
    fn encode_jpeg_reconstruction(
        &self,
        input: &EncodeInput,
        p: &JxlParams,
        out: &mut Encoded,
        notes: &mut Vec<String>,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Vec<u8>> {
        let jpeg = input.source_jpeg.ok_or_else(|| {
            incompatible(
                "JPEG XL reconstruction mode needs the original JPEG byte stream, which was not supplied",
            )
            .with_suggestion(
                "Choose lossless, VarDCT or modular-lossy mode for sources that are not JPEG files",
            )
        })?;
        if jpeg.len() < 4 || jpeg[0] != 0xFF || jpeg[1] != 0xD8 {
            return Err(incompatible(
                "JPEG XL reconstruction mode needs a JPEG source, and the supplied bytes do not begin with a JPEG SOI marker",
            )
            .with_detail(format!("{} bytes supplied", jpeg.len())));
        }
        if let Some(f) = input.source_format {
            if f != Format::Jpeg {
                return Err(incompatible(format!(
                    "JPEG XL reconstruction mode needs a JPEG source, but the source is {}",
                    f.display_name()
                )));
            }
        }
        if !p.store_jpeg_metadata {
            return Err(incompatible(
                "store_jpeg_metadata was turned off in JPEG reconstruction mode: without the stored reconstruction data the original JPEG cannot be rebuilt, which is the whole point of this mode",
            )
            .with_suggestion(
                "Turn store_jpeg_metadata on, or choose VarDCT/modular mode to re-encode the pixels",
            ));
        }

        // Settings that describe pixel coding do not apply to a bitstream transcode.
        for (name, applies) in [
            ("distance", p.distance != 1.0),
            ("decoding_speed", p.decoding_speed != 0),
            ("progressive", p.progressive),
            ("alpha_distance", p.alpha_distance.is_some()),
            ("alpha_premultiplied", p.alpha_premultiplied),
            ("photon_noise_iso", p.photon_noise_iso > 0.0),
            ("bit_depth", p.bit_depth.is_some()),
            ("keep_original_colorspace", p.keep_original_colorspace),
        ] {
            if applies {
                notes.push(format!(
                    "{name} does not apply in JPEG reconstruction mode: the JPEG's own coefficients and colour signalling are stored verbatim, so no pixel re-coding happens"
                ));
            }
        }
        if !input.metadata.is_empty() {
            out.refuse_all(
                input.metadata,
                "in JPEG reconstruction mode the metadata is taken from the original JPEG; writing different blobs would break byte-exact reconstruction",
            );
        }

        // The in-process path is preferred the moment the loaded libjxl can do it.
        if ffi_jxl::supports_jpeg_reconstruction() {
            let opts = ffi_jxl::JxlEncodeOptions {
                container: true,
                ..Default::default()
            };
            let (bytes, report) =
                ffi_jxl::encode_jpeg_reconstruction(jpeg, i64::from(p.effort), &opts)?;
            notes.extend(report.notes);
            notes.push(
                "encoded in process: the loaded libjxl reports JPEG transcoding support"
                    .to_string(),
            );
            return Ok(bytes);
        }

        let exe = self.ctx.require_helper(helpers::CJXL)?;
        let version = helper::probe_version(&exe, &["--version"])?;
        let dir = self.ctx.temp_dir()?;
        let in_path = dir.path().join("source.jpg");
        let out_path = dir.path().join("reversible.jxl");
        std::fs::write(&in_path, jpeg)
            .map_err(|e| DoError::io(format!("could not stage the source JPEG: {e}")))?;

        let mut spec = HelperSpec::new(&exe, cancel)
            .arg(&in_path)
            .arg(&out_path)
            // Verified flags of the bundled cjxl v0.12.0 (`cjxl --help -v -v -v -v`).
            .arg("--lossless_jpeg=1")
            .arg("-e")
            .arg(p.effort.to_string())
            .arg("--quiet")
            .timeout(self.ctx.helper_timeout);
        if p.container {
            // Reconstruction always needs the container; asking for it explicitly is
            // harmless and keeps the request visible in the recorded command line.
            spec = spec.arg("--container=1");
        }
        let run = spec.run()?;
        check_cancel(cancel)?;
        let bytes = std::fs::read(&out_path).map_err(|e| {
            DoError::new(
                ErrorCode::HelperFailed,
                "cjxl reported success but wrote no JPEG XL file",
            )
            .with_detail(format!("{e}; stderr: {}", run.stderr_text()))
        })?;
        if !crate::decode_jxl::has_jpeg_reconstruction(&bytes) {
            return Err(DoError::new(
                ErrorCode::VerificationFailed,
                "cjxl produced a JPEG XL without a `jbrd` box, so the original JPEG could not be rebuilt from it",
            ));
        }

        // The helper really did the work; record it as such rather than crediting the
        // in-process library.
        out.engines = vec![(EngineId::Libjxl, version.clone())];
        notes.push(format!(
            "reversible JPEG transcode performed by the bundled cjxl helper ({version}), because the libjxl shared library in this installation is built without JPEG transcoding (JxlEncoderAddJPEGFrame returns JXL_ENC_ERR_JBRD); the JPEG's exact byte stream is recoverable from the jbrd box"
        ));
        Ok(bytes)
    }
}

impl Encoder for JxlEncoder {
    fn probe(&self) -> EngineInfo {
        let version = ffi_jxl::encoder_version();
        let available = version != "unavailable";
        let helper_present = self.ctx.helper(helpers::CJXL).is_some();
        let reconstruction = ffi_jxl::supports_jpeg_reconstruction() || helper_present;
        EngineInfo {
            id: EngineId::Libjxl,
            name: "libjxl".to_string(),
            version,
            kind: EngineKind::InProcess,
            license: LIBJXL_LICENSE.to_string(),
            available,
            unavailable_reason: if !available {
                Some(format!(
                    "the bundled JPEG XL library could not be loaded from {}",
                    self.ctx.native_bin_dir.display()
                ))
            } else if !reconstruction {
                // Available, but one advertised mode is gated. Say which and why.
                Some(
                    "JpegReconstruction mode is unavailable: the loaded libjxl is built without JPEG transcoding and the bundled cjxl helper is not present"
                        .to_string(),
                )
            } else {
                None
            },
            path: self
                .ctx
                .helper(helpers::CJXL)
                .map(|p| p.display().to_string()),
        }
    }

    fn encode(
        &self,
        input: &EncodeInput,
        params: &EncodeParams,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Encoded> {
        let EncodeParams::Jxl(p) = params else {
            return Err(wrong_params(Format::Jxl));
        };
        check_cancel(cancel)?;
        validate(p)?;
        if input.sequence.frames.is_empty() {
            return Err(incompatible("JPEG XL output needs at least one frame"));
        }

        let mut out = Encoded::new(Vec::new(), EngineId::Libjxl, self.version());
        let mut notes: Vec<String> = Vec::new();

        let bytes = if p.mode == JxlMode::JpegReconstruction {
            if input.sequence.frames.len() > 1 {
                return Err(incompatible(format!(
                    "JPEG XL reconstruction mode transcodes a single JPEG, but {} frames were supplied",
                    input.sequence.frames.len()
                )));
            }
            self.encode_jpeg_reconstruction(input, p, &mut out, &mut notes, cancel)?
        } else {
            let bytes = self.encode_in_process(input, p, &mut out, &mut notes, cancel)?;
            if p.mode == JxlMode::Lossless {
                check_cancel(cancel)?;
                // Re-derive exactly what was handed to libjxl so the comparison is against
                // the encoded samples, not a fresh conversion.
                let mut sink = Vec::new();
                let prepared: Vec<(&Raster, Prepared)> = input
                    .sequence
                    .frames
                    .iter()
                    .enumerate()
                    .map(|(i, f)| Ok((f, prepare(f, p.bit_depth, &mut sink, i)?)))
                    .collect::<DoResult<_>>()?;
                self.verify_lossless(&bytes, &prepared, cancel)?;
                notes.push(format!(
                    "lossless verified: {} frame(s) re-decoded with libjxl and compared sample-for-sample at {} precision, 0 differences",
                    prepared.len(),
                    match prepared[0].1.sample_type {
                        ffi_jxl::JxlSampleType::U8 => "8-bit",
                        ffi_jxl::JxlSampleType::U16 => "16-bit",
                        ffi_jxl::JxlSampleType::F32 => "32-bit float",
                    }
                ));
            }
            bytes
        };

        out.bytes = bytes;
        out.notes.extend(notes);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{never_cancel, MetadataBlobs};
    use crate::api::{Decoder, FrameSelection};
    use crate::decode_jxl::{has_jpeg_reconstruction, JxlDecoder};
    use do_raster::{ColorInfo, FrameTiming, RasterSequence};
    use do_types::capability::{PixelModel, ResourceLimits, SamplePrecision};
    use do_types::inspect::AlphaMode;
    use std::path::PathBuf;

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/generated")
            .join(name)
    }

    fn encoder() -> JxlEncoder {
        JxlEncoder::default()
    }

    fn available() -> bool {
        encoder().probe().available
    }

    fn rgb8(w: u32, h: u32) -> Raster {
        let mut v = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                v.push((x * 7 % 256) as u8);
                v.push((y * 11 % 256) as u8);
                v.push(((x + y) * 13 % 256) as u8);
            }
        }
        crate::pixels::raster_u8(w, h, 3, v, ColorInfo::default()).unwrap()
    }

    fn rgba16(w: u32, h: u32) -> Raster {
        let v: Vec<u16> = (0..(w * h * 4))
            .map(|i| (i * 4099 % 65536) as u16)
            .collect();
        crate::pixels::raster_u16(w, h, 4, v, SamplePrecision::Int16, ColorInfo::default()).unwrap()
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

    fn enc(s: &RasterSequence, md: &MetadataBlobs, p: &JxlParams) -> DoResult<Encoded> {
        let input = EncodeInput::new(s, md);
        encoder().encode(&input, &EncodeParams::Jxl(p.clone()), &never_cancel())
    }

    fn lossless(effort: u8) -> JxlParams {
        JxlParams {
            mode: JxlMode::Lossless,
            distance: 0.0,
            effort,
            ..Default::default()
        }
    }

    #[test]
    fn probe_reports_the_bundled_library_and_any_gate() {
        let p = encoder().probe();
        assert_eq!(p.id, EngineId::Libjxl);
        assert_eq!(p.license, "BSD-3-Clause");
        if p.available {
            assert!(p.version.starts_with("0."), "{p:?}");
            // If reconstruction is gated the reason must name it.
            if let Some(r) = &p.unavailable_reason {
                assert!(r.contains("JpegReconstruction"), "{r}");
            }
        }
    }

    #[test]
    fn parameter_ranges_are_enforced() {
        let s = seq(vec![rgb8(8, 8)]);
        let md = MetadataBlobs::default();
        let base = JxlParams::default();
        for (name, p) in [
            (
                "distance",
                JxlParams {
                    distance: 26.0,
                    ..base.clone()
                },
            ),
            (
                "effort low",
                JxlParams {
                    effort: 0,
                    ..base.clone()
                },
            ),
            (
                "effort high",
                JxlParams {
                    effort: 11,
                    ..base.clone()
                },
            ),
            (
                "decoding_speed",
                JxlParams {
                    decoding_speed: 5,
                    ..base.clone()
                },
            ),
            (
                "alpha_distance",
                JxlParams {
                    alpha_distance: Some(-1.0),
                    ..base.clone()
                },
            ),
            (
                "photon_noise_iso",
                JxlParams {
                    photon_noise_iso: -5.0,
                    ..base.clone()
                },
            ),
            (
                "bit_depth",
                JxlParams {
                    bit_depth: Some(12),
                    ..base.clone()
                },
            ),
        ] {
            let e = enc(&s, &md, &p).unwrap_err();
            assert_eq!(e.code, ErrorCode::ParameterOutOfRange, "{name}: {e:?}");
        }
    }

    #[test]
    fn contradictory_mode_and_distance_combinations_are_refused() {
        let s = seq(vec![rgb8(8, 8)]);
        let md = MetadataBlobs::default();
        for (name, p) in [
            (
                "lossless with a non-zero distance",
                JxlParams {
                    mode: JxlMode::Lossless,
                    distance: 1.0,
                    ..Default::default()
                },
            ),
            (
                "modular lossy at distance 0",
                JxlParams {
                    mode: JxlMode::ModularLossy,
                    distance: 0.0,
                    ..Default::default()
                },
            ),
        ] {
            let e = enc(&s, &md, &p).unwrap_err();
            assert_eq!(e.code, ErrorCode::IncompatibleParameters, "{name}: {e:?}");
        }
    }

    #[test]
    fn the_wrong_params_variant_is_a_programming_error() {
        let s = seq(vec![rgb8(8, 8)]);
        let md = MetadataBlobs::default();
        let input = EncodeInput::new(&s, &md);
        let e = encoder()
            .encode(
                &input,
                &EncodeParams::Webp(do_types::params::WebpParams::default()),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Internal);
    }

    #[test]
    fn lossless_is_sample_exact_at_eight_bits_and_says_it_was_verified() {
        if !available() {
            return;
        }
        let (w, h) = (33u32, 17u32);
        let src = rgb8(w, h);
        let out = enc(
            &seq(vec![src.clone()]),
            &MetadataBlobs::default(),
            &lossless(3),
        )
        .unwrap();
        assert!(
            out.notes.iter().any(|n| n.contains("lossless verified")),
            "{:?}",
            out.notes
        );
        // Checked again here, independently of the encoder's own verification.
        let back = ffi_jxl::decode(
            &out.bytes,
            false,
            &ResourceLimits::default(),
            &never_cancel(),
        )
        .unwrap();
        let Samples::U8(expect) = &src.samples else {
            unreachable!()
        };
        assert_eq!(
            back.frames[0].samples,
            ffi_jxl::JxlSamples::U8(expect.clone())
        );
    }

    #[test]
    fn lossless_is_sample_exact_at_sixteen_bits_including_hidden_rgb() {
        if !available() {
            return;
        }
        let (w, h) = (16u32, 9u32);
        let mut src = rgba16(w, h);
        // Hide real colour under fully transparent pixels.
        if let Samples::U16(v) = &mut src.samples {
            for (i, px) in v.chunks_exact_mut(4).enumerate() {
                if i % 3 == 0 {
                    px[0] = 40_000;
                    px[3] = 0;
                }
            }
        }
        let out = enc(
            &seq(vec![src.clone()]),
            &MetadataBlobs::default(),
            &lossless(3),
        )
        .unwrap();
        assert!(
            out.notes.iter().any(|n| n.contains("16-bit")),
            "{:?}",
            out.notes
        );
        let back = ffi_jxl::decode(
            &out.bytes,
            false,
            &ResourceLimits::default(),
            &never_cancel(),
        )
        .unwrap();
        assert_eq!(back.bits_per_sample, 16, "16-bit must not be quantised");
        let Samples::U16(expect) = &src.samples else {
            unreachable!()
        };
        assert_eq!(
            back.frames[0].samples,
            ffi_jxl::JxlSamples::U16(expect.clone())
        );
    }

    #[test]
    fn sixteen_bit_input_is_not_silently_quantised() {
        if !available() {
            return;
        }
        let src = rgba16(16, 8);
        // Default bit_depth (None) keeps the source width...
        let keep = enc(
            &seq(vec![src.clone()]),
            &MetadataBlobs::default(),
            &lossless(3),
        )
        .unwrap();
        let back = ffi_jxl::decode(
            &keep.bytes,
            false,
            &ResourceLimits::default(),
            &never_cancel(),
        )
        .unwrap();
        assert_eq!(back.bits_per_sample, 16);
        assert!(
            !keep.notes.iter().any(|n| n.contains("precision was lost")),
            "no reduction should be claimed: {:?}",
            keep.notes
        );

        // ...and an explicit 8-bit request is honoured *and* reported as a real loss.
        let down = enc(
            &seq(vec![src]),
            &MetadataBlobs::default(),
            &JxlParams {
                bit_depth: Some(8),
                ..lossless(3)
            },
        )
        .unwrap();
        let back = ffi_jxl::decode(
            &down.bytes,
            false,
            &ResourceLimits::default(),
            &never_cancel(),
        )
        .unwrap();
        assert_eq!(back.bits_per_sample, 8);
        assert!(
            down.notes.iter().any(|n| n.contains("precision was lost")),
            "an 8-bit request for a 16-bit source must be reported: {:?}",
            down.notes
        );
    }

    #[test]
    fn vardct_at_distance_zero_is_not_called_lossless() {
        if !available() {
            return;
        }
        // libjxl refuses distance 0 while XYB-coding, and that is surfaced as a named
        // parameter error rather than an opaque engine failure.
        let e = enc(
            &seq(vec![rgb8(16, 16)]),
            &MetadataBlobs::default(),
            &JxlParams {
                mode: JxlMode::VarDct,
                distance: 0.0,
                effort: 3,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.message.contains("keep_original_colorspace"), "{e:?}");

        let out = enc(
            &seq(vec![rgb8(16, 16)]),
            &MetadataBlobs::default(),
            &JxlParams {
                mode: JxlMode::VarDct,
                distance: 0.0,
                effort: 3,
                keep_original_colorspace: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            !out.notes.iter().any(|n| n.contains("lossless verified")),
            "only the lossless mode may claim verified losslessness: {:?}",
            out.notes
        );
        assert!(
            out.notes
                .iter()
                .any(|n| n.contains("NOT reported as lossless")),
            "{:?}",
            out.notes
        );
    }

    #[test]
    fn every_advertised_parameter_changes_the_bytes() {
        if !available() {
            return;
        }
        // Noise, so the rate knobs have something to act on, plus a varying alpha for the
        // alpha-specific settings.
        let (w, h) = (64u32, 64u32);
        let mut s0: u32 = 0xC0FF_EE11;
        let mut v = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            for _ in 0..3 {
                s0 = s0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                v.push((s0 >> 24) as u8);
            }
            s0 = s0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            v.push((s0 >> 24) as u8);
        }
        let s = seq(vec![crate::pixels::raster_u8(
            w,
            h,
            4,
            v,
            ColorInfo::default(),
        )
        .unwrap()]);
        let md = MetadataBlobs::default();
        let base = JxlParams {
            effort: 3,
            distance: 1.0,
            ..Default::default()
        };
        let baseline = enc(&s, &md, &base).unwrap().bytes;

        for (name, p) in [
            (
                "distance",
                JxlParams {
                    distance: 5.0,
                    ..base.clone()
                },
            ),
            (
                "effort",
                JxlParams {
                    effort: 5,
                    ..base.clone()
                },
            ),
            (
                "decoding_speed",
                JxlParams {
                    decoding_speed: 4,
                    ..base.clone()
                },
            ),
            (
                "progressive",
                JxlParams {
                    progressive: true,
                    ..base.clone()
                },
            ),
            (
                "alpha_distance",
                JxlParams {
                    alpha_distance: Some(8.0),
                    ..base.clone()
                },
            ),
            (
                "alpha_premultiplied",
                JxlParams {
                    alpha_premultiplied: true,
                    ..base.clone()
                },
            ),
            (
                "keep_original_colorspace",
                JxlParams {
                    keep_original_colorspace: true,
                    ..base.clone()
                },
            ),
            (
                "container",
                JxlParams {
                    container: true,
                    ..base.clone()
                },
            ),
            (
                "photon_noise_iso",
                JxlParams {
                    photon_noise_iso: 3200.0,
                    ..base.clone()
                },
            ),
            (
                "bit_depth",
                JxlParams {
                    bit_depth: Some(16),
                    ..base.clone()
                },
            ),
            (
                "mode",
                JxlParams {
                    mode: JxlMode::ModularLossy,
                    ..base.clone()
                },
            ),
        ] {
            let bytes = enc(&s, &md, &p).unwrap().bytes;
            assert_ne!(
                bytes, baseline,
                "changing {name} must change the encoded bytes"
            );
        }
    }

    #[test]
    fn animation_frame_count_and_timing_survive_a_round_trip() {
        if !available() {
            return;
        }
        let (w, h) = (24u32, 16u32);
        let mut a = rgb8(w, h);
        let mut b = rgb8(w, h);
        if let Samples::U8(v) = &mut b.samples {
            v.iter_mut().for_each(|x| *x = x.wrapping_add(40));
        }
        for (r, ms) in [(&mut a, 100.0), (&mut b, 250.0)] {
            r.timing = Some(FrameTiming {
                duration_ms: ms,
                disposal: "none".into(),
                blend: "source".into(),
                x: 0,
                y: 0,
            });
        }
        let mut s = seq(vec![a, b]);
        s.is_animation = true;
        s.loop_count = 2;
        let out = enc(&s, &MetadataBlobs::default(), &lossless(3)).unwrap();
        assert!(
            out.notes.iter().any(|n| n.contains("2-frame")),
            "{:?}",
            out.notes
        );

        let back = ffi_jxl::decode(
            &out.bytes,
            false,
            &ResourceLimits::default(),
            &never_cancel(),
        )
        .unwrap();
        assert_eq!(back.frames.len(), 2, "no frame may be dropped");
        let anim = back.animation.expect("the animation header must survive");
        assert_eq!(anim.num_loops, 2);
        // A 1000-tick-per-second timebase makes whole milliseconds exact.
        let ms = |t: u32| {
            f64::from(t) * 1000.0 * f64::from(anim.tps_denominator) / f64::from(anim.tps_numerator)
        };
        assert_eq!(ms(back.frames[0].duration_ticks), 100.0);
        assert_eq!(ms(back.frames[1].duration_ticks), 250.0);
    }

    #[test]
    fn metadata_is_embedded_and_the_unsupported_kinds_are_reported() {
        if !available() {
            return;
        }
        let md = MetadataBlobs {
            icc: None,
            exif: Some(b"II*\0\x08\0\0\0".to_vec()),
            xmp: Some(b"<x:xmpmeta/>".to_vec()),
            iptc: Some(b"iptc-block".to_vec()),
            native_text: vec![("Comment".into(), "hi".into())],
        };
        let out = enc(
            &seq(vec![rgb8(16, 16)]),
            &md,
            &JxlParams {
                container: true,
                ..lossless(3)
            },
        )
        .unwrap();
        assert!(out.embedded.contains(&MetadataKind::Exif));
        assert!(out.embedded.contains(&MetadataKind::Xmp));
        let refused: Vec<MetadataKind> = out.not_embedded.iter().map(|(k, _)| *k).collect();
        assert!(refused.contains(&MetadataKind::Iptc));
        assert!(refused.contains(&MetadataKind::NativeText));
        for (_, why) in &out.not_embedded {
            assert!(!why.is_empty());
        }
        // And the boxes are really in the file.
        let back = ffi_jxl::decode(
            &out.bytes,
            false,
            &ResourceLimits::default(),
            &never_cancel(),
        )
        .unwrap();
        assert_eq!(
            back.metadata.exif.as_deref(),
            Some(b"II*\0\x08\0\0\0".as_ref())
        );
        assert_eq!(back.metadata.xmp.as_deref(), Some(b"<x:xmpmeta/>".as_ref()));
    }

    // ---------------------------------------------------------------------------------
    // JPEG reconstruction
    // ---------------------------------------------------------------------------------

    #[test]
    fn reconstruction_mode_without_a_jpeg_source_is_refused() {
        let s = seq(vec![rgb8(8, 8)]);
        let md = MetadataBlobs::default();
        let p = JxlParams {
            mode: JxlMode::JpegReconstruction,
            ..Default::default()
        };

        // No source_jpeg at all.
        let e = enc(&s, &md, &p).unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.message.contains("original JPEG"), "{e:?}");

        // Bytes that are not a JPEG.
        let not_jpeg = b"PK\x03\x04 this is a zip".to_vec();
        let input = EncodeInput {
            source_jpeg: Some(&not_jpeg),
            ..EncodeInput::new(&s, &md)
        };
        let e = encoder()
            .encode(&input, &EncodeParams::Jxl(p.clone()), &never_cancel())
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.message.contains("SOI"), "{e:?}");

        // A real JPEG, but the caller declared a non-JPEG source format.
        let jpeg = std::fs::read(fixture("photo_synthetic_q92_420.jpg")).unwrap();
        let input = EncodeInput {
            source_jpeg: Some(&jpeg),
            source_format: Some(Format::Png),
            ..EncodeInput::new(&s, &md)
        };
        let e = encoder()
            .encode(&input, &EncodeParams::Jxl(p.clone()), &never_cancel())
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);

        // Turning the reconstruction data off contradicts the mode.
        let input = EncodeInput {
            source_jpeg: Some(&jpeg),
            ..EncodeInput::new(&s, &md)
        };
        let e = encoder()
            .encode(
                &input,
                &EncodeParams::Jxl(JxlParams {
                    store_jpeg_metadata: false,
                    ..p
                }),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.message.contains("store_jpeg_metadata"), "{e:?}");
    }

    #[test]
    fn the_jpeg_to_jxl_to_jpeg_round_trip_is_byte_identical() {
        let e = encoder();
        if e.ctx.helper(helpers::CJXL).is_none() || e.ctx.helper(helpers::DJXL).is_none() {
            eprintln!("cjxl/djxl helpers absent; reconstruction round trip not run");
            return;
        }
        let original = std::fs::read(fixture("photo_synthetic_q92_420.jpg")).unwrap();
        let s = seq(vec![rgb8(8, 8)]); // ignored by this mode; the JPEG bytes are the input
        let md = MetadataBlobs::default();
        let input = EncodeInput {
            source_jpeg: Some(&original),
            source_format: Some(Format::Jpeg),
            ..EncodeInput::new(&s, &md)
        };
        let out = e
            .encode(
                &input,
                &EncodeParams::Jxl(JxlParams {
                    mode: JxlMode::JpegReconstruction,
                    effort: 7,
                    ..Default::default()
                }),
                &never_cancel(),
            )
            .unwrap();

        // It must really be a reversible JPEG XL, and smaller than the JPEG.
        assert!(
            has_jpeg_reconstruction(&out.bytes),
            "the jbrd box must be present"
        );
        assert!(
            out.bytes.len() < original.len(),
            "{} vs {}",
            out.bytes.len(),
            original.len()
        );

        // The engine record must name the real helper version, not a guess.
        assert_eq!(out.engines.len(), 1);
        assert_eq!(out.engines[0].0, EngineId::Libjxl);
        assert!(out.engines[0].1.contains("0.12"), "{:?}", out.engines);
        assert!(
            out.notes
                .iter()
                .any(|n| n.contains("cjxl helper") || n.contains("encoded in process")),
            "the path that was taken must be recorded: {:?}",
            out.notes
        );

        // Now decode it back and prove the JPEG is byte-identical.
        let dir = e.ctx.temp_dir().unwrap();
        let jxl_path = dir.path().join("round.jxl");
        std::fs::write(&jxl_path, &out.bytes).unwrap();
        let rebuilt = JxlDecoder::new(e.ctx.clone())
            .reconstruct_jpeg(&jxl_path, &never_cancel())
            .unwrap();
        assert_eq!(
            rebuilt,
            original,
            "JPEG -> JXL -> JPEG must be byte-identical ({} vs {} bytes)",
            rebuilt.len(),
            original.len()
        );
    }

    #[test]
    fn reconstruction_mode_reports_the_settings_that_do_not_apply() {
        let e = encoder();
        if e.ctx.helper(helpers::CJXL).is_none() {
            return;
        }
        let original = std::fs::read(fixture("photo_synthetic_q92_420.jpg")).unwrap();
        let s = seq(vec![rgb8(8, 8)]);
        let md = MetadataBlobs {
            xmp: Some(b"<x:xmpmeta/>".to_vec()),
            ..Default::default()
        };
        let input = EncodeInput {
            source_jpeg: Some(&original),
            source_format: Some(Format::Jpeg),
            ..EncodeInput::new(&s, &md)
        };
        let out = e
            .encode(
                &input,
                &EncodeParams::Jxl(JxlParams {
                    mode: JxlMode::JpegReconstruction,
                    effort: 4,
                    progressive: true,
                    photon_noise_iso: 400.0,
                    bit_depth: Some(16),
                    ..Default::default()
                }),
                &never_cancel(),
            )
            .unwrap();
        for name in ["progressive", "photon_noise_iso", "bit_depth"] {
            assert!(
                out.notes.iter().any(|n| n.starts_with(name)),
                "{name} must be reported as not applying: {:?}",
                out.notes
            );
        }
        // Supplied metadata cannot be written without breaking byte reconstruction.
        assert!(out
            .not_embedded
            .iter()
            .any(|(k, _)| *k == MetadataKind::Xmp));
    }

    #[test]
    fn a_reconstructible_jxl_round_trips_through_the_decoder_adapter() {
        let e = encoder();
        if e.ctx.helper(helpers::DJXL).is_none() {
            return;
        }
        // The corpus fixture was produced from the q92 JPEG in the same corpus.
        let rebuilt = JxlDecoder::new(e.ctx.clone())
            .reconstruct_jpeg(
                &fixture("jxl_from_jpeg_reconstructible.jxl"),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!(
            rebuilt,
            std::fs::read(fixture("photo_synthetic_q92_420.jpg")).unwrap()
        );
    }

    #[test]
    fn the_in_process_reconstruction_probe_is_honest_about_this_bundle() {
        if !available() {
            return;
        }
        // The libjxl in the Windows libvips bundle is built without JPEG transcoding, so the
        // helper path runs there. The one we compile for macOS and Linux has it, and the
        // encoder prefers the in-process path. This flags a bundle that changes either fact.
        assert_eq!(
            ffi_jxl::supports_jpeg_reconstruction(),
            !cfg!(windows),
            "the bundled libjxl changed its JPEG transcoding support"
        );
    }

    #[test]
    fn encoded_output_reopens_as_a_jpeg_xl() {
        if !available() {
            return;
        }
        let out = enc(
            &seq(vec![rgb8(16, 16)]),
            &MetadataBlobs::default(),
            &lossless(3),
        )
        .unwrap();
        assert_eq!(crate::sniff::sniff(&out.bytes), Some(Format::Jxl));
        // And through the decoding adapter, which is the independent reader.
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("out.jxl");
        std::fs::write(&p, &out.bytes).unwrap();
        let info = JxlDecoder::default()
            .decode(
                &p,
                FrameSelection::All,
                &ResourceLimits::default(),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!((info.info.width, info.info.height), (16, 16));
        assert_eq!(info.info.channels, 3);
    }

    #[test]
    fn cancellation_is_reported_as_canceled() {
        if !available() {
            return;
        }
        let s = seq(vec![rgb8(16, 16)]);
        let md = MetadataBlobs::default();
        let input = EncodeInput::new(&s, &md);
        let e = encoder()
            .encode(&input, &EncodeParams::Jxl(lossless(3)), &|| true)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }

    #[test]
    fn frames_with_mismatched_geometry_are_refused_not_flattened() {
        let s = RasterSequence {
            canvas_width: 16,
            canvas_height: 16,
            frames: vec![rgb8(16, 16), rgb8(8, 8)],
            is_animation: true,
            loop_count: 0,
        };
        let e = enc(&s, &MetadataBlobs::default(), &lossless(3)).unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.message.contains("canvas"), "{e:?}");
    }

    #[test]
    fn alpha_mode_is_recorded_when_the_image_has_no_alpha() {
        if !available() {
            return;
        }
        let out = enc(
            &seq(vec![rgb8(16, 16)]),
            &MetadataBlobs::default(),
            &JxlParams {
                alpha_premultiplied: true,
                ..lossless(3)
            },
        )
        .unwrap();
        assert!(
            out.notes.iter().any(|n| n.contains("no alpha channel")),
            "{:?}",
            out.notes
        );
    }

    #[test]
    fn grayscale_and_gray_alpha_sources_are_encoded_as_grayscale() {
        if !available() {
            return;
        }
        let g = crate::pixels::raster_u8(
            8,
            4,
            1,
            (0..32u32).map(|i| (i * 8 % 256) as u8).collect(),
            ColorInfo::default(),
        )
        .unwrap();
        assert_eq!(g.model, PixelModel::Gray);
        assert_eq!(g.alpha, AlphaMode::None);
        let out = enc(
            &seq(vec![g.clone()]),
            &MetadataBlobs::default(),
            &lossless(3),
        )
        .unwrap();
        let back = ffi_jxl::decode(
            &out.bytes,
            false,
            &ResourceLimits::default(),
            &never_cancel(),
        )
        .unwrap();
        assert_eq!(back.color_channels, 1);
        assert!(!back.has_alpha);
        let Samples::U8(expect) = &g.samples else {
            unreachable!()
        };
        assert_eq!(
            back.frames[0].samples,
            ffi_jxl::JxlSamples::U8(expect.clone())
        );
    }
}
