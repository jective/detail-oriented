//! JPEG encoding: MozJPEG in process, Jpegli through the bundled `cjpegli` helper.
//!
//! Two adapters, one destination format:
//!
//! * [`MozjpegEncoder`] drives `mozjpeg-sys` through [`crate::ffi_mozjpeg`]. Every field of
//!   [`JpegParams`]/[`MozjpegOptions`] reaches a real libjpeg/MozJPEG setting, and anything
//!   that cannot be honoured (a Butteraugli distance, a Jpegli-only switch, an alpha
//!   channel, more than one frame) is refused with a structured error instead of being
//!   quietly dropped. When `lossless_transform` is set it takes the `jpegtran` coefficient
//!   path instead of re-encoding, and reports honestly whether the transform was exact.
//! * [`JpegliEncoder`] runs `cjpegli.exe` through [`crate::helper::run`] — exact path,
//!   argument array, no shell. Only the flags the compiled binary actually accepts are
//!   passed; the rest are refused. PNG is the interchange format (`cjpegli` reads PNG), and
//!   what the helper embedded in its output is *measured* by re-reading the produced file's
//!   markers rather than assumed.
//!
//! Neither encoder ever claims quality 100 is lossless: JPEG quantisation and (outside
//! 4:4:4) chroma subsampling are lossy at every setting.

use crate::api::{
    check_cancel, incompatible, out_of_range, wrong_params, EncodeInput, Encoded, Encoder,
};
use crate::context::{helpers, CodecContext};
use crate::ffi_mozjpeg::{self, MozOptions, Sampling, ScanStructure, TransformRequest};
use crate::helper::{self, HelperSpec};
use crate::jpeg_header;
use crate::png_io::{self, PngWriteOptions};
use do_raster::{Raster, Samples};
use do_types::capability::{EngineInfo, EngineKind, MetadataKind, PixelModel};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::params::{
    EncodeParams, JpegChroma, JpegEngine, JpegParams, JpegQuality, JpegScanScript, JpegliOptions,
    MozjpegOptions,
};
use std::ffi::OsString;
use std::path::Path;

// ---------------------------------------------------------------------------------------
// Shared parameter handling
// ---------------------------------------------------------------------------------------

/// Unwrap the JPEG variant of the tagged parameters.
fn jpeg_params(params: &EncodeParams) -> DoResult<&JpegParams> {
    match params {
        EncodeParams::Jpeg(p) => Ok(p),
        _ => Err(wrong_params(Format::Jpeg)),
    }
}

/// Refuse parameters aimed at the other JPEG engine.
fn require_engine(p: &JpegParams, wanted: JpegEngine) -> DoResult<()> {
    if p.engine == wanted {
        return Ok(());
    }
    Err(incompatible(format!(
        "these parameters select the {:?} engine but reached the {:?} encoder",
        p.engine, wanted
    ))
    .with_suggestion("Set JpegParams::engine to the engine you want to run"))
}

/// libjpeg sampling factors for a chroma mode.
fn sampling_for(c: JpegChroma) -> Sampling {
    match c {
        JpegChroma::Yuv444 => Sampling::YUV444,
        JpegChroma::Yuv422 => Sampling::YUV422,
        JpegChroma::Yuv420 => Sampling::YUV420,
        JpegChroma::Yuv440 => Sampling::YUV440,
    }
}

/// The single source frame, at 8 bits, with every representation change recorded.
///
/// JPEG in this build stores 8-bit grayscale or 8-bit YCbCr. Alpha, CMYK ink channels and
/// palette indices are refused rather than converted behind the caller's back; 16-bit and
/// float samples are reduced by an explicit [`Raster::quantize_u8`] and the reduction is
/// written into the notes.
fn prepare_8bit(input: &EncodeInput) -> DoResult<(Raster, Vec<String>)> {
    let r = input.single()?;
    let mut notes = Vec::new();

    if r.has_alpha() || matches!(r.model, PixelModel::Rgba | PixelModel::GrayAlpha) {
        return Err(incompatible(
            "JPEG has no alpha channel and this encoder will not discard one silently",
        )
        .with_detail(format!("source is {:?} with {} channels", r.model, r.channels))
        .with_suggestion(
            "Flatten the image onto a background colour first, or choose PNG, WebP, AVIF or JPEG XL",
        ));
    }
    if r.model == PixelModel::Cmyk {
        return Err(incompatible(
            "this build writes grayscale or YCbCr JPEG only; four-channel CMYK JPEG output is not implemented",
        )
        .with_detail("the MozJPEG entry point takes 1 or 3 channels")
        .with_suggestion("Convert to RGB before exporting, or choose TIFF to keep CMYK ink channels"));
    }
    if r.model == PixelModel::Indexed {
        return Err(incompatible(
            "palette indices are not image samples; expand the palette before encoding to JPEG",
        ));
    }
    if !matches!(r.channels, 1 | 3) {
        return Err(incompatible(format!(
            "JPEG output needs 1 or 3 channels, not {}",
            r.channels
        )));
    }

    let out = match &r.samples {
        Samples::U8(_) => r.clone(),
        Samples::U16(_) => {
            notes.push(
                "16-bit samples were reduced to 8 bits by rounding: JPEG in this build stores \
                 8-bit samples only"
                    .to_string(),
            );
            r.quantize_u8()
        }
        Samples::F32(_) => {
            notes.push(
                "floating-point samples were clamped to 0..1 and quantised to 8 bits: JPEG in \
                 this build stores 8-bit samples only"
                    .to_string(),
            );
            r.quantize_u8()
        }
    };
    Ok((out, notes))
}

/// 8-bit interleaved bytes of a prepared raster.
fn samples_u8(r: &Raster) -> DoResult<&[u8]> {
    match &r.samples {
        Samples::U8(v) => Ok(v),
        _ => Err(DoError::internal("prepared raster is not 8-bit")),
    }
}

/// Note for an orientation request JPEG cannot satisfy on its own.
///
/// A JPEG stores orientation only inside its EXIF block. This crate writes EXIF blocks
/// verbatim and never synthesises or rewrites tags (that is the metadata layer's job), so a
/// requested orientation is reported as not written rather than silently ignored.
fn orientation_note(input: &EncodeInput) -> Option<String> {
    let o = input.orientation?;
    if o.0 == 1 {
        return None;
    }
    Some(format!(
        "orientation {} was not written: JPEG carries orientation only in EXIF, and this \
         encoder writes EXIF blocks verbatim without editing tags",
        o.0
    ))
}

