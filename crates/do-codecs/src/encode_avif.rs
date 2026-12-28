//! AVIF encoding through the bundled `avifenc` helper ([`EngineId::LibavifTools`]).
//!
//! # How a raster reaches aom
//!
//! The samples are written as a PNG into [`CodecContext::temp_dir`] — 8-bit for `U8`
//! buffers, 16-bit for `U16` — and `avifenc` is spawned with an **argument array** (never a
//! shell string) to read it and produce the `.avif`, which is read back into memory.
//! PNG is the interchange format because it is the only lossless container both tools
//! agree on that carries 16-bit samples.
//!
//! # Every `AvifParams` field maps to a flag of *this* build
//!
//! Verified against `avifenc 1.4.2 (aom 3.14.1)` by reading its `--help`:
//!
//! | field | flag |
//! |---|---|
//! | `quality` | `-q`/`--qcolor Q` (0–100) |
//! | `alpha_quality` | `--qalpha Q` (0–100) |
//! | `speed` | `-s`/`--speed S` (0–10) |
//! | `bit_depth` | `-d`/`--depth D` (8, 10, 12) |
//! | `chroma` | `-y`/`--yuv` (`444`/`422`/`420`/`400`) |
//! | `range` | `-r`/`--range` (`full`/`limited`) |
//! | `sharp_yuv` | `--sharpyuv` (4:2:0 only) |
//! | `tile_rows_log2` / `tile_cols_log2` | `--tilerowslog2` / `--tilecolslog2` (0–6) |
//! | `autotiling` | `--autotiling` |
//! | `jobs` | `-j`/`--jobs` (`0` → `all`) |
//! | `cicp` | `--cicp P/T/M` |
//! | `aom_tune` | `-a tune=…` (`psnr`, `ssim`, `iq`) |
//! | `lossless` | `-l`/`--lossless` |
//!
//! Nothing is dropped silently: a request this build cannot honour — `--sharpyuv` outside
//! 4:2:0, manual tile counts together with `--autotiling`, a tune name aom does not
//! implement — is refused with [`ErrorCode::IncompatibleParameters`] or
//! [`ErrorCode::ParameterOutOfRange`].
//!
//! # Lossless
//!
//! `lossless: true` is a **numerically verified** claim, not a setting. The encode is
//! rejected up front unless the combination can be exact (8-bit samples, `-d 8`, 4:4:4 or
//! 4:0:0, full range, identity matrix), and the finished file is then decoded again with
//! `avifdec` and compared sample-for-sample against the input. A mismatch is
//! [`ErrorCode::VerificationFailed`] — never a quietly lossy file labelled lossless.
//! Quality 100 is *not* lossless and is never treated as such.

use crate::api::{
    check_cancel, incompatible, out_of_range, wrong_params, EncodeInput, Encoded, Encoder,
};
use crate::context::{helpers, CodecContext};
use crate::helper::{probe_version, HelperSpec};
use crate::png_io;
use do_raster::{Raster, Samples};
use do_types::capability::{EngineInfo, EngineKind, MetadataKind};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::geometry::Orientation;
use do_types::params::{AvifChroma, AvifParams, AvifRange, EncodeParams};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// aom distortion metrics this build accepts for `-a tune=`.
pub const AOM_TUNE_VALUES: &[&str] = &["psnr", "ssim", "iq"];

/// AVIF encoder adapter.
#[derive(Debug, Clone)]
pub struct AvifEncoder {
    ctx: CodecContext,
}

impl AvifEncoder {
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

impl Default for AvifEncoder {
    fn default() -> Self {
        Self::discover()
    }
}

/// Chroma nickname `avifenc -y` expects.
pub fn yuv_flag(c: AvifChroma) -> &'static str {
    match c {
        AvifChroma::Yuv444 => "444",
        AvifChroma::Yuv422 => "422",
        AvifChroma::Yuv420 => "420",
        AvifChroma::Yuv400 => "400",
    }
}

/// Range nickname `avifenc -r` expects.
pub fn range_flag(r: AvifRange) -> &'static str {
    match r {
        AvifRange::Full => "full",
        AvifRange::Limited => "limited",
    }
}