/// Note that a quality-100 encode is still lossy.
fn quality_note(q: &JpegQuality) -> Option<String> {
    match q {
        JpegQuality::Quality { value: 100 } => Some(
            "quality 100 is not lossless: quantisation and (outside 4:4:4) chroma subsampling \
             still discard information"
                .to_string(),
        ),
        JpegQuality::Distance { value } if *value <= 0.0 => Some(
            "a Butteraugli distance of 0 is Jpegli's highest quality, not a lossless encode"
                .to_string(),
        ),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------
// MozJPEG
// ---------------------------------------------------------------------------------------

/// The in-process MozJPEG encoder.
#[derive(Debug, Clone, Copy, Default)]
pub struct MozjpegEncoder;

impl MozjpegEncoder {
    /// Build the encoder. MozJPEG is statically linked, so it needs no installation paths.
    pub fn new() -> Self {
        Self
    }

    /// Build the encoder from a context, for callers that construct every adapter the same
    /// way. The context is unused: nothing about this engine is installation-dependent.
    pub fn with_context(_ctx: &CodecContext) -> Self {
        Self
    }
}

/// Refuse Jpegli-only options on a MozJPEG encode instead of ignoring them.
fn reject_jpegli_options(o: &JpegliOptions) -> DoResult<()> {
    if o == &JpegliOptions::default() {
        return Ok(());
    }
    let mut set = Vec::new();
    let d = JpegliOptions::default();
    if o.adaptive_quantization != d.adaptive_quantization {
        set.push("adaptive_quantization");
    }
    if o.xyb != d.xyb {
        set.push("xyb");
    }
    if o.std_quant != d.std_quant {
        set.push("std_quant");
    }
    if o.fixed_code != d.fixed_code {
        set.push("fixed_code");
    }
    Err(incompatible(format!(
        "Jpegli-only option(s) {} cannot be honoured by MozJPEG",
        set.join(", ")
    ))
    .with_suggestion(
        "Set JpegParams::engine to Jpegli, or leave the Jpegli options at their defaults",
    ))
}

/// Map every JPEG parameter onto a MozJPEG setting.
fn moz_options(
    p: &JpegParams,
    input: &EncodeInput,
    channels: u8,
) -> DoResult<(MozOptions, Vec<String>)> {
    let mut notes = Vec::new();
    reject_jpegli_options(&p.jpegli)?;

    let quality = match p.quality {
        JpegQuality::Quality { value } => {
            if !(1..=100).contains(&value) {
                return Err(out_of_range("quality", value, "1–100"));
            }
            value
        }
        JpegQuality::Distance { value } => {
            return Err(incompatible(format!(
                "a Butteraugli distance target ({value}) is a Jpegli setting; MozJPEG quantises \
                 on the libjpeg 1–100 quality scale"
            ))
            .with_suggestion(
                "Use JpegQuality::Quality for MozJPEG, or set JpegParams::engine to Jpegli",
            ))
        }
    };

    let m: &MozjpegOptions = &p.mozjpeg;
    for (name, v) in [
        ("mozjpeg.luma_quality", m.luma_quality),
        ("mozjpeg.chroma_quality", m.chroma_quality),
    ] {
        if let Some(v) = v {
            if !(1..=100).contains(&v) {
                return Err(out_of_range(name, v, "1–100"));
            }
        }
    }
    if m.smoothing > 100 {
        return Err(out_of_range("mozjpeg.smoothing", m.smoothing, "0–100"));
    }
    if m.dc_scan_opt_mode > 2 {
        return Err(out_of_range(
            "mozjpeg.dc_scan_opt_mode",
            m.dc_scan_opt_mode,
            "0–2",
        ));
    }
    if m.restart_interval > 0 && p.scan_script != JpegScanScript::Baseline {
        notes.push(format!(
            "restart interval {} applies to the sequential scan structure; a progressive \
             script writes restart markers only where its scans allow",
            m.restart_interval
        ));
    }
    if !p.optimize_coding && p.scan_script != JpegScanScript::Baseline {
        // Measured, not assumed: encoding the same image with `optimize_coding` on and off
        // under a progressive script produces byte-identical output, because libjpeg's
        // progressive encoder always builds optimised Huffman tables (a progressive scan
        // has no fixed default table to fall back on).
        notes.push(
            "optimize_coding = false had no effect: a progressive scan script always uses \
             optimised Huffman tables in libjpeg/MozJPEG. Choose the baseline scan script to \
             write fixed tables"
                .to_string(),
        );
    }
    let mono = p.grayscale || channels == 1;
    if mono && p.chroma != JpegChroma::Yuv444 {
        // The FFI layer records this too; the note here names the requested mode.
        notes.push(format!(
            "chroma subsampling {:?} does not apply to a monochrome JPEG and was ignored",
            p.chroma
        ));
    }

    let opts = MozOptions {
        quality,
        luma_quality: m.luma_quality,
        chroma_quality: m.chroma_quality,
        sampling: sampling_for(p.chroma),
        grayscale: p.grayscale,
        scans: match p.scan_script {
            JpegScanScript::Baseline => ScanStructure::Baseline,
            JpegScanScript::SimpleProgressive => ScanStructure::SimpleProgressive,
            JpegScanScript::MozjpegOptimizedScans => ScanStructure::OptimizedScans,
        },
        optimize_coding: p.optimize_coding,
        trellis: m.trellis,
        trellis_dc: m.trellis_dc,
        trellis_eob_opt: m.trellis_eob_opt,
        // `MozOptions::use_scans_in_trellis` has no counterpart in the parameter contract;
        // it stays at MozJPEG's own default rather than being invented as a control.
        use_scans_in_trellis: MozOptions::default().use_scans_in_trellis,
        overshoot_deringing: m.overshoot_deringing,
        base_quant_table: m.quant_table.index(),
        smoothing: m.smoothing as i32,
        restart_in_rows: m.restart_interval as i32,
        dc_scan_opt_mode: m.dc_scan_opt_mode as i32,
        density: input.density,
        icc: input.metadata.icc.clone(),
        exif: input.metadata.exif.clone(),
        xmp: input.metadata.xmp.clone(),
        comments: Vec::new(),
    };
    Ok((opts, notes))
}

/// Run the lossless coefficient-transform path.
fn mozjpeg_transform(
    p: &JpegParams,
    input: &EncodeInput,
    t: &do_types::params::JpegLosslessTransform,
) -> DoResult<Encoded> {
    let source = input.source_jpeg.ok_or_else(|| {
        incompatible(
            "a lossless JPEG transform rewrites the source's own coefficients, so the original \
             JPEG byte stream is required",
        )
        .with_suggestion(
            "Decode the source with the JPEG decoder (which carries the bytes in \
             Decoded::source_jpeg), or turn the lossless transform off to re-encode instead",
        )
    })?;
    if let Some(f) = input.source_format {
        if f != Format::Jpeg {
            return Err(incompatible(format!(
                "the lossless transform path needs a JPEG source, but the source is {}",
                f.display_name()
            )));
        }
    }

    let req = TransformRequest {
        rotate: t.rotate,
        flip_h: t.flip_h,
        flip_v: t.flip_v,
        trim: t.trim,
        progressive: t.progressive,
        optimize_coding: t.optimize_coding,
        crop: t.crop,
        strip_markers: t.strip_markers,
        // `JpegParams::grayscale` in transform mode means "drop the chroma components",
        // which libjpeg does losslessly for the luma plane.
        force_grayscale: p.grayscale,
    };
    let (bytes, report) = ffi_mozjpeg::transform(source, &req)?;

    let mut out = Encoded::new(bytes, EngineId::Mozjpeg, ffi_mozjpeg::version());
    out.note(format!(
        "lossless coefficient transform: {}x{} output, MCU {}x{}, {}",
        report.width,
        report.height,
        report.mcu.0,
        report.mcu.1,
        if report.perfect {
            "exactly representable (no partial MCUs)"
        } else {
            "the dimensions are not a whole number of MCUs"
        }
    ));
    out.note(format!(
        "transform report: perfect={}, trimmed={}, content_discarded={}",
        report.perfect, report.trimmed, report.content_discarded
    ));
    for n in report.notes {
        out.note(n);
    }
    out.note(
        "quality, chroma, scan-script and MozJPEG tuning do not apply to a lossless transform: \
         the source coefficients are re-ordered, never re-quantised"
            .to_string(),
    );
    if t.strip_markers {
        out.note(
            "COM/APPn markers were dropped from the output as requested (EXIF, XMP and the ICC \
             profile included)"
                .to_string(),
        );
    } else {
        out.note(
            "the source's own markers were copied verbatim; metadata supplied to this encode was \
             not re-embedded"
                .to_string(),
        );
    }
    out.refuse_all(
        input.metadata,
        "a lossless transform copies the source file's markers and cannot embed a different \
         metadata set",
    );
    if let Some(n) = orientation_note(input) {
        out.note(n);
    }
    Ok(out)
}

impl Encoder for MozjpegEncoder {
    fn probe(&self) -> EngineInfo {
        EngineInfo {
            id: EngineId::Mozjpeg,
            name: "MozJPEG".to_string(),
            version: ffi_mozjpeg::version(),
            kind: EngineKind::InProcess,
            license: "BSD-3-Clause AND IJG".to_string(),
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
        let p = jpeg_params(params)?;
        require_engine(p, JpegEngine::Mozjpeg)?;
        check_cancel(cancel)?;

        if let Some(t) = &p.lossless_transform {
            return mozjpeg_transform(p, input, t);
        }

        let (raster, mut notes) = prepare_8bit(input)?;
        let (opts, opt_notes) = moz_options(p, input, raster.channels)?;
        notes.extend(opt_notes);
        check_cancel(cancel)?;

        let (bytes, report) = ffi_mozjpeg::encode(
            samples_u8(&raster)?,
            raster.width,
            raster.height,
            raster.channels,
            &opts,
        )?;

        let mut out = Encoded::new(bytes, EngineId::Mozjpeg, ffi_mozjpeg::version());
        for n in notes.into_iter().chain(report.notes.iter().cloned()) {
            out.note(n);
        }
        if let Some(n) = quality_note(&p.quality) {
            out.note(n);
        }
        if let Some(n) = orientation_note(input) {
            out.note(n);
        }
        for k in &report.embedded {
            out.wrote(*k);
        }
        // Anything the caller supplied that did not reach the file is reported with the
        // engine's own reason.
        let reason_for = |kind: &str| -> String {
            report
                .notes
                .iter()
                .find(|n| n.contains(kind))
                .cloned()
                .unwrap_or_else(|| format!("the {kind} block was not written"))
        };
        if input.metadata.icc.is_some() && !report.embedded.contains(&MetadataKind::Icc) {
            out.refused(MetadataKind::Icc, reason_for("ICC"));
        }
        if input.metadata.exif.is_some() && !report.embedded.contains(&MetadataKind::Exif) {
            out.refused(MetadataKind::Exif, reason_for("EXIF"));
        }
        if input.metadata.xmp.is_some() && !report.embedded.contains(&MetadataKind::Xmp) {
            out.refused(MetadataKind::Xmp, reason_for("XMP"));
        }
        if input.metadata.iptc.is_some() {
            out.refused(
                MetadataKind::Iptc,
                "this build's JPEG writer emits no APP13 Photoshop resource block",
            );
        }
        if !input.metadata.native_text.is_empty() {
            out.refused(
                MetadataKind::NativeText,
                "JPEG has no keyed text records; COM comments are not a faithful carrier for them",
            );
        }
        if input.density.is_some() {
            out.note("physical density was written into the JFIF APP0 header".to_string());
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------------------
// Jpegli (cjpegli helper)
// ---------------------------------------------------------------------------------------

/// The Jpegli encoder, driving the bundled `cjpegli` executable.
///
/// # Flags this adapter passes
///
/// Verified against the compiled binary's own `--help` (`cjpegli -v -v -h`) in
/// `native/win-x64/bin`:
///
/// | Parameter | Flag |
/// |---|---|
/// | [`JpegQuality::Quality`] | `-q N` (1–100; remapped to a distance by cjpegli) |
/// | [`JpegQuality::Distance`] | `-d X` (0.0–25.0) |
/// | [`JpegParams::chroma`] | `--chroma_subsampling=444\|440\|422\|420` |
/// | [`JpegParams::scan_script`] | `-p 0\|1\|2` (progressive level) |
/// | [`JpegParams::optimize_coding`] `= false` | `--fixed_code` (requires `-p 0`) |
/// | [`JpegliOptions::adaptive_quantization`] `= false` | `--noadaptive_quantization` |
/// | [`JpegliOptions::xyb`] | `--xyb` |
/// | [`JpegliOptions::std_quant`] | `--std_quant` |
/// | [`JpegliOptions::fixed_code`] | `--fixed_code` (requires `-p 0`) |
///
/// The binary accepts nothing else this contract exposes: there is no grayscale switch, no
/// restart-interval switch, no trellis or quantisation-table selection and no metadata
/// flags, so those parameters are refused rather than silently dropped.
#[derive(Debug, Clone)]
pub struct JpegliEncoder {
    ctx: CodecContext,
}

impl JpegliEncoder {
    /// Build the encoder for an installation.
    pub fn new(ctx: &CodecContext) -> Self {
        Self { ctx: ctx.clone() }
    }
}

/// Version string for the bundled `cjpegli`.
///
/// The compiled binary has no `--version` flag (it answers with its usage banner), so the
/// query is attempted first — a future build that gains one is reported verbatim — and
/// otherwise the identity is the **source pin** recorded in
/// `third_party/native-manifest.json` and baked in by `build.rs`, labelled as a build pin.
/// Nothing is guessed, and the usage banner is never passed off as a version.
fn cjpegli_version(exe: &Path, _native_bin_dir: &Path) -> String {
    if let Ok(v) = helper::probe_version(exe, &["--version"]) {
        // Reject the usage banner the current build prints for an unknown argument.
        if !v.starts_with("Usage") && !v.contains("Unknown argument") {
            return v;
        }
    }
    crate::native_pins::jpegli_identity()
}

/// Refuse MozJPEG-only options on a Jpegli encode instead of ignoring them.
fn reject_mozjpeg_options(o: &MozjpegOptions) -> DoResult<()> {
    if o == &MozjpegOptions::default() {
        return Ok(());
    }
    let d = MozjpegOptions::default();
    let mut set = Vec::new();
    for (name, differs) in [
        ("trellis", o.trellis != d.trellis),
        ("trellis_dc", o.trellis_dc != d.trellis_dc),
        ("trellis_eob_opt", o.trellis_eob_opt != d.trellis_eob_opt),
        (
            "overshoot_deringing",
            o.overshoot_deringing != d.overshoot_deringing,
        ),
        ("quant_table", o.quant_table != d.quant_table),
        ("luma_quality", o.luma_quality != d.luma_quality),
        ("chroma_quality", o.chroma_quality != d.chroma_quality),
        ("smoothing", o.smoothing != d.smoothing),
        ("restart_interval", o.restart_interval != d.restart_interval),
        ("dc_scan_opt_mode", o.dc_scan_opt_mode != d.dc_scan_opt_mode),
    ] {
        if differs {
            set.push(name);
        }
    }
    Err(incompatible(format!(
        "MozJPEG-only option(s) {} are not settings of the cjpegli binary",
        set.join(", ")
    ))
    .with_detail("cjpegli accepts -q/-d, --chroma_subsampling, -p, --xyb, --std_quant, --noadaptive_quantization and --fixed_code")
    .with_suggestion("Set JpegParams::engine to Mozjpeg, or leave the MozJPEG options at their defaults"))
}

/// Build the cjpegli argument array (after the input and output paths).
fn cjpegli_args(p: &JpegParams, channels: u8) -> DoResult<(Vec<OsString>, Vec<String>)> {
    let mut args: Vec<OsString> = Vec::new();
    let mut notes = Vec::new();
    reject_mozjpeg_options(&p.mozjpeg)?;

    if p.grayscale && channels != 1 {
        return Err(incompatible(
            "cjpegli has no grayscale switch: it writes a monochrome JPEG only for a \
             single-channel input",
        )
        .with_suggestion(
            "Convert the image to grayscale before the encode, or use the MozJPEG engine, which \
             can convert while encoding",
        ));
    }
    if p.lossless_transform.is_some() {
        return Err(incompatible(
            "cjpegli always re-encodes; lossless coefficient transforms are a MozJPEG (jpegtran) \
             capability",
        )
        .with_suggestion("Set JpegParams::engine to Mozjpeg for the lossless transform path"));
    }

    match p.quality {
        JpegQuality::Quality { value } => {
            if !(1..=100).contains(&value) {
                return Err(out_of_range("quality", value, "1–100 (cjpegli -q)"));
            }
            args.push("-q".into());
            args.push(value.to_string().into());
            notes.push(format!(
                "cjpegli remaps quality {value} to its own Butteraugli distance target"
            ));
        }
        JpegQuality::Distance { value } => {
            if !(0.0..=25.0).contains(&value) {
                return Err(out_of_range("distance", value, "0.0–25.0 (cjpegli -d)"));
            }
            args.push("-d".into());
            args.push(format!("{value}").into());
        }
    }

    // Progressive level. cjpegli offers 0 (sequential), 1 and 2; it has no scan-script
    // search of MozJPEG's kind, so that choice maps to its most-scans level and says so.
    let level = match p.scan_script {
        JpegScanScript::Baseline => 0,
        JpegScanScript::SimpleProgressive => 1,
        JpegScanScript::MozjpegOptimizedScans => {
            notes.push(
                "cjpegli has no scan-script search; MozJPEG's optimised-scans request was \
                 encoded as cjpegli progressive level 2 (its own default, most scans)"
                    .to_string(),
            );
            2
        }
    };
    args.push("-p".into());
    args.push(level.to_string().into());

    if channels == 1 {
        if p.chroma != JpegChroma::Yuv444 {
            notes.push(format!(
                "chroma subsampling {:?} does not apply to a monochrome JPEG and was not passed \
                 to cjpegli",
                p.chroma
            ));
        }
    } else {
        args.push(
            format!(
                "--chroma_subsampling={}",
                match p.chroma {
                    JpegChroma::Yuv444 => "444",
                    JpegChroma::Yuv422 => "422",
                    JpegChroma::Yuv420 => "420",
                    JpegChroma::Yuv440 => "440",
                }
            )
            .into(),
        );
    }

    // `--fixed_code` is the single flag behind both `optimize_coding = false` and
    // `JpegliOptions::fixed_code`; the binary requires it to be paired with `-p 0`.
    let fixed_code = p.jpegli.fixed_code || !p.optimize_coding;
    if fixed_code {
        if level != 0 {
            return Err(incompatible(
                "cjpegli accepts --fixed_code only together with progressive level 0",
            )
            .with_detail(format!(
                "optimize_coding = {}, jpegli.fixed_code = {}, scan_script = {:?}",
                p.optimize_coding, p.jpegli.fixed_code, p.scan_script
            ))
            .with_suggestion("Choose the baseline scan script, or leave Huffman optimisation on"));
        }
        args.push("--fixed_code".into());
    }
    if !p.jpegli.adaptive_quantization {
        args.push("--noadaptive_quantization".into());
    }
    if p.jpegli.std_quant {
        args.push("--std_quant".into());
    }
    if p.jpegli.xyb {
        args.push("--xyb".into());
        notes.push(
            "--xyb encodes in the XYB colour space and cjpegli writes its own XYB ICC profile; \
             a source ICC profile is replaced, and viewers that ignore the profile show wrong \
             colours"
                .to_string(),
        );
        if p.chroma != JpegChroma::Yuv444 {
            // Measured on fixtures/generated/photo_synthetic_1024x768.png at quality 90,
            // decoded with djpegli and converted through the embedded profile: 4:4:4 lands
            // 2.43 mean levels from the source, 4:2:0 lands 5.77 -- against 2.97 for the
            // same quality without --xyb. XYB's X and B are not chroma in the YCbCr sense,
            // so subsampling them costs far more than subsampling Cb/Cr does.
            notes.push(format!(
                "LOSSY INTERACTION: --xyb was combined with {:?} chroma subsampling. XYB's \
                 channels are not luma/chroma, so subsampling them loses much more than it \
                 does in YCbCr: measured on the project's synthetic-photo fixture at \
                 quality 90, XYB at 4:2:0 is 5.77 mean levels from the source where 4:4:4 \
                 is 2.43. Use 4:4:4 with --xyb unless size matters more than this.",
                p.chroma
            ));
        }
    }
    Ok((args, notes))
}

impl Encoder for JpegliEncoder {
    fn probe(&self) -> EngineInfo {
        let path = self.ctx.helper(helpers::CJPEGLI);
        match path {
            Some(exe) => EngineInfo {
                id: EngineId::Jpegli,
                name: "Jpegli (cjpegli)".to_string(),
                version: cjpegli_version(&exe, &self.ctx.native_bin_dir),
                kind: EngineKind::HelperProcess,
                license: "BSD-3-Clause".to_string(),
                available: true,
                unavailable_reason: None,
                path: Some(exe.display().to_string()),
            },
            None => {
                let searched = self.ctx.helper_path(helpers::CJPEGLI);
                EngineInfo {
                    id: EngineId::Jpegli,
                    name: "Jpegli (cjpegli)".to_string(),
                    version: String::new(),
                    kind: EngineKind::HelperProcess,
                    license: "BSD-3-Clause".to_string(),
                    available: false,
                    unavailable_reason: Some(format!(
                        "the cjpegli helper is not present: looked for {}",
                        searched.display()
                    )),
                    path: Some(searched.display().to_string()),
                }
            }
        }
    }

    fn encode(
        &self,
        input: &EncodeInput,
        params: &EncodeParams,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Encoded> {
        let p = jpeg_params(params)?;
        require_engine(p, JpegEngine::Jpegli)?;
        let exe = self.ctx.require_helper(helpers::CJPEGLI)?;
        check_cancel(cancel)?;

        let (raster, mut notes) = prepare_8bit(input)?;
        let (flags, flag_notes) = cjpegli_args(p, raster.channels)?;
        notes.extend(flag_notes);

        // PNG is the interchange format: cjpegli reads PNG, and the PNG carries the ICC
        // profile, the EXIF block and the density so the helper has the chance to copy
        // them. What it actually copied is measured from its output below.
        let dir = self.ctx.temp_dir()?;
        let in_png = dir.path().join("cjpegli-input.png");
        let out_jpg = dir.path().join("cjpegli-output.jpg");
        let png = png_io::write(
            &raster,
            &PngWriteOptions {
                icc: input.metadata.icc.clone(),
                exif: input.metadata.exif.clone(),
                xmp: input.metadata.xmp.clone(),
                density: input.density,
                ..Default::default()
            },
        )?;
        std::fs::write(&in_png, &png)
            .map_err(|e| DoError::io(format!("could not write the helper input PNG: {e}")))?;

        let mut args: Vec<OsString> = vec![
            in_png.as_os_str().to_owned(),
            out_jpg.as_os_str().to_owned(),
        ];
        args.extend(flags);
        let run = HelperSpec {
            exe: exe.clone(),
            args,
            stdin: None,
            timeout: self.ctx.helper_timeout,
            cancel,
            cwd: None,
        };
        let command = run.display();
        let result = helper::run(run)?;
        check_cancel(cancel)?;

        let bytes = std::fs::read(&out_jpg).map_err(|e| {
            DoError::new(
                ErrorCode::HelperFailed,
                "cjpegli reported success but wrote no output file",
            )
            .with_detail(format!("{command}\n{e}\nstderr:\n{}", result.stderr_text()))
        })?;
        if bytes.is_empty() {
            return Err(
                DoError::new(ErrorCode::HelperFailed, "cjpegli produced an empty file")
                    .with_detail(command),
            );
        }
        // Re-read the produced markers: what was embedded is measured, never assumed.
        let written = jpeg_header::parse(&bytes).map_err(|e| {
            DoError::new(
                ErrorCode::HelperFailed,
                "cjpegli produced a file this build cannot parse as a JPEG",
            )
            .with_detail(format!("{command}\n{}", e.message))
        })?;

        let mut out = Encoded::new(
            bytes,
            EngineId::Jpegli,
            cjpegli_version(&exe, &self.ctx.native_bin_dir),
        );
        for n in notes {
            out.note(n);
        }
        if let Some(n) = quality_note(&p.quality) {
            out.note(n);
        }
        if let Some(n) = orientation_note(input) {
            out.note(n);
        }
        out.note(format!(
            "encoded by {} in {} ms",
            exe.file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            result.duration.as_millis()
        ));

        for (kind, supplied, present, why) in [
            (
                MetadataKind::Icc,
                input.metadata.icc.is_some(),
                written.icc.is_some(),
                "cjpegli did not copy the ICC profile from the PNG input into the JPEG",
            ),
            (
                MetadataKind::Exif,
                input.metadata.exif.is_some(),
                written.exif.is_some(),
                "cjpegli did not copy the eXIf chunk from the PNG input into an APP1 marker",
            ),
            (
                MetadataKind::Xmp,
                input.metadata.xmp.is_some(),
                written.xmp.is_some(),
                "cjpegli did not copy the XMP packet from the PNG input into an APP1 marker",
            ),
        ] {
            if supplied {
                if present {
                    out.wrote(kind);
                } else {
                    out.refused(kind, why);
                }
            }
        }
        if input.metadata.iptc.is_some() {
            out.refused(
                MetadataKind::Iptc,
                "neither PNG nor cjpegli carries an IPTC-IIM block into the output",
            );
        }
        if !input.metadata.native_text.is_empty() {
            out.refused(
                MetadataKind::NativeText,
                "cjpegli writes no COM segments and does not carry PNG text records",
            );
        }
        if input.density.is_some() {
            out.note(if written.jfif_density.is_some() {
                "physical density reached the output's JFIF APP0 header".to_string()
            } else {
                "cjpegli wrote no JFIF density: the requested density is not in the output"
                    .to_string()
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{never_cancel, MetadataBlobs};
    use crate::api::{Decoder, FrameSelection};
    use crate::decode_jpeg::JpegDecoder;
    use crate::pixels;
    use do_raster::RasterSequence;
    use do_types::capability::ResourceLimits;
    use do_types::geometry::{CropRect, Density, DensityUnit, Orientation};
    use do_types::inspect::ChromaSubsampling;
    use do_types::params::{JpegLosslessTransform, MozjpegQuantTable};
    use std::path::PathBuf;

    fn fixtures() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("fixtures")
            .join("generated")
    }

    fn fixture(name: &str) -> PathBuf {
        let p = fixtures().join(name);
        assert!(p.is_file(), "missing fixture {}", p.display());
        p
    }

    fn ctx() -> CodecContext {
        CodecContext::discover().expect("DO_NATIVE_DIR must be set for tests")
    }

    /// A real fixture raster, loaded through the PNG reader so the encoder tests do not
    /// depend on the JPEG decoder for their input.
    fn png_raster(name: &str) -> Raster {
        let bytes = std::fs::read(fixture(name)).unwrap();
        let (h, frames) =
            png_io::decode_frames(&bytes, &ResourceLimits::default(), &|| false).unwrap();
        png_io::frame_to_raster(&h, &frames[0]).unwrap()
    }

    fn noise_rgb() -> Raster {
        png_raster("noise_rgb_512.png")
    }

    fn seq(r: Raster) -> RasterSequence {
        pixels::single(r)
    }

    fn encode_with(r: &RasterSequence, p: &JpegParams) -> DoResult<Encoded> {
        let blobs = MetadataBlobs::default();
        let input = EncodeInput::new(r, &blobs);
        MozjpegEncoder::new().encode(&input, &EncodeParams::Jpeg(p.clone()), &never_cancel())
    }

    fn jpegli_params() -> JpegParams {
        JpegParams {
            engine: JpegEngine::Jpegli,
            ..Default::default()
        }
    }

    // --- MozJPEG ----------------------------------------------------------------------

    #[test]
    fn probe_reports_the_in_process_mozjpeg() {
        let e = MozjpegEncoder::new().probe();
        assert_eq!(e.id, EngineId::Mozjpeg);
        assert_eq!(e.kind, EngineKind::InProcess);
        assert!(e.available);
        assert!(e.version.contains("libjpeg API"), "{}", e.version);
    }

    #[test]
    fn every_mozjpeg_parameter_that_claims_an_effect_changes_the_bytes() {
        let src = seq(noise_rgb());
        let base = JpegParams::default();
        let baseline = encode_with(&src, &base).unwrap().bytes;
        assert!(baseline.len() > 1000);

        let mut variants: Vec<(&str, JpegParams)> = Vec::new();
        let mut push = |name: &'static str, f: &dyn Fn(&mut JpegParams)| {
            let mut p = base.clone();
            f(&mut p);
            variants.push((name, p));
        };
        push("quality", &|p| {
            p.quality = JpegQuality::Quality { value: 40 }
        });
        push("chroma", &|p| p.chroma = JpegChroma::Yuv444);
        push("grayscale", &|p| p.grayscale = true);
        push("scan_script=baseline", &|p| {
            p.scan_script = JpegScanScript::Baseline
        });
        push("scan_script=simple_progressive", &|p| {
            p.scan_script = JpegScanScript::SimpleProgressive
        });
        push("trellis", &|p| p.mozjpeg.trellis = false);
        push("trellis_dc", &|p| p.mozjpeg.trellis_dc = false);
        push("quant_table", &|p| {
            p.mozjpeg.quant_table = MozjpegQuantTable::Flat
        });
        push("luma_quality", &|p| p.mozjpeg.luma_quality = Some(95));
        push("chroma_quality", &|p| p.mozjpeg.chroma_quality = Some(30));
        push("smoothing", &|p| p.mozjpeg.smoothing = 60);
        push("dc_scan_opt_mode", &|p| p.mozjpeg.dc_scan_opt_mode = 0);

        for (name, p) in variants {
            let out = encode_with(&src, &p).unwrap();
            assert_ne!(out.bytes, baseline, "{name} did not change the output");
            jpeg_header::parse(&out.bytes).unwrap();
        }

        // Trellis EOB optimisation decides where a block's end-of-block marker goes, so it
        // only bites on blocks with trailing zero coefficients. Uniform noise has almost
        // none; a photograph has plenty, which is why this one is measured on the photo
        // fixture rather than on the noise field above.
        let photo = seq(png_raster("photo_synthetic_1024x768.png"));
        let with_eob = encode_with(&photo, &base).unwrap().bytes;
        let mut no_eob = base.clone();
        no_eob.mozjpeg.trellis_eob_opt = false;
        assert_ne!(
            encode_with(&photo, &no_eob).unwrap().bytes,
            with_eob,
            "trellis_eob_opt did not change the output"
        );

        // Overshoot deringing only acts on blocks whose samples saturate at 0 or 255, and
        // only where the quantiser leaves room for the overshoot — the 0..255 gray ramp at
        // a high quality, not a mid-range noise field.
        let ramp = seq(png_raster("gradient_gray8_256x32.png"));
        let ramp_base = JpegParams {
            quality: JpegQuality::Quality { value: 90 },
            ..base.clone()
        };
        let mut no_overshoot = ramp_base.clone();
        no_overshoot.mozjpeg.overshoot_deringing = false;
        assert_ne!(
            encode_with(&ramp, &no_overshoot).unwrap().bytes,
            encode_with(&ramp, &ramp_base).unwrap().bytes,
            "overshoot_deringing did not change the output"
        );

        // `optimize_coding` has a carrier only in a sequential scan: libjpeg's progressive
        // encoder always optimises its Huffman tables, so under a progressive script the
        // flag changes nothing and the encoder says so instead of pretending otherwise.
        let seq_opt = JpegParams {
            scan_script: JpegScanScript::Baseline,
            ..base.clone()
        };
        let seq_fixed = JpegParams {
            optimize_coding: false,
            ..seq_opt.clone()
        };
        assert_ne!(
            encode_with(&src, &seq_opt).unwrap().bytes,
            encode_with(&src, &seq_fixed).unwrap().bytes,
            "optimize_coding did not change a baseline encode"
        );
        let progressive_fixed = JpegParams {
            optimize_coding: false,
            ..base.clone()
        };
        let out = encode_with(&src, &progressive_fixed).unwrap();
        assert_eq!(
            out.bytes, baseline,
            "expected a progressive script to ignore the flag"
        );
        assert!(
            out.notes
                .iter()
                .any(|n| n.contains("optimize_coding = false had no effect")),
            "{:?}",
            out.notes
        );

        // The restart interval only has a bitstream carrier in a sequential scan.
        let mut restart = base.clone();
        restart.scan_script = JpegScanScript::Baseline;
        restart.mozjpeg.restart_interval = 2;
        let with_restart = encode_with(&src, &restart).unwrap();
        let h = jpeg_header::parse(&with_restart.bytes).unwrap();
        assert!(h.restart_interval > 0, "no DRI marker was written");
    }

    #[test]
    fn structural_parameters_land_in_the_frame_header() {
        let src = seq(noise_rgb());
        for (mode, want) in [
            (JpegChroma::Yuv444, ChromaSubsampling::Yuv444),
            (JpegChroma::Yuv422, ChromaSubsampling::Yuv422),
            (JpegChroma::Yuv420, ChromaSubsampling::Yuv420),
            (JpegChroma::Yuv440, ChromaSubsampling::Yuv440),
        ] {
            let p = JpegParams {
                chroma: mode,
                ..Default::default()
            };
            let h = jpeg_header::parse(&encode_with(&src, &p).unwrap().bytes).unwrap();
            assert_eq!(h.chroma(), Some(want), "{mode:?}");
        }
        let baseline = JpegParams {
            scan_script: JpegScanScript::Baseline,
            ..Default::default()
        };
        let h = jpeg_header::parse(&encode_with(&src, &baseline).unwrap().bytes).unwrap();
        assert!(!h.sof.is_progressive());
        assert_eq!(h.scan_count, 1);

        let prog = JpegParams {
            scan_script: JpegScanScript::SimpleProgressive,
            ..Default::default()
        };
        let h = jpeg_header::parse(&encode_with(&src, &prog).unwrap().bytes).unwrap();
        assert!(h.sof.is_progressive());
        assert!(h.scan_count > 1);
    }

    #[test]
    fn grayscale_output_is_single_component_and_notes_the_ignored_chroma() {
        let src = seq(noise_rgb());
        let p = JpegParams {
            grayscale: true,
            chroma: JpegChroma::Yuv420,
            ..Default::default()
        };
        let out = encode_with(&src, &p).unwrap();
        let h = jpeg_header::parse(&out.bytes).unwrap();
        assert_eq!(h.components.len(), 1);
        assert_eq!(h.chroma(), Some(ChromaSubsampling::Mono));
        assert!(
            out.notes.iter().any(|n| n.contains("monochrome")),
            "{:?}",
            out.notes
        );

        // A one-channel source needs no grayscale flag and keeps one component.
        let gray_src = seq(png_raster("gradient_gray8_256x32.png"));
        let out = encode_with(&gray_src, &JpegParams::default()).unwrap();
        assert_eq!(jpeg_header::parse(&out.bytes).unwrap().components.len(), 1);
    }

    #[test]
    fn distance_targets_and_jpegli_options_are_refused_by_mozjpeg() {
        let src = seq(png_raster("odd_33x17_rgb.png"));
        let p = JpegParams {
            quality: JpegQuality::Distance { value: 1.0 },
            ..Default::default()
        };
        let e = encode_with(&src, &p).unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.message.contains("Jpegli"), "{}", e.message);

        for mutate in [
            |p: &mut JpegParams| p.jpegli.xyb = true,
            |p: &mut JpegParams| p.jpegli.std_quant = true,
            |p: &mut JpegParams| p.jpegli.fixed_code = true,
            |p: &mut JpegParams| p.jpegli.adaptive_quantization = false,
        ] {
            let mut p = JpegParams::default();
            mutate(&mut p);
            let e = encode_with(&src, &p).unwrap_err();
            assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        }
    }

    #[test]
    fn out_of_range_parameters_are_reported_with_their_range() {
        let src = seq(png_raster("odd_33x17_rgb.png"));
        let cases: [fn(&mut JpegParams); 6] = [
            |p| p.quality = JpegQuality::Quality { value: 0 },
            |p| p.quality = JpegQuality::Quality { value: 101 },
            |p| p.mozjpeg.luma_quality = Some(0),
            |p| p.mozjpeg.chroma_quality = Some(101),
            |p| p.mozjpeg.smoothing = 101,
            |p| p.mozjpeg.dc_scan_opt_mode = 3,
        ];
        for f in cases {
            let mut p = JpegParams::default();
            f(&mut p);
            let e = encode_with(&src, &p).unwrap_err();
            assert_eq!(e.code, ErrorCode::ParameterOutOfRange, "{p:?}");
        }
    }

    #[test]
    fn alpha_cmyk_and_multi_frame_inputs_are_refused_not_flattened() {
        let p = JpegParams::default();

        let rgba = seq(png_raster("rgba_alpha_gradient_256.png"));
        let e = encode_with(&rgba, &p).unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.message.contains("alpha"), "{}", e.message);
        assert!(e.suggestion.unwrap().to_lowercase().contains("flatten"));

        let one = png_raster("odd_33x17_rgb.png");
        let two = RasterSequence {
            canvas_width: one.width,
            canvas_height: one.height,
            frames: vec![one.clone(), one.clone()],
            is_animation: false,
            loop_count: 0,
        };
        let e = encode_with(&two, &p).unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.message.contains("2 frames"), "{}", e.message);

        // A CMYK raster (from the CMYK TIFF fixture through libvips) is refused, not
        // silently converted.
        let vips = ctx().vips().unwrap();
        let img = vips
            .image_from_file(&fixture("cmyk_photo.tif"), "")
            .unwrap();
        let cmyk = crate::vips_util::image_to_raster(&img, None).unwrap();
        assert_eq!(cmyk.model, PixelModel::Cmyk);
        let e = encode_with(&seq(cmyk), &p).unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.message.contains("CMYK"), "{}", e.message);
    }

    #[test]
    fn sixteen_bit_input_is_reduced_explicitly_and_recorded() {
        let src = png_raster("gradient_rgb16_1024x64.png");
        assert!(matches!(src.samples, Samples::U16(_)));
        let out = encode_with(&seq(src), &JpegParams::default()).unwrap();
        assert!(
            out.notes
                .iter()
                .any(|n| n.contains("16-bit") && n.contains("8 bits")),
            "{:?}",
            out.notes
        );
        let h = jpeg_header::parse(&out.bytes).unwrap();
        assert_eq!(h.precision, 8);
        assert_eq!((h.width, h.height), (1024, 64));
    }

    #[test]
    fn metadata_is_embedded_or_refused_with_a_reason() {
        let src = seq(png_raster("odd_33x17_rgb.png"));
        let icc: Vec<u8> = std::fs::read(fixture("srgb_tagged.jpg"))
            .ok()
            .and_then(|b| jpeg_header::parse(&b).ok())
            .and_then(|h| h.icc)
            .expect("srgb_tagged.jpg carries an ICC profile");
        let blobs = MetadataBlobs {
            icc: Some(icc.clone()),
            exif: Some(b"II*\0\x08\0\0\0".to_vec()),
            xmp: Some(b"<x:xmpmeta/>".to_vec()),
            iptc: Some(vec![1, 2, 3]),
            native_text: vec![("Author".into(), "tests".into())],
        };
        let mut input = EncodeInput::new(&src, &blobs);
        input.density = Some(Density {
            x: 300.0,
            y: 150.0,
            unit: DensityUnit::PerInch,
        });
        input.orientation = Some(Orientation(6));
        let out = MozjpegEncoder::new()
            .encode(
                &input,
                &EncodeParams::Jpeg(JpegParams::default()),
                &never_cancel(),
            )
            .unwrap();

        let h = jpeg_header::parse(&out.bytes).unwrap();
        assert_eq!(h.icc.as_deref(), Some(icc.as_slice()));
        assert_eq!(h.exif.as_deref(), Some(b"II*\0\x08\0\0\0".as_ref()));
        assert_eq!(h.xmp.as_deref(), Some(b"<x:xmpmeta/>".as_ref()));
        assert_eq!(h.jfif_density, Some((1, 300, 150)));
        for k in [MetadataKind::Icc, MetadataKind::Exif, MetadataKind::Xmp] {
            assert!(out.embedded.contains(&k), "{k:?} not recorded as embedded");
        }
        assert!(out
            .not_embedded
            .iter()
            .any(|(k, _)| *k == MetadataKind::Iptc));
        assert!(out
            .not_embedded
            .iter()
            .any(|(k, _)| *k == MetadataKind::NativeText));
        assert!(
            out.notes.iter().any(|n| n.contains("orientation 6")),
            "{:?}",
            out.notes
        );
    }

    #[test]
    fn quality_100_is_never_called_lossless() {
        let src = seq(png_raster("odd_33x17_rgb.png"));
        let p = JpegParams {
            quality: JpegQuality::Quality { value: 100 },
            chroma: JpegChroma::Yuv444,
            ..Default::default()
        };
        let out = encode_with(&src, &p).unwrap();
        assert!(
            out.notes.iter().any(|n| n.contains("not lossless")),
            "{:?}",
            out.notes
        );
        assert!(!out.notes.iter().any(|n| n.contains("is lossless")));
    }

    // --- lossless transforms ----------------------------------------------------------

    fn transform_params(t: JpegLosslessTransform) -> JpegParams {
        JpegParams {
            lossless_transform: Some(t),
            ..Default::default()
        }
    }

    fn write_temp(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    #[test]
    fn a_lossless_transform_round_trips_and_reports_mcu_alignment() {
        let source = std::fs::read(fixture("photo_synthetic_q92_420.jpg")).unwrap();
        let src = seq(png_raster("odd_33x17_rgb.png")); // samples are unused on this path
        let blobs = MetadataBlobs::default();
        let mut input = EncodeInput::new(&src, &blobs);
        input.source_jpeg = Some(&source);
        input.source_format = Some(Format::Jpeg);
        let enc = MozjpegEncoder::new();

        let rot90 = enc
            .encode(
                &input,
                &EncodeParams::Jpeg(transform_params(JpegLosslessTransform {
                    rotate: 90,
                    optimize_coding: true,
                    ..Default::default()
                })),
                &never_cancel(),
            )
            .unwrap();
        let h = jpeg_header::parse(&rot90.bytes).unwrap();
        assert_eq!(
            (h.width, h.height),
            (768, 1024),
            "dimensions were not rotated"
        );
        // 1024x768 is a whole number of 16x16 MCUs, so the rotation is exact and the
        // encoder must say so rather than hedging.
        assert!(
            rot90.notes.iter().any(|n| n.contains("MCU 16x16")),
            "{:?}",
            rot90.notes
        );
        assert!(
            rot90
                .notes
                .iter()
                .any(|n| n.contains("perfect=true") && n.contains("content_discarded=false")),
            "{:?}",
            rot90.notes
        );
        assert_eq!(rot90.engines[0].0, EngineId::Mozjpeg);

        // Rotating back must return the original samples exactly.
        let back_src = rot90.bytes.clone();
        let mut back_input = EncodeInput::new(&src, &blobs);
        back_input.source_jpeg = Some(&back_src);
        let rot270 = enc
            .encode(
                &back_input,
                &EncodeParams::Jpeg(transform_params(JpegLosslessTransform {
                    rotate: 270,
                    optimize_coding: true,
                    ..Default::default()
                })),
                &never_cancel(),
            )
            .unwrap();

        let dir = ctx().temp_dir().unwrap();
        let a = write_temp(dir.path(), "original.jpg", &source);
        let b = write_temp(dir.path(), "round-trip.jpg", &rot270.bytes);
        let d = JpegDecoder::new(&ctx());
        let l = ResourceLimits::default();
        let ra = d
            .decode(&a, FrameSelection::All, &l, &never_cancel())
            .unwrap();
        let rb = d
            .decode(&b, FrameSelection::All, &l, &never_cancel())
            .unwrap();
        assert_eq!(
            ra.first()
                .unwrap()
                .compare_exact(rb.first().unwrap())
                .unwrap(),
            (0, 0.0),
            "a 90°/270° coefficient round trip changed samples"
        );
    }

    #[test]
    fn a_transform_of_a_non_mcu_aligned_image_reports_the_partial_blocks() {
        // 33x17 pixels is not a whole number of 16x16 MCUs.
        let small = seq(png_raster("odd_33x17_rgb.png"));
        let jpeg = encode_with(&small, &JpegParams::default()).unwrap().bytes;
        let blobs = MetadataBlobs::default();
        let mut input = EncodeInput::new(&small, &blobs);
        input.source_jpeg = Some(&jpeg);

        let out = MozjpegEncoder::new()
            .encode(
                &input,
                &EncodeParams::Jpeg(transform_params(JpegLosslessTransform {
                    rotate: 90,
                    ..Default::default()
                })),
                &never_cancel(),
            )
            .unwrap();
        assert!(
            out.notes.iter().any(|n| n.contains("perfect=false")),
            "{:?}",
            out.notes
        );
        assert!(
            out.notes
                .iter()
                .any(|n| n.contains("edge blocks were kept")),
            "{:?}",
            out.notes
        );

        // With trimming the discarded content is stated, not hidden.
        let trimmed = MozjpegEncoder::new()
            .encode(
                &input,
                &EncodeParams::Jpeg(transform_params(JpegLosslessTransform {
                    rotate: 90,
                    trim: true,
                    ..Default::default()
                })),
                &never_cancel(),
            )
            .unwrap();
        assert!(
            trimmed
                .notes
                .iter()
                .any(|n| n.contains("trimmed=true") || n.contains("were discarded")),
            "{:?}",
            trimmed.notes
        );
    }

    #[test]
    fn a_transform_without_the_source_bytes_is_refused_with_a_suggestion() {
        let src = seq(png_raster("odd_33x17_rgb.png"));
        let e = encode_with(
            &src,
            &transform_params(JpegLosslessTransform {
                rotate: 180,
                ..Default::default()
            }),
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.suggestion.unwrap().contains("source_jpeg"));
    }

    #[test]
    fn transform_crop_and_strip_are_reported_as_destructive() {
        let small = seq(png_raster("odd_33x17_rgb.png"));
        let jpeg = encode_with(&small, &JpegParams::default()).unwrap().bytes;
        let blobs = MetadataBlobs::default();
        let mut input = EncodeInput::new(&small, &blobs);
        input.source_jpeg = Some(&jpeg);
        let out = MozjpegEncoder::new()
            .encode(
                &input,
                &EncodeParams::Jpeg(transform_params(JpegLosslessTransform {
                    crop: Some(CropRect {
                        x: 0,
                        y: 0,
                        width: 16,
                        height: 16,
                    }),
                    strip_markers: true,
                    ..Default::default()
                })),
                &never_cancel(),
            )
            .unwrap();
        assert!(
            out.notes
                .iter()
                .any(|n| n.contains("content_discarded=true")),
            "{:?}",
            out.notes
        );
        assert!(
            out.notes.iter().any(|n| n.contains("dropped")),
            "{:?}",
            out.notes
        );
    }

    // --- Jpegli -----------------------------------------------------------------------

    fn jpegli_encode(r: &RasterSequence, p: &JpegParams) -> DoResult<Encoded> {
        let blobs = MetadataBlobs::default();
        let input = EncodeInput::new(r, &blobs);
        JpegliEncoder::new(&ctx()).encode(&input, &EncodeParams::Jpeg(p.clone()), &never_cancel())
    }

    #[test]
    fn jpegli_probe_finds_the_bundled_helper_or_says_where_it_looked() {
        let e = JpegliEncoder::new(&ctx()).probe();
        assert_eq!(e.id, EngineId::Jpegli);
        assert_eq!(e.kind, EngineKind::HelperProcess);
        if e.available {
            assert!(e.path.unwrap().to_lowercase().contains("cjpegli"));
            assert!(!e.version.is_empty());
        } else {
            assert!(e.unavailable_reason.unwrap().contains("cjpegli"));
        }
    }

    #[test]
    fn jpegli_without_the_helper_reports_the_searched_path() {
        let empty = tempfile::tempdir().unwrap();
        let enc = JpegliEncoder::new(&CodecContext::new(empty.path()));
        let probe = enc.probe();
        assert!(!probe.available);
        let reason = probe.unavailable_reason.unwrap();
        assert!(
            reason.contains(&empty.path().display().to_string()),
            "{reason}"
        );

        let src = seq(png_raster("odd_33x17_rgb.png"));
        let blobs = MetadataBlobs::default();
        let input = EncodeInput::new(&src, &blobs);
        let e = enc
            .encode(
                &input,
                &EncodeParams::Jpeg(jpegli_params()),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedByEngine);
        assert!(e.detail.unwrap().contains("cjpegli"));
    }

    #[test]
    fn jpegli_encodes_through_the_real_helper() {
        if !JpegliEncoder::new(&ctx()).probe().available {
            // The helper is part of this installation; if it is ever absent the
            // UnsupportedByEngine path above is the contract.
            return;
        }
        let src = seq(png_raster("odd_33x17_rgb.png"));
        let out = jpegli_encode(&src, &jpegli_params()).unwrap();
        let h = jpeg_header::parse(&out.bytes).unwrap();
        assert_eq!((h.width, h.height), (33, 17));
        assert_eq!(h.components.len(), 3);
        assert_eq!(out.engines[0].0, EngineId::Jpegli);
        assert!(!out.engines[0].1.is_empty());

        // Grayscale input stays one component without any grayscale flag.
        let gray = seq(png_raster("gradient_gray8_256x32.png"));
        let out = jpegli_encode(&gray, &jpegli_params()).unwrap();
        assert_eq!(jpeg_header::parse(&out.bytes).unwrap().components.len(), 1);
    }

    /// Mean absolute difference per sample between two equally sized 8-bit buffers.
    fn mean_abs(a: &[u8], b: &[u8]) -> f64 {
        assert_eq!(a.len(), b.len(), "buffers differ in length");
        a.iter()
            .zip(b)
            .map(|(x, y)| (*x as i32 - *y as i32).unsigned_abs() as f64)
            .sum::<f64>()
            / a.len() as f64
    }

    fn u8_samples(r: &Raster) -> Vec<u8> {
        match &r.samples {
            do_raster::Samples::U8(v) => v.clone(),
            other => panic!("expected 8-bit samples, got {:?}", other.format()),
        }
    }

    /// The RGB part of a raster, dropping any alpha channel.
    fn rgb_only(r: &Raster) -> Vec<u8> {
        let v = u8_samples(r);
        match r.channels {
            3 => v,
            n => v
                .chunks_exact(n as usize)
                .flat_map(|p| p[..3].to_vec())
                .collect(),
        }
    }

    #[test]
    fn jpegli_output_reopens_in_a_decoder_that_shares_no_code_with_it() {
        if !JpegliEncoder::new(&ctx()).probe().available {
            eprintln!("skipped: the cjpegli helper is not in this installation");
            return;
        }
        // A smooth synthetic photograph, not `noise_rgb_512.png`: that fixture is uniform
        // per-pixel noise, chosen so a lossy encoder's *size* has to change, and 4:2:0
        // chroma destroys it by construction (~48 levels of mean error). It proves nothing
        // about fidelity, so the fidelity checks use an image a photographic encoder is
        // actually meant to handle.
        let source = png_raster("photo_synthetic_1024x768.png");
        let src = u8_samples(&source);
        let out = jpegli_encode(&seq(source.clone()), &jpegli_params()).unwrap();

        // Reader 1: the `image` crate's pure-Rust JPEG decoder. It shares no code with
        // Jpegli (which wrote the file) or with MozJPEG, so "this is a readable JPEG" is
        // not Jpegli's own opinion of its own output.
        let independent = image::load_from_memory_with_format(&out.bytes, image::ImageFormat::Jpeg)
            .expect("an independent pure-Rust JPEG decoder must read cjpegli's output");
        assert_eq!(
            (independent.width(), independent.height()),
            (source.width, source.height)
        );
        let rgb = independent.to_rgb8();

        // Reader 2: this crate's own MozJPEG-backed decoder — a different C library again.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("jpegli.jpg");
        std::fs::write(&file, &out.bytes).unwrap();
        let decoded = JpegDecoder::new(&ctx())
            .decode(
                &file,
                FrameSelection::All,
                &ResourceLimits::default(),
                &never_cancel(),
            )
            .expect("the MozJPEG decoder must read cjpegli's output");
        let moz = decoded.first().unwrap();
        assert_eq!((moz.width, moz.height), (source.width, source.height));
        assert_eq!(moz.channels, 3);
        let moz_samples = u8_samples(moz);

        let d_image = mean_abs(rgb.as_raw(), &src);
        let d_moz = mean_abs(&moz_samples, &src);
        let between = mean_abs(rgb.as_raw(), &moz_samples);
        eprintln!(
            "cjpegli default params on photo_synthetic_1024x768: image crate {d_image:.3}, \
             MozJPEG {d_moz:.3}, between the two decoders {between:.3}"
        );
        // Two independent readers of the same file must agree far more closely with each
        // other than either does with the source. A channel swap, a half-pixel shift or a
        // wrong colour transform in the *encoder* would move both together — which is what
        // the source comparison below catches.
        assert!(
            between <= d_image.min(d_moz),
            "two decoders of the same file disagree by {between:.3}, which is more than \
             either differs from the source ({d_image:.3} / {d_moz:.3})"
        );
        assert!(
            d_image < 6.0 && d_moz < 6.0,
            "mean |error| against the source is too large for these settings: image crate \
             {d_image:.3}, MozJPEG {d_moz:.3}"
        );

        // Most of that error is chroma subsampling, not the codec: 4:4:4 must be visibly
        // closer to the source than 4:2:0 at the same quality. That is what makes the
        // number above an expected cost rather than an unexplained discrepancy.
        let out444 = jpegli_encode(
            &seq(source.clone()),
            &JpegParams {
                chroma: do_types::params::JpegChroma::Yuv444,
                ..jpegli_params()
            },
        )
        .unwrap();
        let img444 = image::load_from_memory_with_format(&out444.bytes, image::ImageFormat::Jpeg)
            .unwrap()
            .to_rgb8();
        let d_444 = mean_abs(img444.as_raw(), &src);
        eprintln!("cjpegli 4:4:4 mean |error| {d_444:.3} vs 4:2:0 {d_image:.3}");
        assert!(
            d_444 < d_image,
            "4:4:4 ({d_444:.3}) is not closer to the source than 4:2:0 ({d_image:.3}), so \
             the chroma setting is not reaching the encoder"
        );
    }

    #[test]
    fn xyb_output_round_trips_through_djpegli_and_its_own_icc_profile() {
        let c = ctx();
        if !JpegliEncoder::new(&c).probe().available {
            eprintln!("skipped: the cjpegli helper is not in this installation");
            return;
        }
        let Some(djpegli) = c.helper(helpers::DJPEGLI) else {
            eprintln!("skipped: the djpegli helper is not in this installation");
            return;
        };
        let Some(vips) = c.vips_opt() else {
            eprintln!("skipped: libvips is needed for the ICC transform");
            return;
        };

        let source = png_raster("photo_synthetic_1024x768.png");
        let src = u8_samples(&source);
        // An explicit quality for both encodes, so the only difference between them is
        // the colour space. With the default target the XYB path ends up about two levels
        // further from the source, which is a property of encoding in a different space
        // at the same target rather than anything to do with the round trip; pinning the
        // quality removes that variable.
        // An explicit quality for both encodes, and 4:4:4 chroma, so the only difference
        // between them is the colour space. (XYB at 4:2:0 is a genuinely worse encode --
        // asserted separately at the end of this test -- because XYB's channels are not
        // luma/chroma; mixing that in here would confuse two different effects.)
        let base = JpegParams {
            quality: JpegQuality::Quality { value: 90 },
            chroma: JpegChroma::Yuv444,
            ..jpegli_params()
        };
        let plain = jpegli_encode(&seq(source.clone()), &base).unwrap();
        let mut p = base.clone();
        p.jpegli.xyb = true;
        let xyb = jpegli_encode(&seq(source.clone()), &p).unwrap();
        assert_ne!(xyb.bytes, plain.bytes, "--xyb did not reach the binary");
        assert!(
            xyb.notes.iter().any(|n| n.contains("XYB")),
            "the XYB colour space and its own ICC profile must be reported: {:?}",
            xyb.notes
        );

        // `--xyb` writes a JPEG whose *samples* are XYB, with cjpegli's own ICC profile
        // describing them. Decoding it and comparing the samples to an sRGB source is
        // therefore meaningless — measured, the raw difference is around 45 levels. The
        // round trip only closes once the embedded profile is applied, which is exactly
        // why the profile has to be there.
        let dir = tempfile::tempdir().unwrap();
        let decode = |name: &str, bytes: &[u8]| -> std::path::PathBuf {
            let jpg = dir.path().join(format!("{name}.jpg"));
            let png = dir.path().join(format!("{name}.png"));
            std::fs::write(&jpg, bytes).unwrap();
            let never = || false;
            helper::HelperSpec::new(&djpegli, &never)
                .args([jpg.as_os_str(), png.as_os_str()].iter())
                .arg("--bitdepth=8")
                .timeout(std::time::Duration::from_secs(120))
                .run()
                .unwrap_or_else(|e| panic!("djpegli failed on {name}: {e:?}"));
            png
        };
        let xyb_png = decode("xyb", &xyb.bytes);
        let plain_png = decode("plain", &plain.bytes);

        let read = |path: &std::path::Path| -> Raster {
            let bytes = std::fs::read(path).unwrap();
            let (h, frames) =
                png_io::decode_frames(&bytes, &ResourceLimits::default(), &never_cancel()).unwrap();
            png_io::frame_to_raster(&h, &frames[0]).unwrap()
        };
        let xyb_raster = read(&xyb_png);
        let plain_raster = read(&plain_png);
        assert_eq!(
            (xyb_raster.width, xyb_raster.height),
            (source.width, source.height)
        );

        // The non-XYB decode is plain sRGB and carries no ICC profile; the XYB decode
        // carries one, because its samples cannot be interpreted without it.
        assert!(
            plain_raster.color.icc.is_none(),
            "a non-XYB cjpegli file should decode to an untagged sRGB PNG"
        );
        let profile = xyb_raster
            .color
            .icc
            .clone()
            .expect("djpegli must carry cjpegli's XYB ICC profile into the PNG");
        assert!(profile.len() > 128, "an ICC profile is at least a header");

        let d_plain = mean_abs(&rgb_only(&plain_raster), &src);
        let d_xyb_raw = mean_abs(&rgb_only(&xyb_raster), &src);
        eprintln!("djpegli: plain {d_plain:.3}, XYB samples as-if-sRGB {d_xyb_raw:.3}");
        assert!(
            d_xyb_raw > 10.0,
            "the XYB samples are within {d_xyb_raw:.3} of sRGB, so they are not XYB at all"
        );

        // Now the actual round trip: convert the decoded XYB samples through the profile
        // the file carries, and the result must land where the ordinary path landed.
        let tagged = vips.image_from_file(&xyb_png, "").unwrap();
        let srgb = tagged
            .op(
                "icc_transform",
                &[("output-profile", do_vips::Arg::Str("srgb".into()))],
                "embedded=true",
            )
            .expect("libvips icc_transform must apply the embedded XYB profile");
        let converted = crate::vips_util::image_to_raster(&srgb, None).unwrap();
        let d_xyb = mean_abs(&rgb_only(&converted), &src);
        eprintln!("djpegli XYB through its own profile: {d_xyb:.3}");
        // libvips warns "profile does not support relative input intent" and falls back to
        // perceptual for cjpegli's XYB profile, so this is not expected to be identical to
        // the ordinary path - but it must land in the same place, not 46 levels away.
        assert!(
            d_xyb < d_plain + 1.0,
            "the colour-managed XYB round trip is {d_xyb:.3} off the source, materially worse than the ordinary path's {d_plain:.3}"
        );
        assert!(
            d_xyb * 8.0 < d_xyb_raw,
            "applying the embedded profile barely helped: {d_xyb:.3} vs {d_xyb_raw:.3} raw"
        );

        // And the interaction the adapter warns about is real: the same XYB encode with
        // 4:2:0 chroma is materially further from the source, and the note says so.
        let mut sub = p.clone();
        sub.chroma = JpegChroma::Yuv420;
        let xyb420 = jpegli_encode(&seq(source.clone()), &sub).unwrap();
        assert!(
            xyb420.notes.iter().any(|n| n.contains("LOSSY INTERACTION")),
            "XYB with subsampled chroma must be reported: {:?}",
            xyb420.notes
        );
        let png420 = decode("xyb420", &xyb420.bytes);
        let tagged420 = vips.image_from_file(&png420, "").unwrap();
        let srgb420 = tagged420
            .op(
                "icc_transform",
                &[("output-profile", do_vips::Arg::Str("srgb".into()))],
                "embedded=true",
            )
            .unwrap();
        let d_420 = mean_abs(
            &rgb_only(&crate::vips_util::image_to_raster(&srgb420, None).unwrap()),
            &src,
        );
        eprintln!("djpegli XYB 4:2:0 through its own profile: {d_420:.3}");
        assert!(
            d_420 > d_xyb * 1.5,
            "XYB at 4:2:0 ({d_420:.3}) is not materially worse than at 4:4:4 ({d_xyb:.3}), \
             so the warning the adapter emits is not justified"
        );
    }

    #[test]
    fn jpegli_quality_distance_chroma_and_scan_flags_reach_the_binary() {
        if !JpegliEncoder::new(&ctx()).probe().available {
            return;
        }
        let src = seq(noise_rgb());

        let q90 = jpegli_encode(&src, &jpegli_params()).unwrap().bytes;
        let q40 = jpegli_encode(
            &src,
            &JpegParams {
                quality: JpegQuality::Quality { value: 40 },
                ..jpegli_params()
            },
        )
        .unwrap()
        .bytes;
        assert!(q40.len() < q90.len(), "{} vs {}", q40.len(), q90.len());

        let near = jpegli_encode(
            &src,
            &JpegParams {
                quality: JpegQuality::Distance { value: 0.5 },
                ..jpegli_params()
            },
        )
        .unwrap()
        .bytes;
        let far = jpegli_encode(
            &src,
            &JpegParams {
                quality: JpegQuality::Distance { value: 5.0 },
                ..jpegli_params()
            },
        )
        .unwrap()
        .bytes;
        assert!(far.len() < near.len(), "{} vs {}", far.len(), near.len());
        assert_ne!(near, q90, "a distance target is not the same as -q 90");

        for (mode, want) in [
            (JpegChroma::Yuv444, ChromaSubsampling::Yuv444),
            (JpegChroma::Yuv422, ChromaSubsampling::Yuv422),
            (JpegChroma::Yuv420, ChromaSubsampling::Yuv420),
            (JpegChroma::Yuv440, ChromaSubsampling::Yuv440),
        ] {
            let out = jpegli_encode(
                &src,
                &JpegParams {
                    chroma: mode,
                    ..jpegli_params()
                },
            )
            .unwrap();
            assert_eq!(
                jpeg_header::parse(&out.bytes).unwrap().chroma(),
                Some(want),
                "{mode:?}"
            );
        }

        let baseline = jpegli_encode(
            &src,
            &JpegParams {
                scan_script: JpegScanScript::Baseline,
                ..jpegli_params()
            },
        )
        .unwrap();
        let hb = jpeg_header::parse(&baseline.bytes).unwrap();
        assert!(!hb.sof.is_progressive());
        assert_eq!(hb.scan_count, 1);

        let prog = jpegli_encode(
            &src,
            &JpegParams {
                scan_script: JpegScanScript::SimpleProgressive,
                ..jpegli_params()
            },
        )
        .unwrap();
        assert!(jpeg_header::parse(&prog.bytes)
            .unwrap()
            .sof
            .is_progressive());

        let opt = jpegli_encode(&src, &jpegli_params()).unwrap();
        assert!(
            opt.notes.iter().any(|n| n.contains("progressive level 2")),
            "{:?}",
            opt.notes
        );
    }

    #[test]
    fn jpegli_only_switches_change_the_output_and_fixed_code_needs_baseline() {
        if !JpegliEncoder::new(&ctx()).probe().available {
            return;
        }
        let src = seq(noise_rgb());
        let base = jpegli_encode(&src, &jpegli_params()).unwrap().bytes;

        for mutate in [
            |p: &mut JpegParams| p.jpegli.xyb = true,
            |p: &mut JpegParams| p.jpegli.std_quant = true,
            |p: &mut JpegParams| p.jpegli.adaptive_quantization = false,
        ] {
            let mut p = jpegli_params();
            mutate(&mut p);
            let out = jpegli_encode(&src, &p).unwrap();
            assert_ne!(out.bytes, base, "{p:?} did not change the output");
        }

        // --xyb makes cjpegli write its own colour profile; the note must say so.
        let mut xyb = jpegli_params();
        xyb.jpegli.xyb = true;
        let out = jpegli_encode(&src, &xyb).unwrap();
        assert!(
            out.notes.iter().any(|n| n.contains("XYB")),
            "{:?}",
            out.notes
        );

        // --fixed_code is accepted only with -p 0.
        let mut fixed = jpegli_params();
        fixed.jpegli.fixed_code = true;
        let e = jpegli_encode(&src, &fixed).unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        fixed.scan_script = JpegScanScript::Baseline;
        let out = jpegli_encode(&src, &fixed).unwrap();
        assert_ne!(out.bytes, base);

        // `optimize_coding = false` maps to the same flag and the same constraint.
        let mut unopt = jpegli_params();
        unopt.optimize_coding = false;
        assert_eq!(
            jpegli_encode(&src, &unopt).unwrap_err().code,
            ErrorCode::IncompatibleParameters
        );
    }

    #[test]
    fn jpegli_refuses_what_the_binary_cannot_do() {
        let src = seq(noise_rgb());
        // MozJPEG-only tuning.
        let mut p = jpegli_params();
        p.mozjpeg.trellis = false;
        let e = jpegli_encode(&src, &p).unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.message.contains("trellis"), "{}", e.message);

        // No grayscale switch.
        let mut p = jpegli_params();
        p.grayscale = true;
        let e = jpegli_encode(&src, &p).unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.message.contains("grayscale"), "{}", e.message);

        // No lossless transform path.
        let mut p = jpegli_params();
        p.lossless_transform = Some(JpegLosslessTransform::default());
        assert_eq!(
            jpegli_encode(&src, &p).unwrap_err().code,
            ErrorCode::IncompatibleParameters
        );

        // Out-of-range distance.
        let p = JpegParams {
            quality: JpegQuality::Distance { value: 40.0 },
            ..jpegli_params()
        };
        assert_eq!(
            jpegli_encode(&src, &p).unwrap_err().code,
            ErrorCode::ParameterOutOfRange
        );

        // Wrong engine for this adapter.
        assert_eq!(
            jpegli_encode(&src, &JpegParams::default())
                .unwrap_err()
                .code,
            ErrorCode::IncompatibleParameters
        );
        assert_eq!(
            encode_with(&src, &jpegli_params()).unwrap_err().code,
            ErrorCode::IncompatibleParameters
        );

        // Wrong params variant altogether.
        let blobs = MetadataBlobs::default();
        let input = EncodeInput::new(&src, &blobs);
        assert_eq!(
            MozjpegEncoder::new()
                .encode(
                    &input,
                    &EncodeParams::Png(Default::default()),
                    &never_cancel()
                )
                .unwrap_err()
                .code,
            ErrorCode::Internal
        );
    }

    #[test]
    fn jpegli_reports_what_it_really_embedded() {
        if !JpegliEncoder::new(&ctx()).probe().available {
            return;
        }
        let src = seq(png_raster("odd_33x17_rgb.png"));
        let icc: Vec<u8> = std::fs::read(fixture("srgb_tagged.jpg"))
            .ok()
            .and_then(|b| jpeg_header::parse(&b).ok())
            .and_then(|h| h.icc)
            .unwrap();
        let blobs = MetadataBlobs {
            icc: Some(icc),
            exif: Some(b"II*\0\x08\0\0\0".to_vec()),
            xmp: Some(b"<x:xmpmeta/>".to_vec()),
            iptc: Some(vec![1, 2, 3]),
            native_text: vec![("Author".into(), "tests".into())],
        };
        let input = EncodeInput::new(&src, &blobs);
        let out = JpegliEncoder::new(&ctx())
            .encode(
                &input,
                &EncodeParams::Jpeg(jpegli_params()),
                &never_cancel(),
            )
            .unwrap();
        let h = jpeg_header::parse(&out.bytes).unwrap();

        // Whatever the helper did, the report must match the produced file exactly.
        assert_eq!(
            out.embedded.contains(&MetadataKind::Icc),
            h.icc.is_some(),
            "ICC report disagrees with the output"
        );
        assert_eq!(
            out.embedded.contains(&MetadataKind::Exif),
            h.exif.is_some(),
            "EXIF report disagrees with the output"
        );
        assert_eq!(
            out.embedded.contains(&MetadataKind::Xmp),
            h.xmp.is_some(),
            "XMP report disagrees with the output"
        );
        for k in [MetadataKind::Icc, MetadataKind::Exif, MetadataKind::Xmp] {
            assert!(
                out.embedded.contains(&k) || out.not_embedded.iter().any(|(kk, _)| *kk == k),
                "{k:?} was neither embedded nor reported as refused"
            );
        }
        assert!(out
            .not_embedded
            .iter()
            .any(|(k, _)| *k == MetadataKind::Iptc));
        assert!(out
            .not_embedded
            .iter()
            .any(|(k, _)| *k == MetadataKind::NativeText));
    }

    #[test]
    fn jpegli_honours_cancellation() {
        if !JpegliEncoder::new(&ctx()).probe().available {
            return;
        }
        let src = seq(png_raster("odd_33x17_rgb.png"));
        let blobs = MetadataBlobs::default();
        let input = EncodeInput::new(&src, &blobs);
        let always = || true;
        let e = JpegliEncoder::new(&ctx())
            .encode(&input, &EncodeParams::Jpeg(jpegli_params()), &always)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }
}