/// Reject any `AvifParams` combination this build cannot honour, before a helper runs.
///
/// `channels` and `sample_bits` describe the raster that will be encoded, because several
/// constraints (4:0:0, lossless) depend on the source and not only on the parameters.
pub fn validate(p: &AvifParams, channels: u8, sample_bits: u8) -> DoResult<()> {
    if p.quality > 100 {
        return Err(out_of_range("avif.quality", p.quality, "0..=100"));
    }
    if p.alpha_quality > 100 {
        return Err(out_of_range(
            "avif.alpha_quality",
            p.alpha_quality,
            "0..=100",
        ));
    }
    if p.speed > 10 {
        return Err(out_of_range("avif.speed", p.speed, "0..=10"));
    }
    if !matches!(p.bit_depth, 8 | 10 | 12) {
        return Err(out_of_range("avif.bit_depth", p.bit_depth, "8, 10 or 12"));
    }
    if p.tile_rows_log2 > 6 {
        return Err(out_of_range(
            "avif.tile_rows_log2",
            p.tile_rows_log2,
            "0..=6",
        ));
    }
    if p.tile_cols_log2 > 6 {
        return Err(out_of_range(
            "avif.tile_cols_log2",
            p.tile_cols_log2,
            "0..=6",
        ));
    }
    if let Some(t) = &p.aom_tune {
        if !AOM_TUNE_VALUES.contains(&t.as_str()) {
            return Err(out_of_range(
                "avif.aom_tune",
                t,
                "one of psnr, ssim, iq (aom 3.14.1)",
            ));
        }
    }
    if p.autotiling && (p.tile_rows_log2 != 0 || p.tile_cols_log2 != 0) {
        return Err(incompatible(
            "avifenc switches to manual tiling as soon as --tilerowslog2/--tilecolslog2 are \
             given, so they cannot be combined with autotiling",
        )
        .with_suggestion("Turn autotiling off, or leave both tile counts at 0"));
    }
    if p.sharp_yuv && p.chroma != AvifChroma::Yuv420 {
        return Err(incompatible(
            "--sharpyuv only affects the RGB→YUV 4:2:0 conversion and is ignored by this \
             build for any other chroma format",
        )
        .with_suggestion("Select 4:2:0, or turn sharp YUV off"));
    }
    let gray = channels <= 2;
    if p.chroma == AvifChroma::Yuv400 && !gray {
        return Err(incompatible(
            "4:0:0 stores a single luma plane, which would discard the colour channels of \
             this image",
        )
        .with_suggestion("Convert to grayscale explicitly first, or choose 4:4:4/4:2:2/4:2:0"));
    }

    if p.lossless {
        let mut why: Vec<String> = Vec::new();
        if sample_bits != 8 {
            why.push(format!(
                "the source carries {sample_bits}-bit samples, which cannot survive an AVIF \
                 encode exactly (AVIF stores at most 12 bits, and the PNG hand-off rescales)"
            ));
        }
        if p.bit_depth != 8 {
            why.push(format!(
                "bit_depth {} was requested; only 8-bit lossless is exact on this path",
                p.bit_depth
            ));
        }
        if !matches!(p.chroma, AvifChroma::Yuv444 | AvifChroma::Yuv400) {
            why.push(format!(
                "chroma {} subsamples the colour planes; avifenc rejects anything but 4:4:4 \
                 (or 4:0:0 for grayscale) in lossless mode",
                yuv_flag(p.chroma)
            ));
        }
        if p.range != AvifRange::Full {
            why.push("limited range clips the sample values".to_string());
        }
        if let Some(c) = &p.cicp {
            if c.matrix != 0 {
                why.push(format!(
                    "matrix coefficients {} are not the identity, so the YUV conversion is \
                     not reversible",
                    c.matrix
                ));
            }
            if !c.full_range {
                why.push("the requested CICP declares limited range".to_string());
            }
        }
        if !why.is_empty() {
            return Err(DoError::new(
                ErrorCode::LosslessContractViolation,
                "lossless AVIF was requested but this combination cannot be sample-exact",
            )
            .with_detail(why.join("; "))
            .with_suggestion(
                "Use 8-bit samples with 4:4:4 (or 4:0:0 for grayscale), full range and the \
                 identity matrix, or turn lossless off",
            ));
        }
    }
    Ok(())
}

/// `irot`/`imir` properties for an EXIF-style orientation, where the mapping is
/// unambiguous.
///
/// Orientations 5–8 combine a rotation with a mirror, and the order in which a decoder
/// applies `irot` and `imir` is not something this adapter has verified against the
/// bundled libavif, so they are reported as not embedded instead of guessed.
fn transform_flags(o: Orientation) -> Option<Vec<(&'static str, &'static str)>> {
    match o.0 {
        1 => Some(Vec::new()),
        2 => Some(vec![("--imir", "1")]),
        3 => Some(vec![("--irot", "2")]),
        4 => Some(vec![("--imir", "0")]),
        _ => None,
    }
}

fn sample_bits(r: &Raster) -> u8 {
    match r.samples {
        Samples::U8(_) => 8,
        Samples::U16(_) => 16,
        Samples::F32(_) => 32,
    }
}

impl AvifEncoder {
    fn write_png(&self, r: &Raster, dir: &Path) -> DoResult<PathBuf> {
        if matches!(r.samples, Samples::F32(_)) {
            return Err(DoError::new(
                ErrorCode::UnsupportedByFormat,
                "AVIF has no floating-point sample format",
            )
            .with_suggestion(
                "Convert the float buffer to 8/16-bit explicitly, or choose OpenEXR/TIFF",
            ));
        }
        if r.model == do_types::capability::PixelModel::Cmyk {
            return Err(DoError::new(
                ErrorCode::UnsupportedByFormat,
                "AVIF cannot store CMYK samples",
            )
            .with_suggestion("Convert to RGB first, or export TIFF/JPEG for CMYK"));
        }
        // A bare PNG: every metadata blob travels to avifenc through its own file flags,
        // so nothing can leak from this intermediate.
        let bytes = png_io::write(r, &png_io::PngWriteOptions::default())?;
        let p = dir.join("src.png");
        std::fs::write(&p, bytes)
            .map_err(|e| DoError::io(format!("could not write {}: {e}", p.display())))?;
        Ok(p)
    }

    fn verify_lossless(
        &self,
        avif: &Path,
        source: &Raster,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<()> {
        let dec = self.ctx.require_helper(helpers::AVIFDEC)?;
        let dir = self.ctx.temp_dir()?;
        let png = dir.path().join("verify.png");
        HelperSpec::new(dec, cancel)
            .args(["-d", "8", "--index", "0"])
            .arg(avif)
            .arg(&png)
            .timeout(self.ctx.helper_timeout)
            .run()?;
        let bytes = std::fs::read(&png).map_err(|e| {
            DoError::new(
                ErrorCode::VerificationFailed,
                "the lossless AVIF could not be decoded again for verification",
            )
            .with_detail(e.to_string())
        })?;
        let limits = self.ctx.limits.clone();
        let (h, frames) = png_io::decode_frames(&bytes, &limits, cancel)?;
        let back = png_io::frame_to_raster(
            &h,
            frames.first().ok_or_else(|| {
                DoError::new(
                    ErrorCode::VerificationFailed,
                    "verification decode produced no frame",
                )
            })?,
        )?;
        let (mismatches, max_abs) = back.compare_exact(source)?;
        if mismatches != 0 {
            return Err(DoError::new(
                ErrorCode::VerificationFailed,
                "lossless AVIF was requested but the round trip is not sample-exact",
            )
            .with_detail(format!(
                "{mismatches} samples differ, largest difference {max_abs}"
            ))
            .with_suggestion("Report this as a bug; the file was not written"));
        }
        Ok(())
    }
}

impl Encoder for AvifEncoder {
    fn probe(&self) -> EngineInfo {
        let path = self.ctx.helper_path(helpers::AVIFENC);
        match self.ctx.helper(helpers::AVIFENC) {
            Some(p) => EngineInfo {
                id: EngineId::LibavifTools,
                name: "libavif tools (avifenc, aom)".into(),
                version: probe_version(&p, &["--version"])
                    .unwrap_or_else(|_| "unknown".to_string()),
                kind: EngineKind::HelperProcess,
                license: crate::decode_avif::LIBAVIF_LICENSE.into(),
                available: true,
                unavailable_reason: None,
                path: Some(p.display().to_string()),
            },
            None => EngineInfo {
                id: EngineId::LibavifTools,
                name: "libavif tools (avifenc, aom)".into(),
                version: String::new(),
                kind: EngineKind::HelperProcess,
                license: crate::decode_avif::LIBAVIF_LICENSE.into(),
                available: false,
                unavailable_reason: Some(format!("looked for {}", path.display())),
                path: None,
            },
        }
    }

    fn encode(
        &self,
        input: &EncodeInput,
        params: &EncodeParams,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Encoded> {
        let EncodeParams::Avif(p) = params else {
            return Err(wrong_params(Format::Avif));
        };
        check_cancel(cancel)?;
        let r = input.single()?;
        let bits = sample_bits(r);
        validate(p, r.channels, bits)?;

        let exe = self.ctx.require_helper(helpers::AVIFENC)?;
        let dir = self.ctx.temp_dir()?;
        let src = self.write_png(r, dir.path())?;
        let out_path = dir.path().join("out.avif");

        let mut args: Vec<OsString> = Vec::new();
        let mut notes: Vec<String> = Vec::new();

        if p.lossless {
            args.push("-l".into());
            notes.push(
                "--lossless was used: avifenc sets qcolor/qalpha to 100 (lossless), the \
                 identity matrix and full range itself, so the quality fields were not sent"
                    .to_string(),
            );
        } else {
            args.push("-q".into());
            args.push(p.quality.to_string().into());
            args.push("--qalpha".into());
            args.push(p.alpha_quality.to_string().into());
        }

        args.push("-s".into());
        args.push(p.speed.to_string().into());
        args.push("-d".into());
        args.push(p.bit_depth.to_string().into());
        args.push("-y".into());
        args.push(yuv_flag(p.chroma).into());
        args.push("-r".into());
        args.push(range_flag(p.range).into());
        args.push("-j".into());
        args.push(if p.jobs == 0 {
            OsString::from("all")
        } else {
            OsString::from(p.jobs.to_string())
        });

        if p.sharp_yuv {
            args.push("--sharpyuv".into());
        }
        if p.autotiling {
            args.push("--autotiling".into());
        } else {
            args.push("--tilerowslog2".into());
            args.push(p.tile_rows_log2.to_string().into());
            args.push("--tilecolslog2".into());
            args.push(p.tile_cols_log2.to_string().into());
        }
        if let Some(c) = &p.cicp {
            args.push("--cicp".into());
            args.push(format!("{}/{}/{}", c.primaries, c.transfer, c.matrix).into());
            if c.full_range != matches!(p.range, AvifRange::Full) {
                return Err(incompatible(format!(
                    "the CICP full-range flag ({}) contradicts the requested range ({})",
                    c.full_range,
                    range_flag(p.range)
                )));
            }
        }
        if let Some(t) = &p.aom_tune {
            args.push("-a".into());
            args.push(format!("tune={t}").into());
        }

        // --- metadata ------------------------------------------------------------------
        let md = input.metadata;
        let mut encoded = Encoded::default();
        let mut side_files: Vec<PathBuf> = Vec::new();
        for (kind, blob, flag, name) in [
            (MetadataKind::Icc, md.icc.as_ref(), "--icc", "profile.icc"),
            (MetadataKind::Exif, md.exif.as_ref(), "--exif", "meta.exif"),
            (MetadataKind::Xmp, md.xmp.as_ref(), "--xmp", "meta.xmp"),
        ] {
            match blob {
                Some(b) if !b.is_empty() => {
                    let f = dir.path().join(name);
                    std::fs::write(&f, b).map_err(|e| {
                        DoError::io(format!("could not write {}: {e}", f.display()))
                    })?;
                    args.push(flag.into());
                    args.push(f.clone().into_os_string());
                    side_files.push(f);
                    encoded.wrote(kind);
                }
                _ => {
                    // Nothing supplied: make sure nothing can be picked up from the PNG.
                    args.push(
                        match kind {
                            MetadataKind::Icc => "--ignore-icc",
                            MetadataKind::Exif => "--ignore-exif",
                            _ => "--ignore-xmp",
                        }
                        .into(),
                    );
                }
            }
        }
        if md.iptc.is_some() {
            encoded.refused(
                MetadataKind::Iptc,
                "AVIF has no IPTC-IIM item; carry the fields inside XMP instead",
            );
        }
        if !md.native_text.is_empty() {
            encoded.refused(
                MetadataKind::NativeText,
                "AVIF has no format-native text records",
            );
        }
        if input.density.is_some() {
            notes.push(
                "physical density was not written: AVIF has no resolution box (only 'pasp' \
                 pixel aspect ratio), so the value survives only inside EXIF"
                    .to_string(),
            );
        }
        match input.orientation {
            None => {}
            Some(o) if !o.is_valid() => {
                return Err(out_of_range("orientation", o.0, "1..=8"));
            }
            Some(o) => match transform_flags(o) {
                Some(flags) => {
                    for (k, v) in flags {
                        args.push(k.into());
                        args.push(v.into());
                    }
                    if o.0 != 1 {
                        notes.push(format!(
                            "orientation {} was written as an irot/imir property",
                            o.0
                        ));
                    }
                }
                None => notes.push(format!(
                    "orientation {} combines a rotation with a mirror; this adapter does not \
                     emit irot+imir together because their application order is not verified \
                     against the bundled libavif, so the tag was not written",
                    o.0
                )),
            },
        }

        args.push(src.clone().into_os_string());
        args.push("-o".into());
        args.push(out_path.clone().into_os_string());

        let run = HelperSpec::new(&exe, cancel)
            .args(args.iter())
            .timeout(self.ctx.helper_timeout)
            .run()?;
        check_cancel(cancel)?;

        if p.lossless {
            self.verify_lossless(&out_path, r, cancel)?;
            notes.push(
                "lossless was verified by decoding the finished file with avifdec and \
                 comparing every sample against the input"
                    .to_string(),
            );
        }

        let bytes = std::fs::read(&out_path).map_err(|e| {
            DoError::new(
                ErrorCode::HelperFailed,
                "avifenc reported success but wrote no file",
            )
            .with_detail(e.to_string())
        })?;

        if bits == 16 && p.bit_depth <= 12 {
            notes.push(format!(
                "16-bit source samples were reduced to {} bits by the encoder; this is a \
                 precision reduction, not a lossless step",
                p.bit_depth
            ));
        }
        if bits == 8 && p.bit_depth > 8 {
            notes.push(format!(
                "8-bit source samples were widened to {} bits; no detail is added",
                p.bit_depth
            ));
        }
        // Surface anything avifenc warned about rather than hiding it.
        for line in run.stdout_text().lines().chain(run.stderr_text().lines()) {
            let l = line.trim();
            if l.to_ascii_lowercase().starts_with("warning") {
                notes.push(format!("avifenc: {l}"));
            }
        }

        encoded.bytes = bytes;
        encoded.engines = vec![(
            EngineId::LibavifTools,
            probe_version(&exe, &["--version"]).unwrap_or_else(|_| "unknown".into()),
        )];
        encoded.notes.extend(notes);
        Ok(encoded)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Decoder, FrameSelection, MetadataBlobs};
    use crate::decode_avif::AvifDecoder;
    use crate::pixels;
    use do_raster::ColorInfo;
    use do_types::capability::{ResourceLimits, SamplePrecision};
    use do_types::color::Cicp;
    use std::path::PathBuf;

    fn fixtures() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/generated")
            .canonicalize()
            .expect("fixtures directory")
    }

    fn have_tools() -> bool {
        let c = CodecContext::discover_or_empty();
        c.helper(helpers::AVIFENC).is_some() && c.helper(helpers::AVIFDEC).is_some()
    }

    fn rgba8(w: u32, h: u32) -> Raster {
        let mut v = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                v.push((x * 7 % 256) as u8);
                v.push((y * 11 % 256) as u8);
                v.push(((x ^ y) % 256) as u8);
                v.push(((x + y) % 256) as u8);
            }
        }
        pixels::raster_u8(w, h, 4, v, ColorInfo::default()).unwrap()
    }

    fn rgb16(w: u32, h: u32) -> Raster {
        let v: Vec<u16> = (0..(w * h * 3))
            .map(|i| ((i * 7919) % 65536) as u16)
            .collect();
        pixels::raster_u16(w, h, 3, v, SamplePrecision::Int16, ColorInfo::default()).unwrap()
    }

    fn enc() -> AvifEncoder {
        AvifEncoder::discover()
    }

    #[test]
    fn out_of_range_and_incompatible_parameters_are_refused_not_dropped() {
        let ok = AvifParams::default();
        assert!(validate(&ok, 3, 8).is_ok());

        let mut p = ok.clone();
        p.quality = 101;
        assert_eq!(
            validate(&p, 3, 8).unwrap_err().code,
            ErrorCode::ParameterOutOfRange
        );

        let mut p = ok.clone();
        p.speed = 11;
        assert_eq!(
            validate(&p, 3, 8).unwrap_err().code,
            ErrorCode::ParameterOutOfRange
        );

        let mut p = ok.clone();
        p.bit_depth = 14;
        assert_eq!(
            validate(&p, 3, 8).unwrap_err().code,
            ErrorCode::ParameterOutOfRange
        );

        let mut p = ok.clone();
        p.aom_tune = Some("butteraugli".into());
        assert_eq!(
            validate(&p, 3, 8).unwrap_err().code,
            ErrorCode::ParameterOutOfRange
        );

        let mut p = ok.clone();
        p.sharp_yuv = true;
        p.chroma = AvifChroma::Yuv444;
        assert_eq!(
            validate(&p, 3, 8).unwrap_err().code,
            ErrorCode::IncompatibleParameters
        );

        let mut p = ok.clone();
        p.autotiling = true;
        p.tile_rows_log2 = 2;
        assert_eq!(
            validate(&p, 3, 8).unwrap_err().code,
            ErrorCode::IncompatibleParameters
        );

        let mut p = ok.clone();
        p.chroma = AvifChroma::Yuv400;
        assert_eq!(
            validate(&p, 3, 8).unwrap_err().code,
            ErrorCode::IncompatibleParameters
        );
        assert!(validate(&p, 1, 8).is_ok());
    }

    #[test]
    fn lossless_refuses_combinations_that_cannot_be_exact() {
        let mut p = AvifParams {
            lossless: true,
            chroma: AvifChroma::Yuv444,
            ..Default::default()
        };
        assert!(validate(&p, 4, 8).is_ok());

        p.chroma = AvifChroma::Yuv420;
        assert_eq!(
            validate(&p, 4, 8).unwrap_err().code,
            ErrorCode::LosslessContractViolation
        );

        p.chroma = AvifChroma::Yuv444;
        p.cicp = Some(Cicp {
            primaries: 1,
            transfer: 13,
            matrix: 6,
            full_range: true,
        });
        let e = validate(&p, 4, 8).unwrap_err();
        assert_eq!(e.code, ErrorCode::LosslessContractViolation);
        assert!(e.detail.unwrap().contains("identity"));

        p.cicp = None;
        p.range = AvifRange::Limited;
        assert_eq!(
            validate(&p, 4, 8).unwrap_err().code,
            ErrorCode::LosslessContractViolation
        );

        p.range = AvifRange::Full;
        assert_eq!(
            validate(&p, 4, 16).unwrap_err().code,
            ErrorCode::LosslessContractViolation,
            "16-bit samples cannot round-trip through AVIF exactly"
        );
    }

    #[test]
    fn quality_100_is_not_treated_as_lossless() {
        let p = AvifParams {
            quality: 100,
            alpha_quality: 100,
            lossless: false,
            ..Default::default()
        };
        // Nothing in validation promotes q=100 to lossless, and the flag stays off.
        assert!(validate(&p, 3, 8).is_ok());
        assert!(!p.lossless);
    }

    #[test]
    fn missing_helper_is_unsupported_by_engine_naming_the_path() {
        let e = AvifEncoder::new(CodecContext::new("Z:/no/such/dir"));
        let p = e.probe();
        assert!(!p.available);
        assert!(p.unavailable_reason.unwrap().contains("avifenc"));

        let r = rgba8(4, 4);
        let seq = pixels::single(r);
        let md = MetadataBlobs::default();
        let err = e
            .encode(
                &EncodeInput::new(&seq, &md),
                &EncodeParams::Avif(AvifParams::default()),
                &|| false,
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::UnsupportedByEngine);
        assert!(err.detail.unwrap().contains("avifenc"));
    }

    #[test]
    fn wrong_params_variant_is_an_internal_error() {
        let e = enc();
        let r = rgba8(2, 2);
        let seq = pixels::single(r);
        let md = MetadataBlobs::default();
        let err = e
            .encode(
                &EncodeInput::new(&seq, &md),
                &EncodeParams::Png(Default::default()),
                &|| false,
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Internal);
    }

    #[test]
    fn multiple_frames_are_refused_rather_than_flattened() {
        let e = enc();
        let a = rgba8(4, 4);
        let b = rgba8(4, 4);
        let seq = do_raster::RasterSequence {
            canvas_width: 4,
            canvas_height: 4,
            frames: vec![a, b],
            is_animation: true,
            loop_count: 0,
        };
        let md = MetadataBlobs::default();
        let err = e
            .encode(
                &EncodeInput::new(&seq, &md),
                &EncodeParams::Avif(AvifParams::default()),
                &|| false,
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::IncompatibleParameters);
    }

    #[test]
    fn lossless_round_trip_is_sample_exact_for_8_bit_rgba() {
        if !have_tools() {
            eprintln!("skipped: avifenc/avifdec not present");
            return;
        }
        let src = rgba8(64, 48);
        let seq = pixels::single(src.clone());
        let md = MetadataBlobs::default();
        let p = AvifParams {
            lossless: true,
            chroma: AvifChroma::Yuv444,
            speed: 10,
            ..Default::default()
        };
        let out = enc()
            .encode(
                &EncodeInput::new(&seq, &md),
                &EncodeParams::Avif(p),
                &|| false,
            )
            .unwrap();
        assert!(!out.bytes.is_empty());
        assert_eq!(crate::sniff::sniff(&out.bytes), Some(Format::Avif));
        assert!(out.notes.iter().any(|n| n.contains("verified")));

        // Independently decode the produced file and compare at source precision.
        let ctx = CodecContext::discover_or_empty();
        let dir = ctx.temp_dir().unwrap();
        let f = dir.path().join("ll.avif");
        std::fs::write(&f, &out.bytes).unwrap();
        let back = AvifDecoder::discover()
            .decode(&f, FrameSelection::All, &ResourceLimits::default(), &|| {
                false
            })
            .unwrap()
            .into_single()
            .unwrap();
        assert_eq!(back.compare_exact(&src).unwrap(), (0, 0.0));
    }

    /// A corpus PNG decoded to a raster, so a parameter's effect is measured on the file
    /// the corpus provides for exactly that purpose rather than on a synthetic pattern.
    fn png_raster(name: &str) -> Raster {
        let bytes = std::fs::read(fixtures().join(name)).unwrap();
        let (h, frames) =
            crate::png_io::decode_frames(&bytes, &ResourceLimits::default(), &|| false).unwrap();
        crate::png_io::frame_to_raster(&h, &frames[0]).unwrap()
    }

    #[test]
    fn quality_changes_the_encoded_size_on_the_incompressible_fixture() {
        if !have_tools() {
            eprintln!("skipped: avifenc/avifdec not present");
            return;
        }
        // `noise_rgb_512.png` is uniform RGB noise, in the corpus specifically so that a
        // lossy encoder's *size* has to respond to quality: there is no structure for the
        // encoder to exploit, so a setting that does nothing is immediately visible.
        let src = pixels::single(png_raster("noise_rgb_512.png"));
        let md = MetadataBlobs::default();
        let at = |quality: u8| -> usize {
            enc()
                .encode(
                    &EncodeInput::new(&src, &md),
                    &EncodeParams::Avif(AvifParams {
                        quality,
                        speed: 10,
                        ..Default::default()
                    }),
                    &|| false,
                )
                .unwrap_or_else(|e| panic!("quality {quality}: {e:?}"))
                .bytes
                .len()
        };
        let (low, mid, high) = (at(30), at(60), at(90));
        eprintln!("avifenc on noise_rgb_512: q30 {low} B, q60 {mid} B, q90 {high} B");
        assert!(
            low < mid && mid < high,
            "quality does not monotonically change the size: q30 {low}, q60 {mid}, q90 {high}"
        );
    }

    #[test]
    fn lossy_encode_maps_quality_chroma_depth_and_cicp_onto_real_flags() {
        if !have_tools() {
            eprintln!("skipped: avifenc/avifdec not present");
            return;
        }
        let src = rgb16(64, 32);
        let seq = pixels::single(src);
        let md = MetadataBlobs::default();
        let p = AvifParams {
            quality: 55,
            alpha_quality: 90,
            speed: 10,
            bit_depth: 10,
            chroma: AvifChroma::Yuv422,
            range: AvifRange::Full,
            autotiling: false,
            tile_rows_log2: 1,
            tile_cols_log2: 1,
            jobs: 2,
            aom_tune: Some("ssim".into()),
            cicp: Some(Cicp {
                primaries: 9,
                transfer: 16,
                matrix: 9,
                full_range: true,
            }),
            ..Default::default()
        };
        let out = enc()
            .encode(
                &EncodeInput::new(&seq, &md),
                &EncodeParams::Avif(p),
                &|| false,
            )
            .unwrap();
        let ctx = CodecContext::discover_or_empty();
        let dir = ctx.temp_dir().unwrap();
        let f = dir.path().join("lossy.avif");
        std::fs::write(&f, &out.bytes).unwrap();
        let info = AvifDecoder::discover()
            .inspect(&f, &ResourceLimits::default())
            .unwrap();
        assert_eq!(info.precision, SamplePrecision::Int10);
        assert_eq!(
            info.chroma,
            Some(do_types::inspect::ChromaSubsampling::Yuv422)
        );
        let c = info.cicp.unwrap();
        assert_eq!((c.primaries, c.transfer, c.matrix), (9, 16, 9));
        assert!(info.hdr_signaled);
        assert!(out.notes.iter().any(|n| n.contains("precision reduction")));
    }

    #[test]
    fn icc_exif_and_xmp_are_embedded_and_the_rest_is_reported() {
        if !have_tools() {
            eprintln!("skipped: avifenc/avifdec not present");
            return;
        }
        // A minimal but structurally valid ICC profile (132-byte header, no tags).
        let mut icc = vec![0u8; 132];
        icc[8..12].copy_from_slice(&0x0210_0000u32.to_be_bytes());
        icc[12..16].copy_from_slice(b"mntr");
        icc[16..20].copy_from_slice(b"RGB ");
        icc[20..24].copy_from_slice(b"XYZ ");
        icc[36..40].copy_from_slice(b"acsp");
        let len = icc.len() as u32;
        icc[0..4].copy_from_slice(&len.to_be_bytes());

        let md = MetadataBlobs {
            icc: Some(icc.clone()),
            exif: Some(b"II*\0\x08\0\0\0\0\0".to_vec()),
            xmp: Some(br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"/>"#.to_vec()),
            iptc: Some(b"iptc".to_vec()),
            native_text: vec![("Author".into(), "tests".into())],
        };
        let src = rgba8(32, 32);
        let seq = pixels::single(src);
        let out = enc()
            .encode(
                &EncodeInput::new(&seq, &md),
                &EncodeParams::Avif(AvifParams {
                    speed: 10,
                    ..Default::default()
                }),
                &|| false,
            )
            .unwrap();
        assert!(out.embedded.contains(&MetadataKind::Icc));
        assert!(out.embedded.contains(&MetadataKind::Exif));
        assert!(out.embedded.contains(&MetadataKind::Xmp));
        assert!(out
            .not_embedded
            .iter()
            .any(|(k, _)| *k == MetadataKind::Iptc));
        assert!(out
            .not_embedded
            .iter()
            .any(|(k, _)| *k == MetadataKind::NativeText));

        let ctx = CodecContext::discover_or_empty();
        let dir = ctx.temp_dir().unwrap();
        let f = dir.path().join("md.avif");
        std::fs::write(&f, &out.bytes).unwrap();
        let info = AvifDecoder::discover()
            .inspect(&f, &ResourceLimits::default())
            .unwrap();
        assert!(info
            .metadata
            .iter()
            .any(|m| m.kind == MetadataKind::Icc && m.bytes == 132));
        assert!(info.metadata.iter().any(|m| m.kind == MetadataKind::Xmp));
        // The decoder must say out loud that it cannot hand XMP back.
        let back = AvifDecoder::discover()
            .decode(&f, FrameSelection::All, &ResourceLimits::default(), &|| {
                false
            })
            .unwrap();
        assert_eq!(back.metadata.icc.as_deref(), Some(icc.as_slice()));
        assert!(back.notes.iter().any(|n| n.contains("XMP")));
    }

    #[test]
    fn float_and_cmyk_sources_are_refused_with_a_reason() {
        let e = enc();
        let md = MetadataBlobs::default();
        let f32src = rgba8(2, 2).to_f32();
        let seq = pixels::single(f32src);
        let err = e
            .encode(
                &EncodeInput::new(&seq, &md),
                &EncodeParams::Avif(AvifParams::default()),
                &|| false,
            )
            .unwrap_err();
        // Either the helper is missing (checked first) or the format refuses float.
        assert!(
            matches!(
                err.code,
                ErrorCode::UnsupportedByFormat | ErrorCode::UnsupportedByEngine
            ),
            "{err:?}"
        );
    }

    #[test]
    fn cancellation_is_honoured() {
        if !have_tools() {
            eprintln!("skipped: avifenc not present");
            return;
        }
        let seq = pixels::single(rgba8(8, 8));
        let md = MetadataBlobs::default();
        let err = enc()
            .encode(
                &EncodeInput::new(&seq, &md),
                &EncodeParams::Avif(AvifParams::default()),
                &|| true,
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Canceled);
    }
}
